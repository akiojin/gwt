//! Shared Agent ownership. Project preference files are recoverable execution mirrors.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use gwt_core::{
    file_version::FileVersion, operation_deadline::NamedFileLock, repo_hash::ProjectKey,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

mod dedicated_pm;
mod final_storage;
use crate::scheduler::closed_history;
pub use dedicated_pm::{ensure_pm_for_launch, prepare_agent_storage};
mod initial_setup;
use initial_setup::{add_dedicated_pm, dedicated_member};
pub(crate) use initial_setup::{initialize_crew, initialize_setup_team};
mod pm_repair;
pub(crate) use final_storage::with_agents_file_lock;
pub use final_storage::{
    migrate_to_final_storage, require_pm_storage_ready, require_storage_ready, restore_schema5,
};
mod outside_change;
pub(crate) use outside_change::{follow_moved_project, follow_moved_project_at};
pub use outside_change::{
    record_repair, repair_record, RecordFolder, RecordFolders, RecordRepairView, RecordSide,
};
pub use pm_repair::{
    load_pm_for_restore, pm_repair_state, repair_pm_registration, take_pm_for_restart,
    PmRepairCandidate, PmRepairState,
};

use crate::{
    agent_names::{AgentAssignmentRole, AgentMember, AgentRoster, AgentRosterAction},
    SchedulerLaunchProfile, SchedulerPrefs,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RegistryPhase {
    Inactive,
    Prepared,
    Active,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentProfileCore {
    pub agent_id: String,
    pub model: Option<String>,
    pub reasoning: Option<String>,
    pub version: Option<String>,
    pub fast_mode: bool,
    #[serde(default)]
    pub codex_speed: gwt_agent::CodexSpeed,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_target: Option<gwt_agent::LaunchRuntimeTarget>,
    /// Agents once saved permissions here (Issue #4777, agent-registry FR-042).
    /// An old file still loads; the value is dropped and never written.
    #[serde(default, rename = "skip_permissions", skip_serializing)]
    pub(crate) retired_permissions: RetiredPermissions,
}

/// Accepts whatever permissions an old file holds and keeps nothing of it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct RetiredPermissions;

impl<'de> Deserialize<'de> for RetiredPermissions {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        serde::de::IgnoredAny::deserialize(deserializer).map(|_| Self)
    }
}

impl AgentProfileCore {
    fn from_profile(profile: &SchedulerLaunchProfile) -> Self {
        Self {
            agent_id: profile.agent_id.clone(),
            model: profile.model.clone(),
            reasoning: profile.reasoning.clone(),
            version: profile.version.clone(),
            fast_mode: profile.fast_mode,
            codex_speed: profile.codex_speed,
            runtime_target: None,
            retired_permissions: RetiredPermissions,
        }
    }

    pub(crate) fn apply(&self, profile: &mut SchedulerLaunchProfile) {
        profile.agent_id.clone_from(&self.agent_id);
        profile.model.clone_from(&self.model);
        profile.reasoning.clone_from(&self.reasoning);
        profile.version.clone_from(&self.version);
        profile.fast_mode = self.fast_mode;
        profile.codex_speed = self.codex_speed;
        if let Some(runtime_target) = self.runtime_target {
            profile.runtime_target = runtime_target;
        }
    }

    fn retaining_overrides(mut self, previous: Option<&Self>) -> Self {
        if let Some(previous) = previous {
            self.runtime_target = previous.runtime_target;
        }
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSnapshot {
    sha256: String,
    raw: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
    was_active: bool,
    aliases: BTreeMap<String, String>,
    session_aliases: BTreeMap<String, String>,
    transaction_id: String,
    before_sha256: String,
    before_json: Option<String>,
    floor_before_sha256: String,
    floor_before_json: Option<String>,
    after_sha256: String,
    after_json: String,
    // Rosterless sources are not represented in the inactive identity importer.
    // Keep every observed legacy snapshot here instead of losing migration evidence.
    rosterless_snapshots: Vec<RawSnapshot>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Registry {
    schema_version: u32,
    phase: RegistryPhase,
    revision: u64,
    roster: Option<AgentRoster>,
    profiles: BTreeMap<String, AgentProfileCore>,
    sources: BTreeMap<String, Source>,
    #[serde(default)]
    project_assignments:
        BTreeMap<String, BTreeMap<String, crate::agent_names::AgentMemberAssignment>>,
    #[serde(default)]
    pm_projects: BTreeMap<String, PmProjectIdentity>,
    #[serde(skip)]
    store: Store,
}

/// Where this in-memory registry lives on disk.
///
/// Schema 3 keeps every project's mirror inside `agent-registry.json`.
/// Split storage (schema 4) keeps only the shared core there and one record
/// file per project, so a project's transaction reads and writes its own
/// record and never another project's mirror.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Store {
    split: bool,
    /// Superseded snapshots were not loaded and must not be written back.
    partial: bool,
    /// Enrolled projects whose record this read did not load.
    unloaded: BTreeMap<String, CoreSource>,
    /// Keep committed references for PM-only projects outside this transaction.
    unloaded_standalone: BTreeMap<String, String>,
    /// Preserve imported identities for projects whose Agent state was not loaded.
    unloaded_pm_imports: BTreeMap<String, BTreeSet<String>>,
    /// Schema 5 (Issue #8551 AC-1): an enrolled project's assignments and PM
    /// selection live in its own record, not in the shared core.
    project_records: bool,
    /// Each project's Agent state revision, as its record holds it.
    agent_revisions: BTreeMap<String, u64>,
    /// Schema 5: what each member last worked on in each project. Schema 4
    /// keeps one machine-wide entry on the member itself.
    histories: BTreeMap<String, BTreeMap<String, MemberHistory>>,
}

/// What a member last worked on in one project (schema 5). Only that
/// project's launches read it, so its SPEC numbers never meet another
/// repository's.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct MemberHistory {
    #[serde(default)]
    last_issue_number: Option<u64>,
    #[serde(default)]
    last_spec_number: Option<u64>,
}

impl MemberHistory {
    fn of(member: &AgentMember) -> Option<Self> {
        (member.last_issue_number.is_some() || member.last_spec_number.is_some()).then_some(Self {
            last_issue_number: member.last_issue_number,
            last_spec_number: member.last_spec_number,
        })
    }
}

/// Schema 5 keeps member history per project: move what the shared roster
/// still carries into the project it names, and clear it from the roster.
fn move_history_to_projects(registry: &mut Registry) {
    if !registry.store.project_records {
        return;
    }
    let Some(roster) = &mut registry.roster else {
        return;
    };
    for member in &mut roster.members {
        if let (Some(key), Some(history)) = (
            member.last_owner_project_key.take(),
            MemberHistory::of(member),
        ) {
            registry
                .store
                .histories
                .entry(key)
                .or_default()
                .insert(member.agent_member_id.clone(), history);
        }
        member.last_issue_number = None;
        member.last_spec_number = None;
    }
}

/// Schema 4 keeps one history entry on the member: the first project that has one.
fn move_history_to_roster(registry: &mut Registry) {
    let histories = std::mem::take(&mut registry.store.histories);
    let Some(roster) = &mut registry.roster else {
        return;
    };
    for member in &mut roster.members {
        if let Some((key, history)) = histories.iter().find_map(|(key, histories)| {
            histories
                .get(&member.agent_member_id)
                .map(|history| (key, history))
        }) {
            member.last_issue_number = history.last_issue_number;
            member.last_spec_number = history.last_spec_number;
            member.last_owner_project_key = Some(key.clone());
        }
    }
}

/// The shared part of one enrolled project in split storage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CoreSource {
    was_active: bool,
    aliases: BTreeMap<String, String>,
    session_aliases: BTreeMap<String, String>,
    /// The record transaction the latest core write committed together with
    /// itself. A pending record is the committed generation only while this
    /// names it; otherwise the core write never happened and it is ignored.
    record_transaction_id: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Core {
    schema_version: u32,
    phase: RegistryPhase,
    revision: u64,
    roster: Option<AgentRoster>,
    profiles: BTreeMap<String, AgentProfileCore>,
    sources: BTreeMap<String, CoreSource>,
    /// PM-only projects have no Issues mirror. As with an enrolled
    /// source, the roster names the committed generation, never its payload.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    standalone: BTreeMap<String, String>,
    /// Shared name validation needs imported member IDs, not their Session proofs.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pm_imports: BTreeMap<String, BTreeSet<String>>,
    /// Schema 4: every project. Schema 5: only projects without a record.
    project_assignments:
        BTreeMap<String, BTreeMap<String, crate::agent_names::AgentMemberAssignment>>,
    pm_projects: BTreeMap<String, PmProjectIdentity>,
}

/// One project's Agent state in its own record (schema 5, Issue #8551 AC-1).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectAgents {
    /// Advances whenever the assignments or the PM selection change, so a
    /// project's launch sees its own changes and no other project's.
    revision: u64,
    #[serde(default)]
    assignments: BTreeMap<String, crate::agent_names::AgentMemberAssignment>,
    #[serde(default)]
    pm_project: Option<PmProjectIdentity>,
    #[serde(default)]
    history: BTreeMap<String, MemberHistory>,
}

impl ProjectAgents {
    fn of(registry: &Registry, key: &str) -> Self {
        Self {
            revision: registry
                .store
                .agent_revisions
                .get(key)
                .copied()
                .unwrap_or_default(),
            assignments: registry
                .project_assignments
                .get(key)
                .cloned()
                .unwrap_or_default(),
            pm_project: registry.pm_projects.get(key).cloned(),
            history: registry
                .store
                .histories
                .get(key)
                .cloned()
                .unwrap_or_default(),
        }
    }

    fn same_state(&self, other: &Self) -> bool {
        self.assignments == other.assignments
            && self.pm_project == other.pm_project
            && self.history == other.history
    }

    fn install(self, registry: &mut Registry, key: &str) {
        registry
            .store
            .agent_revisions
            .insert(key.into(), self.revision);
        if !self.assignments.is_empty() {
            registry
                .project_assignments
                .insert(key.into(), self.assignments);
        }
        if let Some(project) = self.pm_project {
            registry.pm_projects.insert(key.into(), project);
        }
        if !self.history.is_empty() {
            registry.store.histories.insert(key.into(), self.history);
        }
    }
}

/// One project's committed mirror generation in split storage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SourceRecord {
    transaction_id: String,
    before_sha256: String,
    floor_before_sha256: String,
    after_sha256: String,
    after_json: String,
    /// Schema 5 only. Committed together with the mirror it sits beside.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agents: Option<ProjectAgents>,
}

impl SourceRecord {
    fn of(source: &Source) -> Self {
        Self {
            transaction_id: source.transaction_id.clone(),
            before_sha256: source.before_sha256.clone(),
            floor_before_sha256: source.floor_before_sha256.clone(),
            after_sha256: source.after_sha256.clone(),
            after_json: source.after_json.clone(),
            agents: None,
        }
    }

    /// This project's generation as `registry` would commit it. A changed
    /// Agent state advances its revision past the one `previous` committed.
    fn committing(registry: &Registry, key: &str, previous: Option<&SourceRecord>) -> Self {
        let mut record = Self::of(&registry.sources[key]);
        if registry.store.project_records {
            let mut agents = ProjectAgents::of(registry, key);
            if let Some(before) = previous.and_then(|previous| previous.agents.as_ref()) {
                agents.revision = if agents.same_state(before) {
                    before.revision
                } else {
                    agents.revision.max(before.revision + 1)
                };
            }
            record.agents = Some(agents);
        }
        record
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
// PM preferences share this file. Each writer preserves the other owner's
// fields under the short, project-local agents.lock at the commit point.
struct RecordFile {
    schema_version: u32,
    source_key: String,
    /// Committed by its own durable write (a transaction that left the core unchanged).
    record: Option<SourceRecord>,
    /// Written ahead of a core write; committed only by that core write.
    pending: Option<SourceRecord>,
}

impl RecordFile {
    fn decode(key: &str, raw: &str) -> io::Result<Self> {
        let file: Self = serde_json::from_str(raw).map_err(io::Error::other)?;
        if !matches!(file.schema_version, 1 | 2) || file.source_key != key {
            return Err(invalid(format!(
                "Agent source record for {key} belongs to another project or schema"
            )));
        }
        Ok(file)
    }

    /// `decode`, reusing what the same bytes of this project's record decoded
    /// to on the last read.
    fn decode_generation(key: &str, raw: String) -> io::Result<Self> {
        if let Some(file) = with_generations(|generations| {
            generations
                .records
                .get(key)
                .filter(|(bytes, _)| *bytes == raw)
                .map(|(_, file)| file.clone())
        }) {
            return Ok(file);
        }
        let file = Self::decode(key, &raw)?;
        with_generations(|generations| {
            generations.records.insert(key.into(), (raw, file.clone()));
        });
        Ok(file)
    }

    fn committed(self, core_transaction_id: Option<&str>) -> Option<SourceRecord> {
        match self.pending {
            Some(pending) if Some(pending.transaction_id.as_str()) == core_transaction_id => {
                Some(pending)
            }
            _ => self.record,
        }
    }
}

/// What each project's bytes decoded to on their last read (Issue #8121).
///
/// A record is read far more often than it is rewritten, and decoding it costs
/// time in proportion to its size (Issue #7550). Equal bytes decode to equal
/// values, so a hit skips the decoding and none of the checks made on it.
#[derive(Default)]
struct Generations {
    records: BTreeMap<String, (String, RecordFile)>,
    mirrors: BTreeMap<String, ProvenMirror>,
}

struct ProvenMirror {
    json: String,
    sha256: String,
    prefs: SchedulerPrefs,
}

#[cfg(not(test))]
fn with_generations<T>(run: impl FnOnce(&mut Generations) -> T) -> T {
    static GENERATIONS: Mutex<Option<Generations>> = Mutex::new(None);
    run(GENERATIONS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get_or_insert_with(Generations::default))
}

// Each test thread counts its own decodes.
#[cfg(test)]
fn with_generations<T>(run: impl FnOnce(&mut Generations) -> T) -> T {
    thread_local! {
        static GENERATIONS: std::cell::RefCell<Generations> =
            std::cell::RefCell::new(Generations::default());
    }
    GENERATIONS.with(|generations| run(&mut generations.borrow_mut()))
}

fn mirror_fingerprint(key: &str, json: &str) -> String {
    with_generations(|generations| {
        generations
            .mirrors
            .get(key)
            .filter(|mirror| mirror.json == json)
            .map(|mirror| mirror.sha256.clone())
    })
    .unwrap_or_else(|| fingerprint(json))
}

fn decode_mirror(key: &str, json: &str, sha256: String) -> io::Result<SchedulerPrefs> {
    if let Some(prefs) = with_generations(|generations| {
        generations
            .mirrors
            .get(key)
            .filter(|mirror| mirror.json == json)
            .map(|mirror| mirror.prefs.clone())
    }) {
        return Ok(prefs);
    }
    let prefs = decode(Some(json))?;
    with_generations(|generations| {
        generations.mirrors.insert(
            key.into(),
            ProvenMirror {
                json: json.into(),
                sha256,
                prefs: prefs.clone(),
            },
        );
    });
    Ok(prefs)
}

const SPLIT_SCHEMA_VERSION: u32 = 4;
/// Split storage whose enrolled projects keep their Agent state in their own
/// record (Issue #8551 AC-1).
const PROJECT_RECORDS_SCHEMA_VERSION: u32 = 5;

impl Registry {
    fn enrolled(&self, key: &str) -> bool {
        self.sources.contains_key(key) || self.store.unloaded.contains_key(key)
    }

    fn pm_imports(&self) -> BTreeMap<String, BTreeSet<String>> {
        let mut imports = self.store.unloaded_pm_imports.clone();
        if self.store.project_records {
            for (key, project) in &self.pm_projects {
                for proof in project.legacy_sessions.values() {
                    imports
                        .entry(key.clone())
                        .or_default()
                        .insert(proof.member_id.clone());
                }
            }
        }
        imports
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PmProjectIdentity {
    #[serde(default)]
    member_id: Option<String>,
    #[serde(default)]
    legacy_sessions: BTreeMap<String, PmLegacyMemberProof>,
    /// Issue #7542: PM assignments set aside by the NEW-launch quarantine
    /// fallback, keyed by member id. The record is the only place the
    /// displaced assignment survives; restoring it is an explicit operation
    /// (`restore_quarantined_pm_assignment`), never an automatic merge.
    #[serde(default)]
    quarantined_assignments: BTreeMap<String, PmQuarantinedAssignment>,
}

/// Issue #7542: a PM assignment parked by the quarantine fallback. The
/// assignment is preserved verbatim — reservation token, bound Session id,
/// reserving host — so the displaced conversation can later be restored
/// exactly; the bound Session's file is never touched by quarantining.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PmQuarantinedAssignment {
    assignment: crate::agent_names::AgentMemberAssignment,
    reason: String,
    quarantined_at_unix: u64,
}

fn project_roster(registry: &Registry, key: &str) -> Option<AgentRoster> {
    let mut roster = registry.roster.clone()?;
    let selected = configured_pm_id(registry, key);
    for member in &mut roster.members {
        member.assignment = registry
            .project_assignments
            .get(key)
            .and_then(|assignments| assignments.get(&member.agent_member_id))
            .cloned();
        member.pm_project_key =
            (selected == Some(member.agent_member_id.as_str())).then(|| key.into());
        if registry.store.project_records {
            let history = registry
                .store
                .histories
                .get(key)
                .and_then(|histories| histories.get(&member.agent_member_id));
            member.last_issue_number = history.and_then(|history| history.last_issue_number);
            member.last_spec_number = history.and_then(|history| history.last_spec_number);
            member.last_owner_project_key = history.map(|_| key.into());
        }
    }
    Some(roster)
}

fn project_member(registry: &Registry, key: &str, id: &str) -> Option<AgentMember> {
    project_roster(registry, key)?
        .members
        .into_iter()
        .find(|member| member.agent_member_id == id)
}

fn configured_pm_id<'a>(registry: &'a Registry, key: &str) -> Option<&'a str> {
    dedicated_member(registry)
        .map(|member| member.agent_member_id.as_str())
        .or_else(|| registry.pm_projects.get(key)?.member_id.as_deref())
}

fn selected_pm_member(registry: &Registry, key: &str) -> Option<AgentMember> {
    let id = configured_pm_id(registry, key)?;
    project_member(registry, key, id)
}

fn project_assignment<'a>(
    registry: &'a Registry,
    key: &str,
    id: &str,
) -> Option<&'a crate::agent_names::AgentMemberAssignment> {
    registry.project_assignments.get(key)?.get(id)
}

fn set_project_assignment(
    registry: &mut Registry,
    key: &str,
    id: &str,
    assignment: Option<crate::agent_names::AgentMemberAssignment>,
) {
    if let Some(assignment) = assignment {
        registry
            .project_assignments
            .entry(key.into())
            .or_default()
            .insert(id.into(), assignment);
    } else if let Some(assignments) = registry.project_assignments.get_mut(key) {
        assignments.remove(id);
        if assignments.is_empty() {
            registry.project_assignments.remove(key);
        }
    }
}

fn member_has_pm_duty(registry: &Registry, id: &str) -> io::Result<bool> {
    let duty = |pm_project: Option<&PmProjectIdentity>,
                assignments: Option<
        &BTreeMap<String, crate::agent_names::AgentMemberAssignment>,
    >| {
        pm_project.is_some_and(|project| project.member_id.as_deref() == Some(id))
            || assignments
                .and_then(|assignments| assignments.get(id))
                .is_some_and(|assignment| assignment.role == AgentAssignmentRole::Pm)
    };
    if registry
        .pm_projects
        .values()
        .any(|project| duty(Some(project), None))
        || registry
            .project_assignments
            .values()
            .any(|assignments| duty(None, Some(assignments)))
    {
        return Ok(true);
    }
    // Schema 5: a project this read did not load keeps its duty in its record.
    if registry.store.project_records {
        for (key, generation) in &registry.store.unloaded_standalone {
            let agents = final_storage::read_standalone(key, generation)?;
            if duty(agents.pm_project.as_ref(), Some(&agents.assignments)) {
                return Ok(true);
            }
        }
        for (key, shared) in &registry.store.unloaded {
            let agents = raw(&record_path(key))?
                .map(|raw| RecordFile::decode_generation(key, raw))
                .transpose()?
                .and_then(|file| file.committed(Some(&shared.record_transaction_id)))
                .and_then(|committed| committed.agents)
                .unwrap_or_default();
            if duty(agents.pm_project.as_ref(), Some(&agents.assignments)) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Move legacy runtime fields without changing source snapshots or identity aliases.
fn extract_legacy_runtime(registry: &mut Registry) -> io::Result<()> {
    if let Some(roster) = &mut registry.roster {
        for member in &mut roster.members {
            if let Some(key) = member.pm_project_key.take() {
                let selected = &mut registry.pm_projects.entry(key).or_default().member_id;
                if selected
                    .as_ref()
                    .is_some_and(|id| id != &member.agent_member_id)
                {
                    return Err(invalid(
                        "Conflicting project PM selection during Agent migration",
                    ));
                }
                *selected = Some(member.agent_member_id.clone());
            }
            if let Some(assignment) = member.assignment.take() {
                let key = assignment
                    .project_key
                    .clone()
                    .ok_or_else(|| invalid("Shared Agent assignment has no source project"))?;
                let assignments = registry.project_assignments.entry(key).or_default();
                if assignments
                    .get(&member.agent_member_id)
                    .is_some_and(|current| current != &assignment)
                {
                    return Err(invalid(
                        "Conflicting project Agent assignment during migration",
                    ));
                }
                assignments.insert(member.agent_member_id.clone(), assignment);
            }
        }
    }
    Ok(())
}

fn store_project_roster(
    registry: &mut Registry,
    key: &str,
    roster: Option<AgentRoster>,
) -> io::Result<()> {
    let Some(mut roster) = roster else {
        registry.roster = None;
        return Ok(());
    };
    let mut assignments = BTreeMap::new();
    let mut selected = None;
    let mut history = BTreeMap::new();
    for member in &mut roster.members {
        // Which agents a project leaves out is that project's own record.
        member.left_out = false;
        if registry.store.project_records {
            // Schema 5: the project's own record keeps what its members last did.
            if member
                .last_owner_project_key
                .take()
                .is_none_or(|owner| owner == key)
            {
                if let Some(entry) = MemberHistory::of(member) {
                    history.insert(member.agent_member_id.clone(), entry);
                }
            }
            member.last_issue_number = None;
            member.last_spec_number = None;
        }
        if !member.pm_eligible
            && registry.roster.as_ref().is_some_and(|previous| {
                previous
                    .members
                    .iter()
                    .any(|old| old.agent_member_id == member.agent_member_id && old.pm_eligible)
            })
            && member_has_pm_duty(registry, &member.agent_member_id)?
        {
            return Err(invalid("Choose another PM before removing PM eligibility"));
        }
        if let Some(assignment) = member.assignment.take() {
            if assignment.project_key.as_deref() != Some(key) {
                return Err(invalid("Agent assignment belongs to another project"));
            }
            assignments.insert(member.agent_member_id.clone(), assignment);
        }
        if let Some(project) = member.pm_project_key.take() {
            if project != key || selected.is_some() {
                return Err(invalid("Ambiguous project PM selection"));
            }
            selected = Some(member.agent_member_id.clone());
        }
    }
    if registry.store.project_records {
        // The shared revision advances only when the shared roster changes
        // (the commit decides); a project's own Agent state has its own.
        if let Some(shared) = &registry.roster {
            roster.revision = shared.revision;
        }
    }
    registry.roster = Some(roster);
    if registry.store.project_records {
        if history.is_empty() {
            registry.store.histories.remove(key);
        } else {
            registry.store.histories.insert(key.into(), history);
        }
    }
    if assignments.is_empty() {
        registry.project_assignments.remove(key);
    } else {
        registry.project_assignments.insert(key.into(), assignments);
    }
    // Editing a roster must not transfer the registered conversation.
    if dedicated_member(registry).is_none()
        && (selected.is_some() || registry.pm_projects.contains_key(key))
    {
        registry
            .pm_projects
            .entry(key.into())
            .or_default()
            .member_id = selected;
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PmLegacyMemberProof {
    member_id: String,
    session_identity_sha256: String,
    registration_identity_sha256: String,
    imported_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RegistryReconcileAction {
    RefreshPreparedSource,
    QuarantineReplayMirror,
    /// The mirror differs only in where the project's folder is: commit it.
    AdoptMovedMirror,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryReconcileRequest {
    pub expected_phase: RegistryPhase,
    pub expected_registry_revision: u64,
    pub source_key: String,
    pub expected_transaction_id: String,
    pub expected_source_sha256: String,
    #[serde(default)]
    pub expected_floor_sha256: Option<String>,
    pub action: RegistryReconcileAction,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryProjectStatus {
    pub source_key: String,
    pub transaction_id: String,
    pub before_sha256: String,
    pub after_sha256: String,
    pub observed_sha256: String,
    pub floor_before_sha256: String,
    pub floor_observed_sha256: String,
    pub floor_pending: bool,
    pub floor_conflict: bool,
    pub pending: bool,
    pub conflict: bool,
    pub recovery_action: Option<RegistryReconcileAction>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryStatus {
    pub phase: RegistryPhase,
    pub registry_revision: u64,
    pub projects: Vec<RegistryProjectStatus>,
    pub assigned_members: usize,
    pub unknown_assignments: usize,
}

/// Test-only observation of the I/O one registry transaction performs.
#[cfg(test)]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct RegistryIo {
    pub(crate) durability_confirmations: usize,
    pub(crate) registry_writes: usize,
    pub(crate) mirror_publishes: usize,
    pub(crate) record_writes: Vec<String>,
    pub(crate) validated_payloads: Vec<String>,
    /// Whole-mirror decodes: the cost that grows with a project's record.
    pub(crate) mirror_decodes: usize,
}

#[cfg(test)]
thread_local! {
    static REGISTRY_IO: std::cell::RefCell<RegistryIo> = std::cell::RefCell::new(RegistryIo::default());
}

#[cfg(test)]
pub(crate) fn take_registry_io_for_test() -> RegistryIo {
    REGISTRY_IO.with(|io| std::mem::take(&mut *io.borrow_mut()))
}

#[cfg(test)]
fn record_io(observe: impl FnOnce(&mut RegistryIo)) {
    REGISTRY_IO.with(|io| observe(&mut io.borrow_mut()));
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

pub fn path() -> PathBuf {
    gwt_core::paths::gwt_home().join("machine-state/roster.json")
}

fn records_dir() -> PathBuf {
    gwt_core::paths::gwt_home().join("machine-state/roster-history")
}

pub(crate) fn record_path(key: &str) -> PathBuf {
    gwt_core::paths::gwt_projects_dir()
        .join(key)
        .join("project-state/agents.json")
}

pub(crate) fn snapshots_path(key: &str) -> PathBuf {
    records_dir().join(format!("{key}.snapshots.json"))
}

/// The complete schema 3 registry as it was immediately before the split.
pub fn schema3_backup_path() -> PathBuf {
    gwt_core::paths::gwt_home().join("machine-state/agent-registry.schema3-backup.json")
}

pub fn history_path() -> PathBuf {
    gwt_core::paths::gwt_home().join("machine-state/agent-names.jsonl")
}

pub(crate) fn fingerprint(raw: &str) -> String {
    hex::encode(Sha256::digest(raw.as_bytes()))
}

#[cfg(test)]
thread_local! {
    static RAW_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn raw(path: &Path) -> io::Result<Option<String>> {
    #[cfg(test)]
    RAW_READS.with(|reads| reads.set(reads.get() + 1));
    match fs::read_to_string(path) {
        Ok(raw) => Ok(Some(raw)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn raw_hash(raw: Option<&str>) -> String {
    raw.map(fingerprint).unwrap_or_else(|| "missing".into())
}

fn prefs_path(key: &str) -> io::Result<PathBuf> {
    Ok(gwt_core::paths::gwt_project_dir(
        &ProjectKey::parse(key).map_err(|error| invalid(error.to_string()))?,
    )
    .join("project-state/issue-monitor.json"))
}

pub(crate) fn source_key(path: &Path) -> Option<String> {
    let relative = path
        .strip_prefix(gwt_core::paths::gwt_projects_dir())
        .ok()?;
    if relative.components().count() != 3 || !relative.ends_with("project-state/issue-monitor.json")
    {
        return None;
    }
    let key = relative.components().next()?.as_os_str().to_str()?;
    ProjectKey::parse(key).ok().map(|key| key.to_string())
}

/// Exclusive ownership of the shared core and of every project's record.
///
/// Lock order, the same on every path: project prefs lock(s), then the core
/// lock, then the registry lock. Only [`lock`] and [`RegistryWrite::acquire`]
/// take the last two. The core lock orders everything that reads the shared
/// core to write from it. The registry lock is the one an
/// older binary takes for a whole transaction: a project transaction holds
/// it shared, so several projects write their own record at once while this
/// guard, and any older binary, still excludes all of them (Issue #7486).
pub(crate) struct RegistryLock {
    _registry: NamedFileLock,
    _core: NamedFileLock,
}

fn lock_path() -> io::Result<PathBuf> {
    let path = path();
    gwt_config::home::assert_test_path(&path);
    fs::create_dir_all(path.parent().expect("machine state parent"))?;
    Ok(path.with_extension("lock"))
}

fn core_lock() -> io::Result<NamedFileLock> {
    NamedFileLock::acquire(
        &lock_path()?.with_extension("core.lock"),
        "shared Agent registry core",
    )
}

fn lock() -> io::Result<RegistryLock> {
    let core = core_lock()?;
    Ok(RegistryLock {
        _registry: NamedFileLock::acquire(&lock_path()?, "shared Agent registry")?,
        _core: core,
    })
}

/// The committed mirrors one registry read or write proves byte-for-byte.
///
/// Every project shares the roster, profiles and assignments, so those are
/// always validated. A project's own transaction proves only the committed
/// mirror it serves: another project's mirror, and the superseded snapshots
/// kept beside each mirror, are carried unchanged and stay closed to that
/// project and to every complete read.
#[derive(Clone, Copy)]
enum Mirrors<'a> {
    All,
    Only(&'a str),
    None,
    /// No mirror, but the Agent state of one project (or of every project
    /// when `None`) that schema 5 keeps in its record.
    Agents(Option<&'a str>),
}

impl Mirrors<'_> {
    fn covers(self, key: &str) -> bool {
        match self {
            Self::All => true,
            Self::Only(only) => only == key,
            Self::None | Self::Agents(_) => false,
        }
    }

    fn covers_agents(self, key: &str) -> bool {
        match self {
            Self::Agents(None) => true,
            Self::Agents(Some(only)) => only == key,
            other => other.covers(key),
        }
    }

    fn covers_superseded(self) -> bool {
        matches!(self, Self::All)
    }
}

fn load() -> io::Result<Option<Registry>> {
    load_proving(Mirrors::All)
}

fn load_proving(mirrors: Mirrors<'_>) -> io::Result<Option<Registry>> {
    final_storage::require_ready()?;
    raw(&path())?
        .map(|core| decode_registry(&core, mirrors, &|key| raw(&record_path(key))))
        .transpose()
}

/// The decoded mirrors a validation proved, keyed by project.
///
/// Decoding a mirror costs time in proportion to its project's record (Issue
/// #7550), so the reader that asked for the proof takes its result instead of
/// decoding the same bytes again.
type Proven = BTreeMap<String, SchedulerPrefs>;

#[derive(Deserialize)]
struct StorageSchema {
    schema_version: u32,
}

/// Issue #8551 AC-3: a newer gwt moves Agent state out of this registry and
/// marks it with a higher schema. Stop, never decode or overwrite it, and say
/// what fixes it instead of reporting a serde field error.
fn reject_newer_schema(schema_version: u32) -> io::Result<()> {
    if schema_version > PROJECT_RECORDS_SCHEMA_VERSION {
        return Err(invalid(format!(
            "The Agent registry on this computer was written by a newer gwt (schema {schema_version}; \
             this gwt reads up to {PROJECT_RECORDS_SCHEMA_VERSION}). Update gwt to continue."
        )));
    }
    Ok(())
}

fn decode_registry(
    raw: &str,
    mirrors: Mirrors<'_>,
    record: &dyn Fn(&str) -> io::Result<Option<String>>,
) -> io::Result<Registry> {
    decode_registry_proven(raw, mirrors, record).map(|(registry, _)| registry)
}

fn decode_registry_proven(
    raw: &str,
    mirrors: Mirrors<'_>,
    record: &dyn Fn(&str) -> io::Result<Option<String>>,
) -> io::Result<(Registry, Proven)> {
    let schema: StorageSchema = serde_json::from_str(raw).map_err(io::Error::other)?;
    reject_newer_schema(schema.schema_version)?;
    if schema.schema_version >= SPLIT_SCHEMA_VERSION {
        return decode_split(raw, mirrors, record, snapshots_path);
    }
    let mut registry: Registry = serde_json::from_str(raw).map_err(io::Error::other)?;
    let mut proven = validate_decoding(&registry, mirrors)?;
    if registry.schema_version < 3 {
        extract_legacy_runtime(&mut registry)?;
        registry.schema_version = 3;
        if let Some(roster) = &mut registry.roster {
            roster.schema_version = 3;
        }
        proven = validate_decoding(&registry, mirrors)?;
    }
    Ok((registry, proven))
}

fn decode_split(
    raw: &str,
    mirrors: Mirrors<'_>,
    record: &dyn Fn(&str) -> io::Result<Option<String>>,
    snapshot_file: fn(&str) -> PathBuf,
) -> io::Result<(Registry, Proven)> {
    let core: Core = serde_json::from_str(raw).map_err(io::Error::other)?;
    let project_records = match core.schema_version {
        SPLIT_SCHEMA_VERSION => false,
        PROJECT_RECORDS_SCHEMA_VERSION => true,
        _ => return Err(invalid("Unsupported shared Agent registry schema or phase")),
    };
    if project_records
        && core
            .project_assignments
            .keys()
            .chain(core.pm_projects.keys())
            .any(|key| core.sources.contains_key(key))
    {
        return Err(invalid(
            "Agent registry core holds an enrolled project's Agent state; inspect agent.registry.status",
        ));
    }
    let mut registry = Registry {
        schema_version: 3,
        phase: core.phase,
        revision: core.revision,
        roster: core.roster,
        profiles: core.profiles,
        sources: BTreeMap::new(),
        project_assignments: core.project_assignments,
        pm_projects: core.pm_projects,
        store: Store {
            split: true,
            partial: !mirrors.covers_superseded(),
            unloaded: BTreeMap::new(),
            unloaded_standalone: BTreeMap::new(),
            unloaded_pm_imports: BTreeMap::new(),
            project_records,
            agent_revisions: BTreeMap::new(),
            histories: BTreeMap::new(),
        },
    };
    for (key, generation) in core.standalone {
        ProjectKey::parse(&key).map_err(|error| invalid(error.to_string()))?;
        if core.sources.contains_key(&key) || !project_records {
            return Err(invalid("Ambiguous standalone Agent state"));
        }
        if mirrors.covers_agents(&key) {
            let sample = record(&key)?
                .ok_or_else(|| invalid(format!("Missing PM-only record for {key}")))?;
            final_storage::decode_standalone(&key, &generation, sample.as_bytes())?
                .install(&mut registry, &key);
        } else {
            registry.store.unloaded_standalone.insert(key, generation);
        }
    }
    for (key, shared) in core.sources {
        ProjectKey::parse(&key).map_err(|error| invalid(error.to_string()))?;
        if !mirrors.covers(&key) {
            if project_records && mirrors.covers_agents(&key) {
                let agents = record(&key)?
                    .map(|raw| RecordFile::decode_generation(&key, raw))
                    .transpose()?
                    .and_then(|file| file.committed(Some(&shared.record_transaction_id)))
                    .and_then(|committed| committed.agents)
                    .ok_or_else(|| {
                        invalid(format!(
                            "Agent source record for {key} has no committed Agent state; inspect agent.registry.status"
                        ))
                    })?;
                agents.install(&mut registry, &key);
            }
            registry.store.unloaded.insert(key, shared);
            continue;
        }
        let mut committed = record(&key)?
            .map(|raw| RecordFile::decode_generation(&key, raw))
            .transpose()?
            .and_then(|file| file.committed(Some(&shared.record_transaction_id)))
            .ok_or_else(|| {
                invalid(format!(
                    "Agent source record for {key} has no committed generation; inspect agent.registry.status"
                ))
            })?;
        if project_records {
            committed
                .agents
                .take()
                .ok_or_else(|| {
                    invalid(format!(
                        "Agent source record for {key} has no committed Agent state; inspect agent.registry.status"
                    ))
                })?
                .install(&mut registry, &key);
        }
        let rosterless_snapshots = if mirrors.covers_superseded() {
            self::raw(&snapshot_file(&key))?
                .map(|raw| serde_json::from_str(&raw).map_err(io::Error::other))
                .transpose()?
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        registry.sources.insert(
            key,
            Source {
                was_active: shared.was_active,
                aliases: shared.aliases,
                session_aliases: shared.session_aliases,
                transaction_id: committed.transaction_id,
                before_sha256: committed.before_sha256,
                before_json: None,
                floor_before_sha256: committed.floor_before_sha256,
                floor_before_json: None,
                after_sha256: committed.after_sha256,
                after_json: committed.after_json,
                rosterless_snapshots,
            },
        );
    }
    for (key, ids) in &core.pm_imports {
        if !mirrors.covers_agents(key) {
            if !project_records
                || !(registry.enrolled(key) || registry.store.unloaded_standalone.contains_key(key))
            {
                return Err(invalid("PM imports have no project record"));
            }
            registry
                .store
                .unloaded_pm_imports
                .insert(key.clone(), ids.clone());
        }
    }
    // Before the cutover, schema 5 did not have an index. A full migration
    // validates those records and derives it from their exact Session proofs.
    if !core.pm_imports.is_empty() && core.pm_imports != registry.pm_imports() {
        return Err(invalid("PM imports do not match the project records"));
    }
    let proven = validate_decoding(&registry, mirrors)?;
    Ok((registry, proven))
}

fn save(registry: &Registry) -> io::Result<()> {
    save_proving(registry, Mirrors::All)
}

fn save_proving(registry: &Registry, mirrors: Mirrors<'_>) -> io::Result<()> {
    let mut registry = registry.clone();
    registry.schema_version = 3;
    if let Some(roster) = &mut registry.roster {
        roster.schema_version = 3;
    }
    validate_proving(&registry, mirrors)?;
    #[cfg(test)]
    if std::env::var_os("GWT_TEST_AGENT_REGISTRY_SPLIT").is_some() {
        registry.store.split = true;
    }
    // Raised before the write and lowered only after it is durable, so a
    // later transaction confirms durability exactly when this one could not.
    fs::write(unconfirmed_path(), b"")?;
    if registry.store.split {
        save_split(&registry)?;
    } else {
        let content = serde_json::to_vec_pretty(&registry).map_err(io::Error::other)?;
        #[cfg(test)]
        record_io(|io| io.registry_writes += 1);
        crate::scheduler::durable_atomic_write(&path(), &content)?;
    }
    clear_unconfirmed()
}

fn record_content(
    key: &str,
    record: Option<SourceRecord>,
    pending: Option<SourceRecord>,
) -> io::Result<Vec<u8>> {
    let with_agents = [&record, &pending]
        .into_iter()
        .flatten()
        .any(|generation| generation.agents.is_some());
    serde_json::to_vec_pretty(&RecordFile {
        // An older gwt reads only schema 1 and fails closed on schema 2.
        schema_version: if with_agents { 2 } else { 1 },
        source_key: key.into(),
        record,
        pending,
    })
    .map_err(io::Error::other)
}

#[cfg(test)]
thread_local! {
    static BEFORE_RECORD_WRITE: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

fn write_record(key: &str, content: &[u8]) -> io::Result<()> {
    #[cfg(test)]
    record_io(|io| io.record_writes.push(key.into()));
    #[cfg(test)]
    if let Some(observer) = BEFORE_RECORD_WRITE.with(|slot| slot.borrow_mut().take()) {
        observer();
    }
    let path = record_path(key);
    final_storage::with_record_lock(&path, || final_storage::replace_record(&path, content))
}

/// Split storage has two commit points and exactly one applies per write.
///
/// When the shared core is unchanged, each changed record is committed by
/// its own durable write. When the core changes, every changed record is
/// first written as `pending` beside its previous generation, and the core
/// write that names those transactions commits all of them at once: a crash
/// before it leaves every project on its previous generation.
fn save_split(registry: &Registry) -> io::Result<()> {
    // A writer that set a member's history on the shared roster (enrollment,
    // a new PM member) still has it filed under its project in schema 5.
    let normalized;
    let registry = if registry.store.project_records {
        let mut moved = registry.clone();
        move_history_to_projects(&mut moved);
        normalized = moved;
        &normalized
    } else {
        registry
    };
    let disk = raw(&path())?;
    if let Some(raw) = disk.as_deref() {
        if let Ok(schema) = serde_json::from_str::<StorageSchema>(raw) {
            reject_newer_schema(schema.schema_version)?;
        }
    }
    let disk_core = disk
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Core>(raw).ok())
        .filter(|core| {
            matches!(
                core.schema_version,
                SPLIT_SCHEMA_VERSION | PROJECT_RECORDS_SCHEMA_VERSION
            )
        });
    let committed_transaction = |key: &str| {
        disk_core
            .as_ref()
            .and_then(|core| core.sources.get(key))
            .map(|source| source.record_transaction_id.clone())
    };
    // Schema 5 keeps an enrolled project's Agent state in its record only.
    let mut standalone = registry.store.unloaded_standalone.clone();
    if registry.store.project_records {
        for key in registry
            .pm_projects
            .keys()
            .chain(registry.project_assignments.keys())
            .chain(registry.store.histories.keys())
        {
            if !registry.enrolled(key) && !standalone.contains_key(key) {
                let previous = disk_core.as_ref().and_then(|core| core.standalone.get(key));
                standalone.insert(
                    key.clone(),
                    final_storage::stage_standalone(
                        key,
                        ProjectAgents::of(registry, key),
                        previous,
                    )?,
                );
            }
        }
    }
    let mut core = Core {
        schema_version: if registry.store.project_records {
            PROJECT_RECORDS_SCHEMA_VERSION
        } else {
            SPLIT_SCHEMA_VERSION
        },
        phase: registry.phase,
        revision: registry.revision,
        roster: registry.roster.clone(),
        profiles: registry.profiles.clone(),
        sources: registry.store.unloaded.clone(),
        standalone,
        pm_imports: registry.pm_imports(),
        project_assignments: if registry.store.project_records {
            BTreeMap::new()
        } else {
            registry.project_assignments.clone()
        },
        pm_projects: if registry.store.project_records {
            BTreeMap::new()
        } else {
            registry.pm_projects.clone()
        },
    };
    for (key, source) in &registry.sources {
        core.sources.insert(
            key.clone(),
            CoreSource {
                was_active: source.was_active,
                aliases: source.aliases.clone(),
                session_aliases: source.session_aliases.clone(),
                record_transaction_id: committed_transaction(key)
                    .unwrap_or_else(|| source.transaction_id.clone()),
            },
        );
    }
    let encode = |core: &Core| serde_json::to_vec_pretty(core).map_err(io::Error::other);
    let core_changed = disk.as_deref().map(str::as_bytes) != Some(encode(&core)?.as_slice());
    fs::create_dir_all(records_dir())?;
    for key in registry.sources.keys() {
        let file = raw(&record_path(key))?.and_then(|raw| RecordFile::decode(key, &raw).ok());
        let pending = file.as_ref().is_some_and(|file| file.pending.is_some());
        let previous = file.and_then(|file| file.committed(committed_transaction(key).as_deref()));
        let mut next = SourceRecord::committing(registry, key, previous.as_ref());
        if !core_changed {
            if previous.as_ref() != Some(&next) || pending {
                write_record(key, &record_content(key, Some(next), None)?)?;
            }
            continue;
        }
        if previous.as_ref() == Some(&next) {
            continue;
        }
        // A PM edit can leave the mirror's transaction unchanged. A pending
        // generation must never match the core still on disk.
        if committed_transaction(key).as_deref() == Some(next.transaction_id.as_str()) {
            next.transaction_id = uuid::Uuid::new_v4().to_string();
        }
        core.sources
            .get_mut(key)
            .expect("loaded source")
            .record_transaction_id
            .clone_from(&next.transaction_id);
        write_record(key, &record_content(key, previous, Some(next))?)?;
    }
    if !registry.store.partial {
        for (key, source) in &registry.sources {
            let path = snapshots_path(key);
            if source.rosterless_snapshots.is_empty() && !path.try_exists()? {
                continue;
            }
            let content = serde_json::to_vec_pretty(&source.rosterless_snapshots)
                .map_err(io::Error::other)?;
            if fs::read(&path).ok().as_deref() != Some(content.as_slice()) {
                crate::scheduler::durable_atomic_write(&path, &content)?;
            }
        }
    }
    if core_changed {
        #[cfg(test)]
        record_io(|io| io.registry_writes += 1);
        crate::scheduler::durable_atomic_write(&path(), &encode(&core)?)?;
    }
    Ok(())
}

/// Move a schema 3 registry to split storage. Only the desktop app calls
/// this, once at startup: a binary older than the split fails closed on the
/// new files, so helper CLIs keep whichever storage they find.
///
/// The untouched schema 3 file is kept at [`schema3_backup_path`] first.
pub fn migrate_to_split_storage() -> io::Result<bool> {
    if !path().try_exists()? {
        return Ok(false);
    }
    let _guard = lock()?;
    let Some(original) = raw(&path())? else {
        return Ok(false);
    };
    let mut registry = decode_registry(&original, Mirrors::All, &|key| raw(&record_path(key)))?;
    if registry.store.split {
        return Ok(false);
    }
    confirm_durable()?;
    crate::scheduler::durable_atomic_write(&schema3_backup_path(), original.as_bytes())?;
    registry.store.split = true;
    save(&registry)?;
    Ok(true)
}

/// The schema 4 core as it was immediately before project records.
pub fn schema4_backup_path() -> PathBuf {
    gwt_core::paths::gwt_home().join("machine-state/agent-registry.schema4-backup.json")
}

/// Move every enrolled project's Agent state from the shared core into its
/// own record (schema 5, Issue #8551 AC-1). Only the desktop app calls this,
/// once at startup after the split: a gwt older than schema 5 fails closed
/// on the moved core instead of writing it.
///
/// One commit point: each record first gains its Agent state as a pending
/// generation, and the core write that drops the state commits all of them.
pub fn migrate_to_project_records() -> io::Result<bool> {
    if !path().try_exists()? {
        return Ok(false);
    }
    let _guard = lock()?;
    let Some(original) = raw(&path())? else {
        return Ok(false);
    };
    let mut registry = decode_registry(&original, Mirrors::All, &|key| raw(&record_path(key)))?;
    if !registry.store.split || registry.store.project_records {
        return Ok(false);
    }
    if registry.phase != RegistryPhase::Active {
        return Err(invalid(
            "Agent registry is prepared; finish agent.registry.reconcile before moving Agent state to project records",
        ));
    }
    confirm_durable()?;
    crate::scheduler::durable_atomic_write(&schema4_backup_path(), original.as_bytes())?;
    registry.store.project_records = true;
    move_history_to_projects(&mut registry);
    save(&registry)?;
    Ok(true)
}

/// Put every project's Agent state back in the shared core (schema 4) for a
/// gwt older than project records (Issue #8551 AC-4). Stop the desktop app
/// first: its next start moves the state to project records again.
pub fn restore_schema4() -> io::Result<RegistryStatus> {
    final_storage::require_legacy_recovery()?;
    let _guard = lock()?;
    let mut registry = load()?.ok_or_else(|| invalid("Agent registry is inactive"))?;
    if !registry.store.project_records {
        if registry.store.split {
            clean_schema4_records(&registry)?;
        }
        return status(None);
    }
    if registry.phase != RegistryPhase::Active {
        return Err(invalid(
            "Agent registry is prepared; finish agent.registry.reconcile before restoring schema 4",
        ));
    }
    confirm_durable()?;
    registry.store.project_records = false;
    move_history_to_roster(&mut registry);
    // The core write that restores the state is the commit point; each
    // record keeps its schema 5 generation until then.
    save(&registry)?;
    // Then rewrite each record in the schema 1 form an older gwt reads. An
    // interruption here leaves the restored core authoritative; running the
    // operation again finishes the records.
    clean_schema4_records(&registry)?;
    status(None)
}

fn clean_schema4_records(registry: &Registry) -> io::Result<()> {
    for (key, source) in &registry.sources {
        let content = record_content(key, Some(SourceRecord::of(source)), None)?;
        if fs::read(record_path(key)).ok().as_deref() != Some(content.as_slice()) {
            write_record(key, &content)?;
        }
    }
    Ok(())
}

/// Restore the current split registry for binaries that only support schema 3.
/// Stop the desktop app and all Agents first; the next modern app start would
/// migrate it back to split storage. Records and the migration backup stay intact.
pub fn restore_schema3() -> io::Result<RegistryStatus> {
    final_storage::require_legacy_recovery()?;
    let snapshot = load()?.ok_or_else(|| invalid("Agent registry is inactive"))?;
    let keys = snapshot.sources.keys().cloned().collect();
    let _sources = source_locks(&keys)?;
    let _registry = lock()?;
    let mut registry = load()?.ok_or_else(|| invalid("Agent registry disappeared"))?;
    if registry.sources.keys().any(|key| !keys.contains(key)) {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "Agent registry enrollment changed; retry agent.registry.restore_schema3",
        ));
    }
    if !registry.store.split {
        if unconfirmed_path().try_exists()? {
            confirm_durable()?;
        }
        return status(None);
    }
    if registry.phase != RegistryPhase::Active {
        return Err(invalid(
            "Agent registry is prepared; finish agent.registry.reconcile before restoring schema 3",
        ));
    }
    if registry
        .project_assignments
        .values()
        .any(|assignments| !assignments.is_empty())
    {
        return Err(invalid("Agent assignments remain; stop all Agents and release their reservations before restoring schema 3 (inspect agent.registry.status)"));
    }
    let inventory =
        crate::session_inventory::observe_machine_sessions(&gwt_core::paths::gwt_sessions_dir());
    if !inventory.sessions.is_empty() || !inventory.uncertainties.is_empty() {
        let live = inventory
            .sessions
            .iter()
            .map(|entry| entry.session.session_id.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let uncertain = inventory
            .uncertainties
            .iter()
            .map(|entry| entry.reason.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(invalid(format!("Agent Sessions are live or their absence is unproven: live=[{live}], uncertain=[{uncertain}]; stop all Agents before restoring schema 3")));
    }
    for (key, source) in &mut registry.sources {
        let path = prefs_path(key)?;
        let mirror = raw(&path)?;
        let floor = raw(&path.with_extension("committed.json"))?;
        let mirror_hash = raw_hash(mirror.as_deref());
        if mirror_hash != source.before_sha256 && mirror_hash != source.after_sha256 {
            return Err(invalid(format!("Agent mirror conflict for {key}; inspect agent.registry.status and reconcile before restoring schema 3")));
        }
        assert_known_floor_hash(source, &path, &raw_hash(floor.as_deref()))?;
        // Split records retain only superseded hashes. Use the known on-disk
        // mirrors as schema 3's recovery baselines, including pending publishes.
        source.before_sha256 = mirror_hash;
        source.before_json = mirror;
        source.floor_before_sha256 = raw_hash(floor.as_deref());
        source.floor_before_json = floor;
    }
    move_history_to_roster(&mut registry);
    registry.store = Store::default();
    validate_proving(&registry, Mirrors::All)?;
    let content = serde_json::to_vec_pretty(&registry).map_err(io::Error::other)?;
    confirm_durable()?;
    fs::write(unconfirmed_path(), b"")?;
    // One commit point: before rename schema 4 remains authoritative; after
    // rename both old and new readers see the complete schema 3 generation.
    crate::scheduler::durable_atomic_write(&path(), &content)?;
    clear_unconfirmed()?;
    status(None)
}

/// Present while the latest registry write is not known to be durable.
fn unconfirmed_path() -> PathBuf {
    path().with_extension("unconfirmed")
}

fn clear_unconfirmed() -> io::Result<()> {
    clear_marker(&unconfirmed_path())
}

fn clear_marker(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// The same marker for a record its project writes without the core lock,
/// where the shared marker would be lowered by another project's write.
fn record_unconfirmed_path(key: &str) -> PathBuf {
    // A migrated project without snapshots may have no roster-history directory.
    record_path(key).with_extension("unconfirmed")
}

/// Commit one project's record when the shared core is unchanged.
/// `committed_transaction` names the generation this write supersedes.
fn save_record(registry: &Registry, key: &str, committed_transaction: &str) -> io::Result<()> {
    validate_proving(registry, Mirrors::None)?;
    let marker = record_unconfirmed_path(key);
    fs::write(&marker, b"")?;
    let previous = raw(&record_path(key))?
        .and_then(|raw| RecordFile::decode(key, &raw).ok())
        .and_then(|file| file.committed(Some(committed_transaction)));
    let record = SourceRecord::committing(registry, key, previous.as_ref());
    write_record(key, &record_content(key, Some(record), None)?)?;
    clear_marker(&marker)
}

fn confirm_file_and_parent(file: &Path) -> io::Result<()> {
    #[cfg(test)]
    record_io(|io| io.durability_confirmations += 1);
    fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(file)?
        .sync_all()?;
    #[cfg(test)]
    if gwt_core::env::var_os("GWT_TEST_FAIL_ISSUE_MONITOR_PREFS_PARENT_SYNC_ONCE")
        .is_some_and(|target| Path::new(&target) == file)
    {
        let marker = file.with_extension("parent-sync-fail-once");
        if marker.exists() {
            fs::remove_file(marker)?;
            return Err(io::Error::other(
                "injected Agent registry durability confirmation failure",
            ));
        }
    }
    #[cfg(unix)]
    fs::File::open(file.parent().expect("Agent state parent"))?.sync_all()?;
    Ok(())
}

fn confirm_durable() -> io::Result<()> {
    confirm_file_and_parent(&path())?;
    match fs::read_dir(records_dir()) {
        Ok(records) => {
            for record in records {
                // Another project may rename its temporary file away meanwhile.
                match fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(record?.path())
                {
                    Ok(record) => record.sync_all()?,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
            }
            #[cfg(unix)]
            fs::File::open(records_dir())?.sync_all()?;
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    clear_unconfirmed()
}

fn ensure_cores(registry: &mut Registry) {
    for member in registry
        .roster
        .as_ref()
        .into_iter()
        .flat_map(|roster| &roster.members)
    {
        if let Some(tool) = &member.agent_id {
            registry
                .profiles
                .entry(member.agent_member_id.clone())
                .or_insert_with(|| AgentProfileCore {
                    agent_id: tool.clone(),
                    model: None,
                    reasoning: None,
                    version: None,
                    fast_mode: false,
                    codex_speed: gwt_agent::CodexSpeed::Off,
                    runtime_target: None,
                    retired_permissions: RetiredPermissions,
                });
        }
    }
}

fn settings_revision(registry: &Registry) -> u64 {
    registry.roster.as_ref().map_or(0, |roster| roster.revision)
}

/// The revision a project's launches and writes compare. Schema 5 adds the
/// project's own Agent state revision, so another project's reservation never
/// makes this project's launch or write start over.
fn project_settings_revision(registry: &Registry, key: &str) -> u64 {
    let shared = settings_revision(registry);
    if !registry.store.project_records {
        return shared;
    }
    shared.saturating_add(
        registry
            .store
            .agent_revisions
            .get(key)
            .copied()
            .unwrap_or_default(),
    )
}

/// Whether a project's transaction changed Agent state the shared core holds:
/// every project's in schema 4, only another project's in schema 5.
fn shared_agents_changed(before: &Registry, after: &Registry, key: &str) -> bool {
    if !after.store.project_records {
        return before.project_assignments != after.project_assignments
            || before.pm_projects != after.pm_projects;
    }
    let others = |registry: &Registry| {
        let mut assignments = registry.project_assignments.clone();
        assignments.remove(key);
        let mut projects = registry.pm_projects.clone();
        projects.remove(key);
        (assignments, projects)
    };
    others(before) != others(after)
}

fn validate_proving(registry: &Registry, mirrors: Mirrors<'_>) -> io::Result<()> {
    validate_decoding(registry, mirrors).map(drop)
}

fn validate_decoding(registry: &Registry, mirrors: Mirrors<'_>) -> io::Result<Proven> {
    let mut proven = Proven::new();
    if !matches!(registry.schema_version, 1..=3)
        || !matches!(
            registry.phase,
            RegistryPhase::Prepared | RegistryPhase::Active
        )
    {
        return Err(invalid("Unsupported shared Agent registry schema or phase"));
    }
    let mut imported = BTreeSet::new();
    for id in registry.store.unloaded_pm_imports.values().flatten() {
        if !imported.insert(id.as_str())
            || !registry.roster.as_ref().is_some_and(|roster| {
                roster.members.iter().any(|member| {
                    member.agent_member_id == *id && member.origin_session_id.is_some()
                })
            })
        {
            return Err(invalid("PM import has no unique registered origin"));
        }
    }
    for (key, project) in &registry.pm_projects {
        ProjectKey::parse(key).map_err(|error| invalid(error.to_string()))?;
        for (session, proof) in &project.legacy_sessions {
            if proof.session_identity_sha256.is_empty()
                || proof.registration_identity_sha256.is_empty()
                || !imported.insert(proof.member_id.as_str())
                || !registry.roster.as_ref().is_some_and(|roster| {
                    roster.members.iter().any(|member| {
                        member.agent_member_id == proof.member_id
                            && member.origin_session_id.as_deref() == Some(session)
                    })
                })
            {
                return Err(invalid("PM legacy proof has no exact registered origin"));
            }
        }
    }
    for (key, source) in &registry.sources {
        ProjectKey::parse(key).map_err(|error| invalid(error.to_string()))?;
        if source.transaction_id.is_empty() {
            return Err(invalid(format!("Agent registry commit mismatch for {key}")));
        }
        if mirrors.covers(key) {
            #[cfg(test)]
            record_io(|io| io.validated_payloads.push(key.clone()));
            // Split storage keeps the superseded fingerprints, not their bytes.
            let after_sha256 = mirror_fingerprint(key, &source.after_json);
            if after_sha256 != source.after_sha256
                || mirrors.covers_superseded()
                    && !registry.store.split
                    && (raw_hash(source.before_json.as_deref()) != source.before_sha256
                        || raw_hash(source.floor_before_json.as_deref())
                            != source.floor_before_sha256)
            {
                return Err(invalid(format!("Agent registry commit mismatch for {key}")));
            }
            for observation in source
                .rosterless_snapshots
                .iter()
                .filter(|_| mirrors.covers_superseded())
            {
                if raw_hash(observation.raw.as_deref()) != observation.sha256 {
                    return Err(invalid(format!(
                        "Agent legacy observation fingerprint mismatch for {key}"
                    )));
                }
            }
            let prefs = decode_mirror(key, &source.after_json, after_sha256)?;
            if prefs.schema_version != 2 || prefs.agent_roster.is_some() {
                return Err(invalid(format!("Invalid Agent execution mirror for {key}")));
            }
            proven.insert(key.clone(), prefs);
        }
    }
    let shared = registry
        .sources
        .iter()
        .map(|(key, source)| {
            (
                key,
                source.was_active,
                &source.aliases,
                &source.session_aliases,
            )
        })
        .chain(registry.store.unloaded.iter().map(|(key, source)| {
            (
                key,
                source.was_active,
                &source.aliases,
                &source.session_aliases,
            )
        }));
    for (key, was_active, aliases, session_aliases) in shared {
        ProjectKey::parse(key).map_err(|error| invalid(error.to_string()))?;
        if registry.phase == RegistryPhase::Active && !was_active {
            return Err(invalid("Active Agent registry has an unfenced enrollment"));
        }
        for id in aliases.values() {
            uuid::Uuid::parse_str(id).map_err(|error| invalid(error.to_string()))?;
            if !imported.insert(id.as_str()) {
                return Err(invalid(
                    "Agent registry source aliases share a global identity",
                ));
            }
        }
        for (session_id, id) in session_aliases {
            if !aliases.values().any(|alias| alias == id)
                || registry
                    .roster
                    .as_ref()
                    .and_then(|roster| {
                        roster
                            .members
                            .iter()
                            .find(|member| &member.agent_member_id == id)
                    })
                    .is_some_and(|member| member.origin_session_id.as_deref() != Some(session_id))
            {
                return Err(invalid(
                    "Agent migration Session proof has no exact source member",
                ));
            }
        }
    }
    if let Some(roster) = &registry.roster {
        roster.validate().map_err(invalid)?;
        if !matches!(
            (registry.schema_version, roster.schema_version),
            (1, 2) | (2, 3) | (3, 3)
        ) {
            return Err(invalid(
                "Unsupported shared Agent registry/roster schema pair",
            ));
        }
        let mut names: BTreeMap<String, Vec<&AgentMember>> = BTreeMap::new();
        for member in &roster.members {
            uuid::Uuid::parse_str(&member.agent_member_id)
                .map_err(|error| invalid(error.to_string()))?;
            names
                .entry(member.name.trim().to_lowercase())
                .or_default()
                .push(member);
            if registry.schema_version == 3
                && (member.assignment.is_some() || member.pm_project_key.is_some())
            {
                return Err(invalid(
                    "Project runtime fields cannot be stored in the common Agent roster",
                ));
            }
            if let Some(assignment) = &member.assignment {
                let Some(key) = assignment.project_key.as_deref() else {
                    return Err(invalid("Shared Agent assignment has no source project"));
                };
                if !registry.enrolled(key)
                    && !(assignment.role == AgentAssignmentRole::Pm
                        && registry.pm_projects.contains_key(key))
                {
                    return Err(invalid(
                        "Shared Agent assignment has an unknown source project",
                    ));
                }
            }
        }
        for (key, assignments) in &registry.project_assignments {
            ProjectKey::parse(key).map_err(|error| invalid(error.to_string()))?;
            for (id, assignment) in assignments {
                if !roster
                    .members
                    .iter()
                    .any(|member| &member.agent_member_id == id)
                    || assignment.project_key.as_deref() != Some(key)
                    || (!registry.enrolled(key)
                        && !(assignment.role == AgentAssignmentRole::Pm
                            && registry.pm_projects.contains_key(key)))
                {
                    return Err(invalid(
                        "Shared Agent assignment has no exact registered member and source project",
                    ));
                }
            }
        }
        for project in registry.pm_projects.values() {
            if project.member_id.as_ref().is_some_and(|id| {
                !roster
                    .members
                    .iter()
                    .any(|member| &member.agent_member_id == id && member.pm_eligible)
            }) {
                return Err(invalid("Configured PM must remain PM-eligible"));
            }
        }
        for members in names.values().filter(|members| members.len() > 1) {
            if members
                .iter()
                .any(|member| !imported.contains(member.agent_member_id.as_str()))
            {
                return Err(invalid(
                    "Duplicate Agent names require distinct imported provenance",
                ));
            }
        }
        for (id, core) in &registry.profiles {
            let member = roster
                .members
                .iter()
                .find(|member| &member.agent_member_id == id)
                .ok_or_else(|| invalid("Saved Agent core has no registered member"))?;
            if member.agent_id.as_ref() != Some(&core.agent_id) {
                return Err(invalid("Saved Agent core has a different fixed tool"));
            }
        }
    } else if !registry.profiles.is_empty() {
        return Err(invalid("Saved Agent cores require a registered roster"));
    }
    Ok(proven)
}

fn decode(raw: Option<&str>) -> io::Result<SchedulerPrefs> {
    #[cfg(test)]
    if raw.is_some() {
        record_io(|io| io.mirror_decodes += 1);
    }
    match raw {
        Some(raw) => crate::update_settings::decode_project_prefs(raw).map_err(|error| {
            io::Error::new(
                if error.is_syntax() || error.is_eof() {
                    io::ErrorKind::InvalidData
                } else {
                    io::ErrorKind::InvalidInput
                },
                error,
            )
        }),
        None => Ok(SchedulerPrefs::default()),
    }
}

fn resolve(registry: &Registry, key: &str, id: &str) -> io::Result<String> {
    if let Some(global) = registry
        .sources
        .get(key)
        .and_then(|source| source.aliases.get(id))
    {
        if global != id
            && registry.roster.as_ref().is_some_and(|roster| {
                roster
                    .members
                    .iter()
                    .any(|member| member.agent_member_id == id)
            })
        {
            return Err(invalid(format!("Agent identity {key}/{id} is ambiguous between legacy and global namespaces; use the exact recorded assignment")));
        }
        return Ok(global.clone());
    }
    if registry.roster.as_ref().is_some_and(|roster| {
        roster
            .members
            .iter()
            .any(|member| member.agent_member_id == id)
    }) {
        return Ok(id.into());
    }
    Err(invalid(format!(
        "Registered Agent identity {key}/{id} is unavailable; reload Agents"
    )))
}

pub fn resolve_member_id(root: &Path, observed_id: &str) -> io::Result<String> {
    resolve_member_id_in_source(&gwt_core::paths::project_scope_hash(root), observed_id)
}

pub fn is_active() -> io::Result<bool> {
    load_proving(Mirrors::None)
        .map(|registry| registry.is_some_and(|registry| registry.phase == RegistryPhase::Active))
}

/// Issue #4777 AC-CAND6: the only thing holding `member_id` is that these
/// projects start work with it, and each of them has somebody to take over.
#[derive(Debug, thiserror::Error)]
#[error("Agent {member_id} is a launch candidate in {}", projects.join(", "))]
struct HeldByLaunchCandidates {
    member_id: String,
    projects: Vec<String>,
}

/// Whether the launches of `source_key` name `member_id`. Refuses when nobody
/// else could start that project's work.
fn is_replaceable_candidate(
    registry: &Registry,
    source_key: &str,
    source: &Source,
    prefs: &SchedulerPrefs,
    member: &AgentMember,
    project_key: &str,
) -> io::Result<bool> {
    let member_id = &member.agent_member_id;
    let selected = decode(Some(&source.after_json))?
        .launch_profile_pool()
        .into_iter()
        .filter_map(|profile| profile.agent_member_id)
        .any(|id| resolve(registry, source_key, &id).is_ok_and(|id| id == *member_id));
    if selected && !prefs.clone().release_launch_candidate(member_id) {
        let project = if source_key == project_key {
            "this project".to_string()
        } else {
            format!("project {source_key}")
        };
        return Err(invalid(format!(
            "Agent {} is the only agent {project} can start work with. Add another agent first.",
            member.name
        )));
    }
    Ok(selected)
}

/// Change the shared roster. A member the launches still name hands its
/// candidate over first; that write takes the project lock before the
/// registry lock, so it happens between two attempts.
pub(crate) fn mutate_pm_selection(
    project_key: &ProjectKey,
    action: AgentRosterAction,
    expected_revision: Option<u64>,
) -> io::Result<SchedulerPrefs> {
    let held = match try_mutate_pm_selection(project_key, action.clone(), expected_revision) {
        Err(error) => error.downcast::<HeldByLaunchCandidates>()?,
        saved => return saved,
    };
    for source_key in &held.projects {
        crate::try_mutate_scheduler_prefs(&prefs_path(source_key)?, |prefs| {
            prefs
                .release_launch_candidate(&held.member_id)
                .then_some(())
                .ok_or_else(|| invalid("Agent roster changed; reload before retrying"))
        })?;
    }
    try_mutate_pm_selection(project_key, action, expected_revision)
}

/// Shared registration and PM selection do not mutate project execution mirrors.
fn try_mutate_pm_selection(
    project_key: &ProjectKey,
    action: AgentRosterAction,
    expected_revision: Option<u64>,
) -> io::Result<SchedulerPrefs> {
    let key = project_key.to_string();
    let adding = matches!(action, AgentRosterAction::Add { .. });
    let source_path = prefs_path(&key)?;
    let _source_guard = if adding && source_path.exists() {
        Some(NamedFileLock::acquire(
            &source_path.with_extension("lock"),
            "Agent registry source",
        )?)
    } else {
        None
    };
    let _guard = lock()?;
    let mut registry =
        load()?.ok_or_else(|| invalid("Load the Agent roster before changing members"))?;
    if registry.phase != RegistryPhase::Active {
        return Err(invalid(
            "Agent registry is prepared; inspect agent.registry.status and reconcile",
        ));
    }
    confirm_durable()?;
    let roster = project_roster(&registry, &key)
        .ok_or_else(|| invalid("Load the Agent roster before changing members"))?;
    if !matches!(action, AgentRosterAction::Read)
        && (if adding && registry.sources.contains_key(&key) {
            expected_revision.is_some_and(|expected| expected != roster.revision)
        } else {
            expected_revision != Some(roster.revision)
        })
    {
        return Err(invalid("Agent roster changed; reload before retrying"));
    }
    let mut default_tool = "codex".to_string();
    if adding {
        if let Some(source) = registry.sources.get(&key) {
            assert_known(&registry, &key, raw(&source_path)?.as_deref())?;
            assert_known_floor(source, &source_path)?;
            default_tool = decode(Some(&source.after_json))?
                .launch_profile_pool()
                .first()
                .map(|profile| profile.agent_id.clone())
                .unwrap_or(default_tool);
        }
    }
    let registration_tuning = if let AgentRosterAction::Add {
        agent_id,
        model,
        reasoning,
        ..
    } = &action
    {
        let normalize = |value: &Option<String>| {
            value
                .as_ref()
                .map(|text| text.trim().to_string())
                .filter(|text| !text.is_empty())
        };
        let model = normalize(model);
        let reasoning = normalize(reasoning);
        gwt_agent::validate_native_tuning(
            agent_id.as_deref().unwrap_or(&default_tool),
            model.as_deref(),
            reasoning.as_deref(),
        )
        .map_err(invalid)?;
        Some((model, reasoning))
    } else {
        None
    };
    let member_id: &str = match &action {
        AgentRosterAction::SetPmEligibility { member_id, .. }
        | AgentRosterAction::SelectPm { member_id }
        | AgentRosterAction::Remove { member_id } => member_id,
        _ => "",
    };
    if !member_id.is_empty() {
        let member = roster
            .members
            .iter()
            .find(|member| member.agent_member_id == member_id)
            .ok_or_else(|| invalid("Agent member no longer exists"))?;
        if member.traits.dedicated_pm
            || (matches!(action, AgentRosterAction::SelectPm { .. })
                && dedicated_member(&registry).is_some())
        {
            return Err(invalid("The dedicated Project Manager role is fixed"));
        }
        let mut projects = Vec::new();
        match &action {
            AgentRosterAction::SetPmEligibility {
                eligible: false, ..
            } if member_has_pm_duty(&registry, member_id)? => {
                return Err(invalid("Choose another PM before removing PM eligibility"));
            }
            AgentRosterAction::SelectPm { .. } => {
                // Issue #7646 (items 44 and 100): eligibility is not an
                // attribute; the user's designation alone decides the PM.
                if member
                    .pm_project_key
                    .as_deref()
                    .is_some_and(|project| project != key)
                {
                    return Err(invalid(format!(
                        "Agent {} is configured as PM for project {:?}; open that project first",
                        member.name, member.pm_project_key
                    )));
                }
                if member.assignment.as_ref().is_some_and(|assignment| {
                    assignment.role != AgentAssignmentRole::Pm
                        || assignment.project_key.as_deref() != Some(&key)
                }) {
                    return Err(invalid(format!(
                        "Agent {} retains a busy or unknown assignment for project {:?}",
                        member.name,
                        member
                            .assignment
                            .as_ref()
                            .and_then(|assignment| assignment.project_key.as_ref())
                    )));
                }
                for (source_key, source) in registry
                    .sources
                    .iter()
                    .filter(|(source_key, _)| *source_key == &key)
                {
                    let source_path = prefs_path(source_key)?;
                    assert_known(&registry, source_key, raw(&source_path)?.as_deref())?;
                    assert_known_floor(source, &source_path)?;
                    let prefs = project(&registry, source_key, Some(&source.after_json))?;
                    let pinned = prefs
                        .pending_launch_deliveries
                        .iter()
                        .any(|delivery| delivery.agent_member_id.as_deref() == Some(member_id))
                        || prefs
                            .agent_issue_schedule
                            .reservations
                            .iter()
                            .any(|entry| entry.agent_member_id == member_id)
                        || prefs.agent_switch_intents.values().any(|intent| {
                            intent.has_admission_pin() && intent.request.member_id == member_id
                        });
                    if pinned {
                        return Err(invalid(format!("Agent {} is starting work in project {source_key}; wait for its launch before selecting PM", member.name)));
                    }
                    if is_replaceable_candidate(
                        &registry, source_key, source, &prefs, member, &key,
                    )? {
                        projects.push(source_key.clone());
                    }
                }
            }
            AgentRosterAction::Remove { .. } => {
                removal_guard(&registry, member)?;
                for (source_key, source) in &registry.sources {
                    let prefs = project(&registry, source_key, Some(&source.after_json))?;
                    if is_replaceable_candidate(
                        &registry, source_key, source, &prefs, member, &key,
                    )? {
                        projects.push(source_key.clone());
                    }
                }
            }
            _ => {}
        }
        if !projects.is_empty() {
            return Err(io::Error::other(HeldByLaunchCandidates {
                member_id: member_id.to_string(),
                projects,
            }));
        }
    }
    let before = project_roster(&registry, &key);
    let mut roster = before.clone().expect("checked roster");
    match action {
        AgentRosterAction::SetPmEligibility {
            member_id,
            eligible,
        } => {
            roster
                .members
                .iter_mut()
                .find(|member| member.agent_member_id == member_id)
                .expect("checked member")
                .pm_eligible = eligible;
        }
        AgentRosterAction::SelectPm { member_id } => {
            for member in &mut roster.members {
                if member.agent_member_id == member_id {
                    member.pm_project_key = Some(key.clone());
                    // The stored flag stays the invariant every PM path
                    // checks; the ledger no longer shows or edits it.
                    member.pm_eligible = true;
                } else if member.pm_project_key.as_deref() == Some(&key) {
                    member.pm_project_key = None;
                }
            }
            registry.pm_projects.entry(key.clone()).or_default();
        }
        AgentRosterAction::Remove { member_id } => {
            roster
                .members
                .retain(|member| member.agent_member_id != member_id);
            roster.validate().map_err(invalid)?;
            registry.profiles.remove(&member_id);
        }
        action => crate::agent_names::apply_roster_action(
            &mut roster,
            &history_path(),
            &default_tool,
            action,
        )?,
    }
    store_project_roster(&mut registry, &key, Some(roster))?;
    if project_roster(&registry, &key) != before {
        let roster = registry.roster.as_mut().expect("checked roster");
        roster.schema_version = 3;
        roster.revision = roster
            .revision
            .checked_add(1)
            .ok_or_else(|| invalid("Agent roster revision exhausted"))?;
        registry.schema_version = 3;
        registry.revision = registry
            .revision
            .checked_add(1)
            .ok_or_else(|| invalid("Agent registry revision exhausted"))?;
        ensure_cores(&mut registry);
        if let Some((model, reasoning)) = registration_tuning {
            let member = registry.roster.as_ref().unwrap().members.last().unwrap();
            let core = registry.profiles.get_mut(&member.agent_member_id).unwrap();
            core.model = model;
            core.reasoning = reasoning;
        }
        save(&registry)?;
    }
    let source = registry
        .sources
        .get(&key)
        .map(|source| source.after_json.as_str());
    project(&registry, &key, source)
}

/// Issue #7646: why `member` cannot leave the roster now. It reads the live PM
/// and assignment state of every project, so it follows a reassignment by
/// itself. Being a launch candidate is judged by [`is_replaceable_candidate`].
fn removal_guard(registry: &Registry, member: &AgentMember) -> io::Result<()> {
    let member_id = member.agent_member_id.as_str();
    if member_has_pm_duty(registry, member_id)? {
        return Err(invalid(format!(
            "Agent {} is a Project Manager; select another Project Manager before deleting this member",
            member.name
        )));
    }
    if let Some(project) = registry
        .project_assignments
        .iter()
        .find_map(|(project, assignments)| assignments.contains_key(member_id).then_some(project))
    {
        return Err(invalid(format!(
            "Agent {} retains an assignment in project {project}; wait for it to finish before deleting this member",
            member.name
        )));
    }
    for (source_key, source) in &registry.sources {
        let prefs = project(registry, source_key, Some(&source.after_json))?;
        let pinned = prefs
            .pending_launch_deliveries
            .iter()
            .any(|delivery| delivery.agent_member_id.as_deref() == Some(member_id))
            || prefs
                .agent_issue_schedule
                .reservations
                .iter()
                .any(|entry| entry.agent_member_id == member_id)
            || prefs
                .agent_switch_intents
                .values()
                .any(|intent| intent.request.member_id == member_id);
        if pinned {
            return Err(invalid(format!("Agent {} is starting work in project {source_key}; wait for its launch before deleting this member", member.name)));
        }
    }
    Ok(())
}

/// Every record of a conversation; none before the first one was kept.
fn recorded_sessions(sessions: &Path) -> io::Result<Vec<std::sync::Arc<gwt_agent::Session>>> {
    match gwt_agent::session_ledger::load_sessions_shared(sessions) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        read => read,
    }
}

/// Take back the places gwt made beyond `count` (work-slots FR-007): an
/// earlier version made one for every project an agent was shared by. Only a
/// place that never held any work goes; what a person registered, and every
/// place with an assignment, a history or a conversation, stays. Returns how
/// many went.
pub(crate) fn remove_unused_places(count: usize) -> io::Result<usize> {
    let sessions = gwt_core::paths::gwt_sessions_dir();
    // The first reading can take long. It is done before the lock, so that the
    // one under it finds the records already read.
    recorded_sessions(&sessions)?;
    let _guard = lock()?;
    let Some(mut registry) = load()?.filter(|registry| registry.phase == RegistryPhase::Active)
    else {
        return Ok(0);
    };
    let Some(roster) = &registry.roster else {
        return Ok(0);
    };
    let mut spare = roster.workforce().saturating_sub(count);
    if spare == 0 || !roster.members.iter().any(|member| member.place) {
        return Ok(0);
    }
    let mut used = BTreeSet::new();
    for project in registry.pm_projects.values() {
        used.extend(project.member_id.clone());
    }
    for assignments in registry.project_assignments.values() {
        used.extend(assignments.keys().cloned());
    }
    for histories in registry.store.histories.values() {
        used.extend(histories.keys().cloned());
    }
    // A project this read did not load may use any of them.
    if !registry.store.unloaded.is_empty() || !registry.store.unloaded_standalone.is_empty() {
        return Ok(0);
    }
    for (key, source) in &registry.sources {
        let prefs = project(&registry, key, Some(&source.after_json))?;
        used.extend(
            prefs
                .pending_launch_deliveries
                .iter()
                .filter_map(|delivery| delivery.agent_member_id.clone()),
        );
        used.extend(
            prefs
                .agent_issue_schedule
                .reservations
                .iter()
                .map(|entry| entry.agent_member_id.clone()),
        );
        used.extend(
            prefs
                .agent_switch_intents
                .values()
                .map(|intent| intent.request.member_id.clone()),
        );
        used.extend(
            decode(Some(&source.after_json))?
                .launch_profile_pool()
                .into_iter()
                .filter_map(|profile| profile.agent_member_id)
                .filter_map(|id| resolve(&registry, key, &id).ok()),
        );
    }
    // A conversation without an Issue leaves nothing in the registry once it
    // ends; only its own record says whose it was.
    for session in recorded_sessions(&sessions)? {
        let Some(id) = &session.agent_member_id else {
            continue;
        };
        if used.insert(id.clone()) {
            let known_as = registry.sources.values();
            used.extend(known_as.filter_map(|source| source.aliases.get(id).cloned()));
        }
    }
    let mut removed = BTreeSet::new();
    let roster = registry.roster.as_mut().expect("checked roster");
    for member in roster.members.iter().rev() {
        if spare == 0 {
            break;
        }
        if member.is_blank_place() && !used.contains(&member.agent_member_id) {
            removed.insert(member.agent_member_id.clone());
            spare -= 1;
        }
    }
    if removed.is_empty() {
        return Ok(0);
    }
    roster
        .members
        .retain(|member| !removed.contains(&member.agent_member_id));
    roster.validate().map_err(invalid)?;
    roster.revision = roster
        .revision
        .checked_add(1)
        .ok_or_else(|| invalid("Agent roster revision exhausted"))?;
    registry.profiles.retain(|id, _| !removed.contains(id));
    registry.revision = registry
        .revision
        .checked_add(1)
        .ok_or_else(|| invalid("Agent registry revision exhausted"))?;
    save(&registry)?;
    tracing::info!(
        removed = removed.len(),
        "places that never held work were taken back"
    );
    Ok(removed.len())
}

fn normalized_pm_path(path: &Path) -> PathBuf {
    dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn pm_session_identity(key: &ProjectKey, session: &gwt_agent::Session) -> io::Result<String> {
    pm_session_identity_in(
        &gwt_core::paths::gwt_project_dir(key),
        key.as_str(),
        session,
    )
}

/// An imported identity remains as historical provenance after unlinking
/// a foreign Session. Never use it to resolve or reap that other project's
/// PM. If an assignment still claims the Session, retain the conflict.
fn matches_legacy_pm(
    registry: &Registry,
    key: &ProjectKey,
    session: &gwt_agent::Session,
    proof: &PmLegacyMemberProof,
) -> io::Result<bool> {
    match pm_session_identity(key, session) {
        Ok(identity) if identity == proof.session_identity_sha256 => Ok(true),
        Err(_)
            if project_assignment(registry, key.as_str(), &proof.member_id)
                .is_none_or(|a| a.session_id.as_deref() != Some(&session.id)) =>
        {
            Ok(false)
        }
        _ => Err(invalid(
            "Legacy PM Session has a conflicting exact identity proof",
        )),
    }
}

/// [`pm_session_identity`] for an explicit project store directory, so the
/// state migration (#8550) can verify a legacy proof under any gwt home.
pub(crate) fn pm_session_identity_in(
    project_dir: &Path,
    key: &str,
    session: &gwt_agent::Session,
) -> io::Result<String> {
    let expected = normalized_pm_path(&project_dir.join("pm/worktree"));
    check_pm_owner(&expected, key, session)?;
    Ok(fingerprint(
        &serde_json::to_string(&(
            &session.id,
            key,
            expected,
            session.agent_id.command(),
            session.created_at,
        ))
        .map_err(io::Error::other)?,
    ))
}

fn check_pm_owner(expected: &Path, key: &str, session: &gwt_agent::Session) -> io::Result<()> {
    let mut conflicts = Vec::new();
    if normalized_pm_path(&session.worktree_path) != expected {
        conflicts.push(format!("worktree_path expected {}", expected.display()));
    }
    if session.repo_hash.as_deref().is_some_and(|hash| hash != key) {
        conflicts.push(format!("repo_hash expected {key}"));
    }
    if session.project_state_root.as_ref().is_some_and(|root| {
        root.exists() && gwt_core::paths::project_scope_hash(root).as_str() != key
    }) {
        conflicts.push(format!("project_state_root expected project {key}"));
    }
    if conflicts.is_empty() {
        return Ok(());
    }
    Err(invalid(format!(
        "PM Session ownership mismatch: {}.",
        conflicts.join("; ")
    )))
}

pub(crate) fn legacy_pm_reservation(key: &str, session: &str, proof: &str) -> String {
    format!(
        "pm-legacy:{}",
        fingerprint(&format!("{key}\n{session}\n{proof}"))
    )
}

fn pm_host_matches(assignment: &crate::agent_names::AgentMemberAssignment) -> bool {
    assignment.host_id == crate::process::current_hostname()
        && assignment.host_pid == std::process::id()
        && assignment.host_started_at.is_some_and(|started| {
            started > 0
                && Some(started) == crate::process::host_process_start_time(std::process::id())
        })
}

/// Issue #7472: whether a configured PM's existing assignment is a leftover
/// that a new launch may reconcile. Only an unspawned reservation (no bound
/// Session) whose reserving host incarnation is provably gone qualifies; the
/// liveness proof reuses the roster discipline (`assignment_is_busy`), so a
/// live holder, a bound Session, another host's reservation, and this
/// process's own in-flight attempt all stay busy and keep blocking.
///
/// Issue #7475 extends the same reconciliation to one Session-bound class:
/// a legacy reservation imported by the registry migration (see
/// `pm_legacy_assignment_is_dead`). Issue #7542 adds the second
/// Session-bound class: a modern reservation whose bound Session is
/// provably finished under the full multi-signal proof (see
/// `pm_bound_assignment_is_dead`), and the hostless re-import of a finished
/// current-format Session, which records no incarnation for that proof to
/// read (see `pm_hostless_import_is_dead`). Every other Session-bound
/// assignment keeps blocking so a resumable conversation is never displaced.
fn pm_leftover_assignment_is_dead(
    root: &Path,
    sessions: &Path,
    key: &str,
    registry: &Registry,
    member_id: &str,
    assignment: &crate::agent_names::AgentMemberAssignment,
) -> bool {
    if assignment.role != AgentAssignmentRole::Pm
        || assignment.project_key.as_deref() != Some(key)
        || pm_host_matches(assignment)
    {
        return false;
    }
    match &assignment.session_id {
        None => !crate::agent_names::assignment_is_busy(root, assignment, sessions),
        Some(session_id) => {
            (pm_legacy_assignment_is_dead(
                registry, sessions, key, member_id, session_id, assignment,
            ) && !crate::agent_names::assignment_is_busy(root, assignment, sessions))
                || pm_bound_assignment_is_dead(root, sessions, assignment)
                || (pm_hostless_import_is_dead(sessions, key, member_id, session_id, assignment)
                    && !crate::agent_names::assignment_is_busy(root, assignment, sessions))
        }
    }
}

/// Issue #7542: whether a Session-bound assignment is exactly the hostless
/// reservation `ensure_current_pm_identity` imports for a registered
/// current-format PM Session, bound to a Session that is provably finished.
/// That import happens when a new gwtd generation finds the registered PM
/// without an assignment and without a live runtime; it records neither a
/// reserving host nor a legacy proof, so no cancel, reap, adoption, or #7475
/// path can ever release it. The token must equal the one recomputed from the
/// bound Session's own identity and the Session must name this member, so a
/// hand-written `pm-legacy:` string never qualifies.
fn pm_hostless_import_is_dead(
    sessions: &Path,
    key: &str,
    member_id: &str,
    session_id: &str,
    assignment: &crate::agent_names::AgentMemberAssignment,
) -> bool {
    if assignment.host_pid != 0 || !assignment.host_id.is_empty() {
        return false;
    }
    let Ok(project) = ProjectKey::parse(key) else {
        return false;
    };
    let Ok(session) = gwt_agent::Session::load(&sessions.join(format!("{session_id}.toml"))) else {
        return false;
    };
    session.id == session_id
        && session.agent_member_id.as_deref() == Some(member_id)
        && matches!(
            session.status,
            gwt_agent::AgentStatus::Stopped | gwt_agent::AgentStatus::Interrupted
        )
        && pm_session_identity(&project, &session).is_ok_and(|identity| {
            assignment.reservation_id == legacy_pm_reservation(key, session_id, &identity)
        })
}

/// Issue #7542: whether the host incarnation that reserved `assignment` is
/// provably gone. The recorded (pid, start time) pair *is* the incarnation:
/// it is gone when the pid is dead, and when a different process now owns
/// the pid (its start time differs, so the recorded incarnation cannot
/// still exist). A live process whose start time cannot be read is not
/// proof of anything, so the check fails closed and PID-reuse ambiguity
/// never releases a reservation. Another host's incarnation can never be
/// proven gone from here.
fn pm_reserving_incarnation_is_gone(
    assignment: &crate::agent_names::AgentMemberAssignment,
) -> bool {
    if assignment.host_id != crate::process::current_hostname() {
        return false;
    }
    let Some(started) = assignment.host_started_at.filter(|started| *started > 0) else {
        return false;
    };
    if assignment.host_pid == std::process::id() {
        // This process is alive. A record naming it belongs to the current
        // incarnation only with this process's exact start time, which
        // `pm_host_matches` has already fenced; anything else is not a
        // provable death, so fail closed.
        return false;
    }
    match crate::process::host_process_start_time(assignment.host_pid) {
        Some(current) => current != started,
        None => !crate::process::is_host_process_alive(assignment.host_pid),
    }
}

/// Issue #7542: whether a Session-bound PM assignment under a modern
/// (non-legacy) reservation token is provably dead. Every signal must
/// agree: the bound Session loads with an exact identity, no launch
/// handshake is in flight for it, the reserving host incarnation is
/// provably gone, and the roster liveness discipline
/// (`assignment_is_busy`) reports it not busy — which itself requires the
/// Session inventory to show neither a live process nor an uncertainty,
/// and, for a Session still marked Running, the exact runtime proof
/// (execution identity, runtime incarnation, exited child tree). Anything
/// unprovable keeps blocking.
fn pm_bound_assignment_is_dead(
    root: &Path,
    sessions: &Path,
    assignment: &crate::agent_names::AgentMemberAssignment,
) -> bool {
    let Some(session_id) = assignment.session_id.as_deref() else {
        return false;
    };
    let Ok(session) = gwt_agent::Session::load(&sessions.join(format!("{session_id}.toml"))) else {
        return false;
    };
    if session.id != session_id {
        return false;
    }
    if !matches!(
        std::fs::symlink_metadata(gwt_agent::active_launch_handshake_path(
            sessions, session_id
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound
    ) {
        return false;
    }
    pm_reserving_incarnation_is_gone(assignment)
        && !crate::agent_names::assignment_is_busy(root, assignment, sessions)
}

/// Issue #7543 FR-001/FR-002: whether anything of a PM assignment still runs.
/// This is the one question a NEW launch asks about an assignment it cannot
/// prove dead. "Unknown" is not an answer that lasts: a holder that shows no
/// life is set aside (the quarantine record keeps it restorable), however the
/// assignment came to be left behind.
///
/// Signs of life are the agent process of the bound conversation, and the
/// reserving gwt process itself. The latter still holds a reservation without
/// a conversation, one being launched, and one it cannot observe. It no longer
/// holds a conversation whose agent has exited.
fn pm_holder_shows_life(
    root: &Path,
    sessions: &Path,
    assignment: &crate::agent_names::AgentMemberAssignment,
) -> bool {
    if assignment.role != AgentAssignmentRole::Pm {
        return true;
    }
    if assignment
        .session_id
        .as_deref()
        .is_some_and(|id| pm_conversation_is_running(sessions, id))
    {
        return true;
    }
    if !pm_reserving_host_is_alive(assignment) {
        return false;
    }
    let Some(id) = assignment.session_id.as_deref() else {
        return true;
    };
    let launching = !matches!(
        std::fs::symlink_metadata(gwt_agent::active_launch_handshake_path(sessions, id)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound
    );
    launching
        || !pm_session_is_lost(sessions, id)
            && crate::agent_names::assignment_is_busy(root, assignment, sessions)
}

/// Whether a Session file is gone or is not a Session: a conversation nobody
/// can come back to. A file that cannot be read just now is not lost.
fn pm_session_is_lost(sessions: &Path, id: &str) -> bool {
    gwt_agent::validate_session_id_path_component(id).is_err()
        || gwt_agent::Session::load(&sessions.join(format!("{id}.toml"))).is_err_and(|error| {
            matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::InvalidData
            )
        })
}

/// Whether the process that made the reservation still runs on this machine.
/// The recorded pid and start time identify it even if the machine was renamed
/// since. Without a start time, a process that took over the pid cannot be told
/// apart, so only this machine's own record counts.
fn pm_reserving_host_is_alive(assignment: &crate::agent_names::AgentMemberAssignment) -> bool {
    if assignment.host_pid == 0 {
        return false;
    }
    let recorded = assignment.host_started_at.filter(|started| *started > 0);
    match (
        recorded,
        crate::process::host_process_start_time(assignment.host_pid),
    ) {
        (Some(recorded), Some(current)) => recorded == current,
        _ => {
            assignment.host_id == crate::process::current_hostname()
                && crate::process::is_host_process_alive(assignment.host_pid)
        }
    }
}

/// Whether the agent process of a conversation runs under any gwt process.
/// It is read from what each launch recorded, so it does not need a readable
/// Session file.
pub fn pm_conversation_is_running(sessions: &Path, session_id: &str) -> bool {
    if gwt_agent::validate_session_id_path_component(session_id).is_err() {
        return false;
    }
    let (sidecars, all) = gwt_agent::runtime_sidecars::sidecars_found(sessions, session_id);
    // One that could not be looked for may be the running one.
    !all || sidecars.iter().any(|sidecar| {
        gwt_agent::SessionRuntimeState::load(&sidecar.path).is_ok_and(|runtime| {
            runtime
                .child_pid
                .filter(|pid| *pid > 0)
                .zip(runtime.child_started_at.filter(|started| *started > 0))
                .is_some_and(|(pid, started)| {
                    crate::process::exact_pty_process_tree_is_alive(pid, started)
                })
        })
    })
}

/// Issue #7543 AC-001: a registration whose conversation can never be resumed
/// — its Session file is gone or is not a Session — must not keep the project
/// without a PM. The one that can still be resumed is left to Resume.
fn release_lost_pm_registration(sessions: &Path, pm_path: &Path) -> io::Result<()> {
    let Some(registration) = crate::pm_registry::load_pm_prefs(pm_path)?.registration else {
        return Ok(());
    };
    let id = &registration.session_id;
    if !pm_session_is_lost(sessions, id) || pm_conversation_is_running(sessions, id) {
        return Ok(());
    }
    tracing::warn!(session_id = %id, "the registered PM conversation is lost; releasing it");
    crate::pm_registry::mutate_pm_prefs(pm_path, |prefs| {
        if prefs.registration.as_ref() == Some(&registration) {
            prefs.registration = None;
        }
    })?;
    Ok(())
}

/// Issue #7542: a stored PM registration fences NEW launches so a live
/// conversation is resumed, not displaced. The fence lifts only when the
/// registration names the very Session the configured PM's assignment is
/// bound to and that assignment is itself reconcilable — provably dead or
/// quarantinable — so both durable records describe the same wedged
/// launch. A registration naming any other Session that can still be resumed
/// keeps fencing.
fn pm_registration_is_reconcilable(
    root: &Path,
    sessions: &Path,
    registration: &crate::pm_registry::PmRegistration,
) -> bool {
    let key = gwt_core::paths::project_scope_hash(root);
    let Ok(Some(registry)) = load() else {
        return false;
    };
    let owner = if dedicated_member(&registry).is_some() {
        dedicated_pm::restart_member(&registry, &key, sessions, &registration.session_id).ok()
    } else {
        selected_pm_member(&registry, key.as_str())
    };
    let Some(member) = owner else {
        return false;
    };
    let Some(assignment) = member.assignment.as_ref() else {
        return false;
    };
    assignment.session_id.as_deref() == Some(registration.session_id.as_str())
        && (pm_leftover_assignment_is_dead(
            root,
            sessions,
            key.as_str(),
            &registry,
            &member.agent_member_id,
            assignment,
        ) || !pm_holder_shows_life(root, sessions, assignment))
}

/// Issue #7475: whether a Session-bound assignment is exactly the legacy
/// reservation the registry migration imported for this member, bound to a
/// Session that is provably finished. The stored legacy proof must name
/// this member for the bound Session and the reservation token must equal
/// the token recomputed from that proof, so a hand-written `pm-legacy:`
/// string or another member's proof never qualifies. A legacy reservation
/// records no reserving host (`host_pid` 0), so no release path can ever
/// match it; without this proof the assignment wedges every later launch.
/// The bound Session must load with an exact identity and a finished
/// status; a missing Session file stays unprovable here and in
/// `assignment_is_busy`, so it keeps blocking.
fn pm_legacy_assignment_is_dead(
    registry: &Registry,
    sessions: &Path,
    key: &str,
    member_id: &str,
    session_id: &str,
    assignment: &crate::agent_names::AgentMemberAssignment,
) -> bool {
    let Some(proof) = registry
        .pm_projects
        .get(key)
        .and_then(|project| project.legacy_sessions.get(session_id))
    else {
        return false;
    };
    if proof.member_id != member_id
        || assignment.reservation_id
            != legacy_pm_reservation(key, session_id, &proof.session_identity_sha256)
    {
        return false;
    }
    let Ok(session) = gwt_agent::Session::load(&sessions.join(format!("{session_id}.toml"))) else {
        return false;
    };
    session.id == session_id
        && matches!(
            session.status,
            gwt_agent::AgentStatus::Stopped | gwt_agent::AgentStatus::Interrupted
        )
}

fn commit_pm_identity(registry: &mut Registry) -> io::Result<()> {
    commit_pm_identity_proving(registry, Mirrors::All)
}

fn commit_pm_identity_proving(registry: &mut Registry, mirrors: Mirrors<'_>) -> io::Result<()> {
    let roster = registry
        .roster
        .as_mut()
        .ok_or_else(|| invalid("PM member roster is unavailable"))?;
    roster.schema_version = 3;
    roster.revision = roster
        .revision
        .checked_add(1)
        .ok_or_else(|| invalid("Agent roster revision exhausted"))?;
    registry.schema_version = 3;
    registry.revision = registry
        .revision
        .checked_add(1)
        .ok_or_else(|| invalid("Agent registry revision exhausted"))?;
    ensure_cores(registry);
    save_proving(registry, mirrors)
}

pub(crate) fn pm_assignment(
    root: &Path,
    member_id: &str,
    reservation: &str,
) -> io::Result<Option<crate::agent_names::AgentMemberAssignment>> {
    let key = gwt_core::paths::project_scope_hash(root);
    let Some(registry) = load()? else {
        return Ok(None);
    };
    let Some(assignment) = project_assignment(&registry, key.as_str(), member_id)
        .filter(|assignment| assignment.role == AgentAssignmentRole::Pm)
    else {
        return Ok(None);
    };
    if assignment.project_key.as_deref() != Some(key.as_str()) {
        return Err(invalid("PM reservation belongs to another exact project"));
    }
    if assignment.reservation_id != reservation {
        return Err(invalid(
            "Exact PM reservation changed; retain the current assignment",
        ));
    }
    Ok(Some(assignment.clone()))
}

pub struct PreparedPmMember {
    pub member: AgentMember,
    pub profile: crate::pm_registry::PmLaunchProfile,
    pub prior_assignment: Option<crate::agent_names::AgentMemberAssignment>,
}

pub(crate) struct PmLaunchDraft<'a> {
    pub predecessor_session_id: Option<&'a str>,
    pub member_id: Option<&'a str>,
    pub profile_revision: &'a str,
    pub agent_id: &'a str,
    pub model: Option<&'a str>,
    pub reasoning: Option<&'a str>,
    pub codex_speed: gwt_agent::CodexSpeed,
    pub fast_mode: bool,
}

/// Trusted canonical NEW only. Captures selection and PM tuning together.
pub fn reserve_new_pm_member(
    root: &Path,
    sessions: &Path,
    worktree: &Path,
    reservation: &str,
) -> io::Result<PreparedPmMember> {
    reserve_new_pm_member_inner(root, sessions, worktree, reservation, None)
}

pub(crate) fn reserve_new_pm_member_from_draft(
    root: &Path,
    sessions: &Path,
    worktree: &Path,
    reservation: &str,
    draft: &PmLaunchDraft<'_>,
) -> io::Result<PreparedPmMember> {
    reserve_new_pm_member_inner(root, sessions, worktree, reservation, Some(draft))
}

fn reserve_new_pm_member_inner(
    root: &Path,
    sessions: &Path,
    worktree: &Path,
    reservation: &str,
    draft: Option<&PmLaunchDraft<'_>>,
) -> io::Result<PreparedPmMember> {
    let key = gwt_core::paths::project_scope_hash(root);
    if normalized_pm_path(worktree)
        != normalized_pm_path(&crate::pm_registry::pm_worktree_path_for_repo_path(root))
    {
        return Err(invalid(
            "PM launch requires this project's canonical PM worktree",
        ));
    }
    let pm_path = crate::pm_registry::pm_prefs_path_for_repo_path(root);
    release_lost_pm_registration(sessions, &pm_path)?;
    ensure_current_pm_identity(root, sessions)?;
    ensure_active_for_owner(root)?;
    let started = crate::process::host_process_start_time(std::process::id())
        .filter(|started| *started > 0)
        .ok_or_else(|| {
            invalid("PM reserving host identity is unknown; retry from its project owner")
        })?;
    // Issue #7542: a stored registration normally fences NEW launches so a
    // live conversation is resumed, not displaced. When the registration
    // names the very Session the configured PM's wedged assignment is bound
    // to and that assignment is reconcilable (provably dead or
    // quarantinable), both records describe the same dead launch: clear the
    // registration first, then let the assignment handling below reconcile
    // or quarantine the assignment in the same launch. Clearing first keeps
    // a later failure retryable — the wedged assignment still fences, the
    // registration no longer double-fences.
    if let Some(registration) = crate::pm_registry::load_pm_prefs(&pm_path)?.registration {
        if !pm_registration_is_reconcilable(root, sessions, &registration) {
            return Err(invalid(
                "Resume the registered PM conversation before starting a new PM",
            ));
        }
        let wedged_session = registration.session_id.clone();
        crate::pm_registry::mutate_pm_prefs(&pm_path, |prefs| {
            if prefs
                .registration
                .as_ref()
                .is_some_and(|current| current.session_id == wedged_session)
            {
                prefs.registration = None;
            }
        })?;
    }
    let predecessor = draft.and_then(|draft| draft.predecessor_session_id);
    let _source_lease = gwt_agent::acquire_session_path_leases(sessions, predecessor.as_slice())?;
    crate::pm_registry::with_pm_prefs_snapshot(&pm_path, |prefs| {
        if prefs.registration.is_some() {
            return Err(invalid(
                "Resume the registered PM conversation before starting a new PM",
            ));
        }
        let profile = prefs.settings.launch_profile_with_agent_defaults(root);
        let revision = crate::pm_registry::pm_profile_revision(prefs);
        let expected_assignment = crate::agent_names::AgentMemberAssignment {
            role: AgentAssignmentRole::Pm,
            // Restart uses current settings after deregistration, unlike
            // Resume. Keep the assignment unbound until its successor is
            // published. A validated Session ID cannot contain a slash.
            pm_profile_revision: Some(match predecessor {
                Some(id) => format!("pm-restart-v1:{id}/{revision}"),
                None => revision.clone(),
            }),
            project_key: Some(key.to_string()),
            reservation_id: reservation.into(),
            session_id: None,
            issue_number: None,
            spec_number: None,
            delivery_id: None,
            host_id: crate::process::current_hostname(),
            host_pid: std::process::id(),
            host_started_at: Some(started),
            scope: None,
            restore: None,
            succeeded_sessions: Vec::new(),
        };
        let _guard = lock()?;
        let mut registry =
            load()?.ok_or_else(|| invalid("PM registry activation is unavailable"))?;
        if registry.phase != RegistryPhase::Active {
            return Err(invalid(
                "Agent registry is prepared; inspect agent.registry.status and reconcile",
            ));
        }
        confirm_durable()?;
        // The draft's tool was chosen by the room left then; what matters here
        // is that the Project Manager may still use it (Issue #9052).
        let tool = match draft {
            Some(draft)
                if crate::pm_registry::project_manager_can_use(
                    &profile.agent_id,
                    draft.agent_id,
                ) =>
            {
                draft.agent_id.to_string()
            }
            _ => crate::pm_registry::project_manager_place(root, &profile.agent_id, None).tool,
        };
        let selected = selected_pm_member(&registry, key.as_str());
        let profile =
            profile.for_project_manager(&tool, selected.as_ref().map(|member| &member.traits));
        let restart = predecessor
            .filter(|_| dedicated_member(&registry).is_some())
            .map(|id| dedicated_pm::restart_member(&registry, &key, sessions, id))
            .transpose()?;
        if let Some(draft) = draft {
            let selected = restart
                .clone()
                .or_else(|| selected_pm_member(&registry, key.as_str()));
            let bootstrap_replay = draft.member_id.is_none()
                && selected
                    .as_ref()
                    .is_some_and(|member| member.assignment.as_ref() == Some(&expected_assignment));
            if selected
                .as_ref()
                .map(|member| member.agent_member_id.as_str())
                != draft.member_id
                && !bootstrap_replay
                || revision != draft.profile_revision
                || profile.agent_id != draft.agent_id
                || profile.model.as_deref() != draft.model
                || profile.reasoning.as_deref() != draft.reasoning
                || (if profile.agent_id == "codex" {
                    profile.codex_speed.unwrap_or_default()
                } else {
                    gwt_agent::CodexSpeed::Off
                }) != draft.codex_speed
                || (profile.fast_mode.unwrap_or(false)
                    && gwt_agent::resolve_agent_id(&profile.agent_id)
                        .is_some_and(|agent| agent.supports_fast_mode()))
                    != draft.fast_mode
            {
                return Err(invalid(
                    "PM selection or profile changed during preparation; refresh and retry NEW",
                ));
            }
        }
        if selected_pm_member(&registry, key.as_str()).is_none() {
            let roster = registry.roster.get_or_insert_with(|| AgentRoster {
                schema_version: 3,
                revision: 0,
                members: Vec::new(),
            });
            // Issue #7731: the agent designated in the first-run setup
            // serves as PM here. A designation nobody can fill — unreadable,
            // or naming a member who left — changes nothing.
            let designation = crate::first_run_setup::load_designation().ok().flatten();
            let designated = designation.as_ref().and_then(|designation| {
                roster
                    .members
                    .iter()
                    .position(|member| designation.names(&member.agent_member_id, &member.name))
            });
            let index = match designated {
                Some(index) => index,
                None => {
                    let new_name = designation
                        .as_ref()
                        .filter(|designation| designation.member_id.is_none())
                        .map(|designation| designation.name.as_str())
                        // Another member already holds this name.
                        .filter(|name| {
                            !roster.members.iter().any(|member| {
                                member.name.trim().to_lowercase() == name.trim().to_lowercase()
                            })
                        });
                    roster
                        .add(&history_path(), Some(profile.agent_id.clone()), new_name)
                        .map_err(io::Error::other)?;
                    let index = roster.members.len() - 1;
                    if new_name.is_some() {
                        // Later projects find this member by id, so a rename
                        // keeps the designation.
                        let _ = crate::first_run_setup::save_designation(
                            &crate::first_run_setup::PmDesignation {
                                member_id: Some(roster.members[index].agent_member_id.clone()),
                                name: roster.members[index].name.clone(),
                            },
                        );
                    }
                    index
                }
            };
            let member = &mut roster.members[index];
            member.pm_eligible = true;
            registry
                .pm_projects
                .entry(key.to_string())
                .or_default()
                .member_id = Some(member.agent_member_id.clone());
        }
        let mut member = restart
            .or_else(|| selected_pm_member(&registry, key.as_str()))
            .expect("configured member");
        registry
            .pm_projects
            .entry(key.to_string())
            .or_default()
            .member_id = Some(member.agent_member_id.clone());
        if !member.pm_eligible {
            return Err(invalid("Configured PM must be PM-eligible"));
        }
        // A pre-cutover conversation may still own this project's PM slot.
        // Apply the same live-owner fence and cleanup to its original ID
        // before reserving the new dedicated ID.
        let mut owners = vec![member.clone()];
        if dedicated_member(&registry).is_some() {
            if let Some(assignments) = registry.project_assignments.get(key.as_str()) {
                owners.extend(assignments.iter().filter_map(|(id, assignment)| {
                    (assignment.role == AgentAssignmentRole::Pm && id != &member.agent_member_id)
                        .then(|| project_member(&registry, key.as_str(), id))
                        .flatten()
                }));
            }
        }
        for owner in &owners {
            let Some(assignment) = &owner.assignment else {
                continue;
            };
            if assignment == &expected_assignment {
                if owners.len() != 1 {
                    return Err(invalid("This project has a conflicting PM reservation."));
                }
                return Ok(PreparedPmMember {
                    member: member.clone(),
                    profile,
                    prior_assignment: None,
                });
            }
            if !pm_leftover_assignment_is_dead(
                root,
                sessions,
                key.as_str(),
                &registry,
                &owner.agent_member_id,
                assignment,
            ) {
                if pm_holder_shows_life(root, sessions, assignment) {
                    return Err(invalid(format!("PM {} retains a live or unknown reservation; resume its conversation or stop it first", owner.name)));
                }
                // Issue #7542 quarantine fallback: nothing of the holder
                // runs, but its conversation is not provably finished, so
                // the assignment must not be deleted. Park it verbatim in
                // the project's quarantine record — the Session file stays
                // untouched and `restore_quarantined_pm_assignment` can
                // bring the assignment back exactly — and fall through to
                // the fresh reservation below, so no durable state can
                // wedge every future PM launch behind a dead generation.
                // Without a conversation there is nothing to bring back.
                if let Some(session_id) = &assignment.session_id {
                    let record = PmQuarantinedAssignment {
                        assignment: assignment.clone(),
                        reason: format!(
                            "nothing of its holder runs; bound Session {session_id} was not provably finished, so the assignment was quarantined instead of deleted"
                        ),
                        quarantined_at_unix: std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|elapsed| elapsed.as_secs())
                            .unwrap_or_default(),
                    };
                    registry
                        .pm_projects
                        .entry(key.to_string())
                        .or_default()
                        .quarantined_assignments
                        .insert(owner.agent_member_id.clone(), record);
                }
            }
            // Issue #7472: the reserving gwtd incarnation is gone and no
            // Session was ever bound, so no owner remains that could cancel
            // or reap this reservation. Reconcile it as part of this launch
            // instead of wedging every future PM launch on it; the fresh
            // assignment is written and committed below.
            //
            // Issue #7475: the same holds for a legacy reservation imported
            // by the registry migration whose bound Session is provably
            // finished — it records no reserving host, so no cancel, reap,
            // or adoption path can ever release it.
            //
            // Issue #7542: the same holds for a modern Session-bound
            // reservation whose bound Session is provably finished under
            // the multi-signal proof in `pm_bound_assignment_is_dead`, and
            // for a quarantinable assignment, which is parked above rather
            // than deleted.
            set_project_assignment(&mut registry, key.as_str(), &owner.agent_member_id, None);
        }
        member.assignment = Some(expected_assignment);
        set_project_assignment(
            &mut registry,
            key.as_str(),
            &member.agent_member_id,
            member.assignment.clone(),
        );
        commit_pm_identity(&mut registry)?;
        Ok(PreparedPmMember {
            member,
            profile,
            prior_assignment: None,
        })
    })
}

/// Issue #7542: restore a PM assignment previously parked by the
/// quarantine fallback in `reserve_new_pm_member_inner`. The parked
/// assignment returns verbatim — same reservation token, same bound
/// Session — and the quarantine record is removed in the same commit, so
/// the member's conversation becomes resumable exactly as it was.
///
/// Restoration is allowed only while the member's current assignment
/// cannot belong to a live conversation: no assignment at all, or this
/// host incarnation's own unspawned reservation (the fresh NEW reservation
/// the quarantine made room for, before any Session was bound to it).
/// Anything else is an explicit error, never a silent overwrite.
// The operator surface that calls this lands with the GUI affordance in
// the follow-up slice (Issue #7543); the registry path itself is complete
// and covered by tests here.
#[allow(dead_code)]
pub(crate) fn restore_quarantined_pm_assignment(
    root: &Path,
    member_id: &str,
) -> io::Result<crate::agent_names::AgentMemberAssignment> {
    let key = gwt_core::paths::project_scope_hash(root);
    let _guard = lock()?;
    let mut registry = load()?.ok_or_else(|| invalid("PM registry activation is unavailable"))?;
    if registry.phase != RegistryPhase::Active {
        return Err(invalid(
            "Agent registry is prepared; inspect agent.registry.status and reconcile",
        ));
    }
    confirm_durable()?;
    let record = registry
        .pm_projects
        .get(key.as_str())
        .and_then(|project| project.quarantined_assignments.get(member_id))
        .cloned()
        .ok_or_else(|| invalid("No quarantined PM assignment is recorded for this member"))?;
    let replaceable = match project_assignment(&registry, key.as_str(), member_id) {
        None => true,
        Some(current) => current.session_id.is_none() && pm_host_matches(current),
    };
    if !replaceable {
        return Err(invalid(
            "The current PM assignment belongs to a live or unknown conversation; stop it before restoring the quarantined assignment",
        ));
    }
    registry
        .pm_projects
        .get_mut(key.as_str())
        .expect("quarantine record exists")
        .quarantined_assignments
        .remove(member_id);
    set_project_assignment(
        &mut registry,
        key.as_str(),
        member_id,
        Some(record.assignment.clone()),
    );
    commit_pm_identity(&mut registry)?;
    Ok(record.assignment)
}

pub(crate) fn cancel_unspawned_pm_member(
    root: &Path,
    sessions: &Path,
    member_id: &str,
    reservation: &str,
    candidate: Option<&gwt_agent::Session>,
    prior: Option<(
        &gwt_agent::Session,
        Option<&crate::agent_names::AgentMemberAssignment>,
    )>,
) -> io::Result<bool> {
    let key = gwt_core::paths::project_scope_hash(root);
    let Some(observed) = load()?
        .and_then(|registry| project_assignment(&registry, key.as_str(), member_id).cloned())
        .filter(|assignment| {
            assignment.role == AgentAssignmentRole::Pm && assignment.reservation_id == reservation
        })
    else {
        return Ok(false);
    };
    if observed.project_key.as_deref() != Some(key.as_str()) || !pm_host_matches(&observed) {
        return Err(invalid(
            "Only the exact reserving PM host may cancel this attempt",
        ));
    }
    let mut ids = Vec::new();
    if candidate.is_some_and(|candidate| {
        prior.is_some_and(|(source, _)| source.id == candidate.id)
            || candidate.restore_source_session_id.is_some()
                && candidate.restore_source_session_id.as_deref()
                    != restart_receipt(&observed).map(|(id, _)| id)
                && !prior.is_some_and(|(source, _)| {
                    candidate.restore_source_session_id.as_deref() == Some(source.id.as_str())
                })
    }) {
        return Err(invalid(
            "PM cancellation has no captured original-conversation receipt",
        ));
    }
    if let Some(candidate) = candidate {
        ids.push(candidate.id.as_str());
    }
    if let Some((source, _)) = prior {
        ids.push(source.id.as_str());
    }
    let _leases = gwt_agent::acquire_session_path_leases(sessions, &ids)?;
    let mut runtime_writers = Vec::new();
    let mut runtime_publications = Vec::new();
    for id in &ids {
        let runtime = gwt_agent::runtime_state_path(sessions, id);
        runtime_writers.push(gwt_agent::session::runtime_writer_lease(&runtime)?);
        runtime_publications.push(gwt_agent::session::runtime_publication_lease(&runtime)?);
        if gwt_agent::active_launch_handshake_path(sessions, id).try_exists()? {
            return Err(invalid(
                "PM cancellation retains an active or unknown launch attempt",
            ));
        }
    }
    if let Some(candidate) = candidate {
        pm_session_identity(&key, candidate)?;
        if candidate.agent_member_id.as_deref() != Some(member_id)
            || candidate.status != gwt_agent::AgentStatus::Stopped
            || candidate.execution_binding.is_some()
            || prior.is_some_and(|(source, _)| source.id == candidate.id)
        {
            return Err(invalid(
                "PM cancellation has no exact stopped successor candidate",
            ));
        }
        let current = gwt_agent::Session::load(&sessions.join(format!("{}.toml", candidate.id)))?;
        if serde_json::to_value(&current).map_err(io::Error::other)?
            != serde_json::to_value(candidate).map_err(io::Error::other)?
            || gwt_agent::runtime_state_path(sessions, &candidate.id).try_exists()?
        {
            return Err(invalid(
                "PM candidate or provisional runtime changed; retain its reservation",
            ));
        }
        let observation = crate::session_inventory::observe_session(candidate, sessions);
        if !observation.sessions.is_empty() || !observation.uncertainties.is_empty() {
            return Err(invalid(
                "PM candidate retains published or uncertain runtime evidence",
            ));
        }
    }
    if let Some((source, _)) = prior {
        let current = gwt_agent::Session::load(&sessions.join(format!("{}.toml", source.id)))?;
        if serde_json::to_value(&current).map_err(io::Error::other)?
            != serde_json::to_value(source).map_err(io::Error::other)?
        {
            return Err(invalid(
                "Original PM conversation changed before reservation restoration",
            ));
        }
        let observation = crate::session_inventory::observe_session(source, sessions);
        if !observation.sessions.is_empty() || !observation.uncertainties.is_empty() {
            return Err(invalid(
                "Original PM conversation retains live or unknown runtime evidence",
            ));
        }
    }
    let allowed_session = observed.session_id.as_deref().is_none_or(|id| {
        candidate.is_some_and(|candidate| candidate.id == id)
            || prior.is_some_and(|(source, _)| source.id == id)
    });
    if !allowed_session || candidate.is_none() && prior.is_none() && observed.session_id.is_some() {
        return Err(invalid(
            "PM cancellation has no positive proof for its bound Session",
        ));
    }
    let pm_path = crate::pm_registry::pm_prefs_path_for_repo_path(root);
    crate::pm_registry::with_pm_prefs_snapshot(&pm_path, |prefs| {
        let _guard = lock()?;
        let mut registry = load()?.ok_or_else(|| invalid("PM registry is unavailable"))?;
        if registry.phase != RegistryPhase::Active {
            return Err(invalid(
                "Agent registry is prepared; inspect agent.registry.status and reconcile",
            ));
        }
        confirm_durable()?;
        if let Some((source, previous)) = prior {
            pm_session_identity(&key, source)?;
            if !prefs
                .registration
                .as_ref()
                .is_some_and(|registration| registration.session_id == source.id)
                || (SessionMemberSnapshot {
                    registry: Some(registry.clone()),
                })
                .resolve_session(source)?
                .as_deref()
                    != Some(member_id)
                || observed.pm_profile_revision.as_deref()
                    != Some(pm_session_profile_revision(source).as_str())
                || previous.is_some_and(|assignment| {
                    assignment.role != AgentAssignmentRole::Pm
                        || assignment.project_key.as_deref() != Some(key.as_str())
                        || assignment.session_id.as_deref() != Some(source.id.as_str())
                })
            {
                return Err(invalid(
                    "PM restore proof changed before prior reservation restoration",
                ));
            }
        }
        if project_assignment(&registry, key.as_str(), member_id) != Some(&observed) {
            return Ok(false);
        }
        set_project_assignment(
            &mut registry,
            key.as_str(),
            member_id,
            prior.and_then(|(_, previous)| previous.cloned()),
        );
        commit_pm_identity(&mut registry)?;
        Ok(true)
    })
}

pub(crate) fn reserve_resume_pm_member(
    root: &Path,
    sessions: &Path,
    source: &gwt_agent::Session,
    reservation: &str,
    worktree_reserved: bool,
) -> io::Result<PreparedPmMember> {
    if worktree_reserved {
        return Err(invalid(
            "The original PM worktree is already reserved by its owner",
        ));
    }
    ensure_current_pm_identity(root, sessions)?;
    let key = gwt_core::paths::project_scope_hash(root);
    pm_session_identity(&key, source)?;
    let started = crate::process::host_process_start_time(std::process::id())
        .filter(|started| *started > 0)
        .ok_or_else(|| invalid("PM reserving host identity is unknown"))?;
    gwt_agent::with_session_path_lease(sessions, &source.id, |state| {
        let current = match state {
            gwt_agent::SessionPathState::Present(current) => current,
            gwt_agent::SessionPathState::Missing => {
                return Err(invalid("Original PM conversation is unavailable"))
            }
            gwt_agent::SessionPathState::Error(error) => return Err(error),
        };
        if serde_json::to_value(&current).map_err(io::Error::other)?
            != serde_json::to_value(source).map_err(io::Error::other)?
        {
            return Err(invalid(
                "Original PM conversation changed; refresh and retry Resume",
            ));
        }
        let runtime = gwt_agent::runtime_state_path(sessions, &source.id);
        let _writer = gwt_agent::session::runtime_writer_lease(&runtime)?;
        let _publication = gwt_agent::session::runtime_publication_lease(&runtime)?;
        let observation = crate::session_inventory::observe_session(source, sessions);
        if !observation.sessions.is_empty() || !observation.uncertainties.is_empty() {
            return Err(invalid(
                "Registered PM conversation retains live or unknown runtime evidence",
            ));
        }
        if gwt_agent::active_launch_handshake_path(sessions, &source.id).try_exists()? {
            return Err(invalid(
                "Registered PM retains an active or unknown launch attempt",
            ));
        }
        let pm_path = crate::pm_registry::pm_prefs_path_for_repo_path(root);
        crate::pm_registry::with_pm_prefs_snapshot(&pm_path, |prefs| {
            if !prefs.registration.as_ref().is_some_and(|registration| {
                registration.session_id == source.id
                    && registration.agent_id == source.agent_id.command()
                    && normalized_pm_path(Path::new(&registration.worktree_path))
                        == normalized_pm_path(&source.worktree_path)
            }) {
                return Err(invalid(
                    "Resume must retain the project's exact registered PM conversation",
                ));
            }
            let _guard = lock()?;
            let mut registry = load()?.ok_or_else(|| invalid("PM registry is unavailable"))?;
            if registry.phase != RegistryPhase::Active {
                return Err(invalid(
                    "Agent registry is prepared; inspect agent.registry.status and reconcile",
                ));
            }
            confirm_durable()?;
            let id = (SessionMemberSnapshot {
                registry: Some(registry.clone()),
            })
            .resolve_session(source)?
            .ok_or_else(|| invalid("Original PM member proof is unavailable"))?;
            let mut member = project_member(&registry, key.as_str(), &id)
                .ok_or_else(|| invalid("Original PM member is unavailable"))?;
            if member
                .pm_project_key
                .as_deref()
                .is_some_and(|project| project != key.as_str())
            {
                return Err(invalid(
                    "Original PM member is configured for a different project",
                ));
            }
            let prior_assignment = member.assignment.clone();
            let revision = pm_session_profile_revision(source);
            if let Some(assignment) = &prior_assignment {
                if assignment.role != AgentAssignmentRole::Pm
                    || assignment.project_key.as_deref() != Some(key.as_str())
                    || assignment.session_id.as_deref() != Some(source.id.as_str())
                    || !assignment.host_id.is_empty()
                        && assignment.host_id != crate::process::current_hostname()
                        && pm_reserving_host_is_alive(assignment)
                {
                    return Err(invalid(
                        "Original PM member retains a foreign or conflicting assignment",
                    ));
                }
                if assignment.host_pid > 0
                    && crate::process::is_host_process_alive(assignment.host_pid)
                {
                    let observed_start =
                        crate::process::host_process_start_time(assignment.host_pid);
                    if assignment.host_started_at.is_none() || observed_start.is_none() {
                        return Err(invalid("Original PM reserving host identity is unknown"));
                    }
                    if observed_start == assignment.host_started_at && !pm_host_matches(assignment)
                    {
                        return Err(invalid("The original PM host is still alive; resume it through its exact owner"));
                    }
                }
                if assignment.reservation_id == reservation
                    && assignment.pm_profile_revision.as_deref() == Some(revision.as_str())
                    && pm_host_matches(assignment)
                {
                    return Ok(PreparedPmMember {
                        member: member.clone(),
                        profile: crate::pm_registry::PmLaunchProfile {
                            agent_id: source.agent_id.command().into(),
                            model: source.model.clone(),
                            reasoning: source.reasoning_level.clone(),
                            version: source.tool_version_selector.clone(),
                            codex_speed: Some(source.codex_speed()),
                            fast_mode: Some(source.fast_mode_enabled()),
                        },
                        prior_assignment,
                    });
                }
            }
            member.assignment = Some(crate::agent_names::AgentMemberAssignment {
                role: AgentAssignmentRole::Pm,
                pm_profile_revision: Some(revision),
                project_key: Some(key.to_string()),
                reservation_id: reservation.into(),
                session_id: Some(source.id.clone()),
                issue_number: None,
                spec_number: None,
                delivery_id: None,
                host_id: crate::process::current_hostname(),
                host_pid: std::process::id(),
                host_started_at: Some(started),
                scope: None,
                restore: None,
                succeeded_sessions: Vec::new(),
            });
            set_project_assignment(
                &mut registry,
                key.as_str(),
                &member.agent_member_id,
                member.assignment.clone(),
            );
            commit_pm_identity(&mut registry)?;
            Ok(PreparedPmMember {
                member,
                profile: crate::pm_registry::PmLaunchProfile {
                    agent_id: source.agent_id.command().into(),
                    model: source.model.clone(),
                    reasoning: source.reasoning_level.clone(),
                    version: source.tool_version_selector.clone(),
                    codex_speed: Some(source.codex_speed()),
                    fast_mode: Some(source.fast_mode_enabled()),
                },
                prior_assignment,
            })
        })
    })
}

/// This process now runs the PM of `session_id`, whose former host is gone
/// (Issue #9051). Returns false when no such assignment waits for a host.
#[cfg(unix)]
pub(crate) fn take_over_pm_seat(root: &Path, session_id: &str) -> io::Result<bool> {
    let key = gwt_core::paths::project_scope_hash(root);
    let held = |registry: &Registry| {
        registry
            .project_assignments
            .get(key.as_str())?
            .iter()
            .find(|(_, assignment)| {
                assignment.role == AgentAssignmentRole::Pm
                    && assignment.session_id.as_deref() == Some(session_id)
                    && pm_reserving_incarnation_is_gone(assignment)
            })
            .map(|(member, assignment)| (member.clone(), assignment.clone()))
    };
    if load()?.as_ref().and_then(held).is_none() {
        return Ok(false);
    }
    let started = crate::process::host_process_start_time(std::process::id())
        .filter(|started| *started > 0)
        .ok_or_else(|| invalid("PM host identity is unknown"))?;
    let _guard = lock()?;
    let mut registry = load()?.ok_or_else(|| invalid("PM registry is unavailable"))?;
    confirm_durable()?;
    let Some((member, mut assignment)) = held(&registry) else {
        return Ok(false);
    };
    assignment.host_pid = std::process::id();
    assignment.host_started_at = Some(started);
    set_project_assignment(&mut registry, key.as_str(), &member, Some(assignment));
    commit_pm_identity(&mut registry)?;
    Ok(true)
}

fn restart_receipt(assignment: &crate::agent_names::AgentMemberAssignment) -> Option<(&str, &str)> {
    assignment
        .pm_profile_revision
        .as_deref()?
        .strip_prefix("pm-restart-v1:")?
        .split_once('/')
}

fn pm_session_profile_revision(session: &gwt_agent::Session) -> String {
    format!(
        "pm-session-profile-v1:{}",
        fingerprint(
            &serde_json::to_string(&(
                session.agent_id.command(),
                &session.model,
                &session.reasoning_level,
                &session.tool_version_selector,
                &session.tool_version,
            ))
            .expect("serializable PM Session profile")
        )
    )
}

pub(crate) fn bind_pm_member_session(
    root: &Path,
    member_id: &str,
    reservation: &str,
    session_id: &str,
) -> io::Result<()> {
    bind_prepared_pm_member_session(root, member_id, reservation, session_id, None)
}

pub(crate) fn bind_prepared_pm_member_session(
    root: &Path,
    member_id: &str,
    reservation: &str,
    session_id: &str,
    profile_revision: Option<&str>,
) -> io::Result<()> {
    let key = gwt_core::paths::project_scope_hash(root);
    let expected = pm_assignment(root, member_id, reservation)?
        .ok_or_else(|| invalid("Exact PM reservation changed; refresh Agents before retrying"))?;
    let sessions = gwt_core::paths::gwt_sessions_dir();
    let mut ids = vec![session_id];
    let restart = restart_receipt(&expected);
    let revision = restart
        .map(|(_, profile)| profile)
        .or(expected.pm_profile_revision.as_deref());
    if let Some(source) = restart
        .map(|(id, _)| id)
        .or(expected.session_id.as_deref())
        .filter(|source| *source != session_id)
    {
        ids.push(source);
    }
    let _leases = gwt_agent::acquire_session_path_leases(&sessions, &ids)?;
    let candidate = gwt_agent::Session::load(&sessions.join(format!("{session_id}.toml")))?;
    pm_session_identity(&key, &candidate)?;
    if candidate.id != session_id || candidate.agent_member_id.as_deref() != Some(member_id) {
        return Err(invalid(
            "PM candidate has a different exact member or Session",
        ));
    }
    let pm_path = crate::pm_registry::pm_prefs_path_for_repo_path(root);
    crate::pm_registry::with_pm_prefs_snapshot(&pm_path, |prefs| {
        let launch_profile = (candidate.restore_source_session_id.is_none() || restart.is_some())
            .then(|| prefs.settings.launch_profile_with_agent_defaults(root));
        let _guard = lock()?;
        let mut registry = load()?.ok_or_else(|| invalid("PM registry is unavailable"))?;
        if registry.phase != RegistryPhase::Active {
            return Err(invalid(
                "Agent registry is prepared; inspect agent.registry.status and reconcile",
            ));
        }
        confirm_durable()?;
        let member = project_member(&registry, key.as_str(), member_id)
            .ok_or_else(|| invalid("PM member is unavailable"))?;
        if member.assignment.as_ref() != Some(&expected)
            || !pm_host_matches(&expected)
            || profile_revision.is_some_and(|profile| revision != Some(profile))
        {
            return Err(invalid(
                "Exact PM reservation, captured profile or reserving host changed",
            ));
        }
        if expected.session_id.as_deref() == Some(session_id) {
            return Ok(());
        }
        if let Some(source_id) = candidate
            .restore_source_session_id
            .as_deref()
            .filter(|_| restart.is_none())
        {
            if source_id == session_id || expected.session_id.as_deref() != Some(source_id) {
                return Err(invalid("PM restore has a different original conversation"));
            }
            let source = gwt_agent::Session::load(&sessions.join(format!("{source_id}.toml")))?;
            pm_session_identity(&key, &source)?;
            if !prefs.registration.as_ref().is_some_and(|registration| {
                registration.session_id == source_id
                    && registration.agent_id == source.agent_id.command()
                    && normalized_pm_path(Path::new(&registration.worktree_path))
                        == normalized_pm_path(&source.worktree_path)
            }) || (SessionMemberSnapshot {
                registry: Some(registry.clone()),
            })
            .resolve_session(&source)?
            .as_deref()
                != Some(member_id)
                || expected.pm_profile_revision.as_deref()
                    != Some(pm_session_profile_revision(&source).as_str())
                || candidate.agent_id != source.agent_id
                || candidate.model != source.model
                || candidate.reasoning_level != source.reasoning_level
            {
                return Err(invalid(
                    "Registered PM conversation or recorded profile changed before restore bind",
                ));
            }
            let observation = crate::session_inventory::observe_session(&source, &sessions);
            if !observation.sessions.is_empty() || !observation.uncertainties.is_empty() {
                return Err(invalid(
                    "Original PM conversation retains live or unknown runtime evidence",
                ));
            }
        } else {
            if let Some((id, _)) = restart {
                if id == session_id || candidate.restore_source_session_id.as_deref() != Some(id) {
                    return Err(invalid("PM Restart has a different original conversation"));
                }
                let source = gwt_agent::Session::load(&sessions.join(format!("{id}.toml")))?;
                if source.id != id
                    || source.agent_id != candidate.agent_id
                    || source.exact_resume_session_id().is_none()
                    || source.exact_resume_session_id() != candidate.exact_resume_session_id()
                    || dedicated_pm::conversation_member(&registry, &key, &source)?.agent_member_id
                        != member_id
                {
                    return Err(invalid(
                        "The original PM conversation changed before Restart",
                    ));
                }
                let observation = crate::session_inventory::observe_session(&source, &sessions);
                if !observation.sessions.is_empty() || !observation.uncertainties.is_empty() {
                    return Err(invalid(
                        "Original PM conversation retains live or unknown runtime evidence",
                    ));
                }
            }
            let profile = launch_profile
                .expect("new PM profile")
                .for_project_manager(candidate.agent_id.command(), Some(&member.traits));
            if expected.session_id.is_some()
                || prefs.registration.is_some()
                || !member.pm_eligible
                || registry
                    .pm_projects
                    .get(key.as_str())
                    .and_then(|p| p.member_id.as_deref())
                    != Some(member_id)
                || revision != Some(crate::pm_registry::pm_profile_revision(prefs).as_str())
                || candidate.agent_id.command() != profile.agent_id
                || candidate.model != profile.model
                || candidate.reasoning_level != profile.reasoning
                || candidate.agent_name.as_deref() != Some(member.name.as_str())
            {
                return Err(invalid(
                    "PM selection or profile changed before bind; refresh Agents and retry NEW",
                ));
            }
        }
        registry
            .project_assignments
            .get_mut(key.as_str())
            .and_then(|assignments| assignments.get_mut(member_id))
            .expect("exact assignment")
            .session_id = Some(session_id.into());
        commit_pm_identity(&mut registry)
    })
}

pub(crate) fn reaped_pm_assignment(
    root: &Path,
    captured: &gwt_agent::Session,
    reservation: Option<&str>,
) -> io::Result<
    Option<(
        ProjectKey,
        String,
        crate::agent_names::AgentMemberAssignment,
    )>,
> {
    let Some(registry) = load()? else {
        return Ok(None);
    };
    if registry.phase != RegistryPhase::Active {
        return Err(invalid(
            "Agent registry is prepared; inspect agent.registry.status and reconcile",
        ));
    }
    let Some(_) = registry.roster.as_ref() else {
        return Ok(None);
    };
    let (key, id, expected_token) = if let Some(id) = captured.agent_member_id.as_ref() {
        let assignments = registry
            .project_assignments
            .values()
            .filter_map(|assignments| assignments.get(id))
            .filter(|assignment| assignment.session_id.as_deref() == Some(captured.id.as_str()))
            .collect::<Vec<_>>();
        if assignments.len() > 1 {
            return Err(invalid("PM Session has ambiguous project assignments"));
        }
        let Some(assignment) = assignments.first().copied() else {
            return Ok(None);
        };
        if assignment.role != AgentAssignmentRole::Pm {
            return Err(invalid("Canonical PM Session retains a non-PM assignment"));
        }
        let key = ProjectKey::parse(
            assignment
                .project_key
                .as_deref()
                .ok_or_else(|| invalid("PM assignment has no project"))?,
        )
        .map_err(|error| invalid(error.to_string()))?;
        (
            key,
            id.clone(),
            reservation
                .ok_or_else(|| invalid("Exact PM reservation token is unavailable"))?
                .to_string(),
        )
    } else {
        let mut proofs = Vec::new();
        for (key, project) in &registry.pm_projects {
            let Some(proof) = project.legacy_sessions.get(&captured.id) else {
                continue;
            };
            let key = ProjectKey::parse(key).map_err(|error| invalid(error.to_string()))?;
            if !matches_legacy_pm(&registry, &key, captured, proof)? {
                continue;
            }
            proofs.push((
                key.clone(),
                proof.member_id.clone(),
                legacy_pm_reservation(key.as_str(), &captured.id, &proof.session_identity_sha256),
            ));
        }
        if proofs.len() > 1 {
            return Err(invalid(
                "Legacy PM identity proof is ambiguous; retain its assignments",
            ));
        }
        let Some(proof) = proofs.pop() else {
            return Ok(None);
        };
        if reservation.is_some_and(|reservation| reservation != proof.2) {
            return Err(invalid(
                "Legacy PM reservation token changed; retain its assignment",
            ));
        }
        proof
    };
    pm_session_identity(&key, captured)?;
    if root.exists() && gwt_core::paths::project_scope_hash(root) != key {
        return Err(invalid("PM reservation belongs to another exact project"));
    }
    let Some(assignment) = project_assignment(&registry, key.as_str(), &id) else {
        return Ok(None);
    };
    if assignment.role != AgentAssignmentRole::Pm
        || assignment.project_key.as_deref() != Some(key.as_str())
        || assignment.reservation_id != expected_token
        || assignment.session_id.as_deref() != Some(captured.id.as_str())
        || !pm_host_matches(assignment)
    {
        return Err(invalid("PM reservation has a changed Session, token or reserving host; retain the current assignment"));
    }
    Ok(Some((key, id, assignment.clone())))
}

pub(crate) fn release_reaped_pm_assignment(
    key: &ProjectKey,
    member_id: &str,
    expected: &crate::agent_names::AgentMemberAssignment,
    captured: &gwt_agent::Session,
) -> io::Result<()> {
    let pm_path = record_path(key.as_str());
    crate::pm_registry::with_pm_prefs_snapshot(&pm_path, |_| {
        let _guard = lock()?;
        let mut registry = load()?.ok_or_else(|| invalid("PM registry is unavailable"))?;
        if registry.phase != RegistryPhase::Active {
            return Err(invalid(
                "Agent registry is prepared; inspect agent.registry.status and reconcile",
            ));
        }
        confirm_durable()?;
        let identity = pm_session_identity(key, captured)?;
        if captured.agent_member_id.is_none()
            && !registry
                .pm_projects
                .get(key.as_str())
                .and_then(|project| project.legacy_sessions.get(&captured.id))
                .is_some_and(|proof| {
                    proof.member_id == member_id
                        && proof.session_identity_sha256 == identity
                        && expected.reservation_id
                            == legacy_pm_reservation(key.as_str(), &captured.id, &identity)
                })
        {
            return Err(invalid(
                "Legacy PM proof changed before exact owner reap; retain its assignment",
            ));
        }
        let Some(assignment) = project_assignment(&registry, key.as_str(), member_id) else {
            return Ok(());
        };
        if assignment != expected
            || expected.role != AgentAssignmentRole::Pm
            || expected.project_key.as_deref() != Some(key.as_str())
            || !pm_host_matches(expected)
        {
            return Err(invalid(
                "PM reservation changed during exact owner reap; retain the current assignment",
            ));
        }
        set_project_assignment(&mut registry, key.as_str(), member_id, None);
        commit_pm_identity(&mut registry)
    })
}

/// Import only the current, registered PM under Session -> PM prefs -> registry.
/// This path never enrolls a nonexistent Monitor source or edits Session bytes.
pub(crate) fn ensure_current_pm_identity(root: &Path, sessions: &Path) -> io::Result<bool> {
    let key = gwt_core::paths::project_scope_hash(root);
    let pm_path = crate::pm_registry::pm_prefs_path_for_repo_path(root);
    let observed = crate::pm_registry::load_pm_prefs(&pm_path)?;
    let Some(registration) = observed.registration else {
        return Ok(load()?.is_some_and(|registry| {
            registry.phase == RegistryPhase::Active
                && registry
                    .pm_projects
                    .get(key.as_str())
                    .is_some_and(|project| {
                        project.member_id.is_some() || !project.legacy_sessions.is_empty()
                    })
        }));
    };
    ensure_active_for_owner(root)?;
    gwt_agent::with_session_path_lease(sessions, &registration.session_id, |state| {
        let session = match state {
            gwt_agent::SessionPathState::Present(session) => session,
            gwt_agent::SessionPathState::Error(error) => return Err(error),
            gwt_agent::SessionPathState::Missing => return Err(invalid(
                "Registered PM Session is unavailable; open or resume the PM, then refresh Agents",
            )),
        };
        crate::pm_registry::with_pm_prefs_snapshot(&pm_path, |prefs| {
            if prefs.registration.as_ref() != Some(&registration) {
                return Err(invalid(
                    "PM registration changed; refresh Agents before retrying",
                ));
            }
            let identity = pm_session_identity(&key, &session)?;
            if session.id != registration.session_id
                || session.agent_id.command() != registration.agent_id
                || normalized_pm_path(Path::new(&registration.worktree_path))
                    != normalized_pm_path(&session.worktree_path)
            {
                return Err(invalid("Registered PM identity is conflicting; open its exact project and refresh Agents"));
            }
            let _guard = lock()?;
            let mut registry =
                load()?.ok_or_else(|| invalid("PM registry activation is unavailable"))?;
            if registry.phase != RegistryPhase::Active {
                return Err(invalid(
                    "Agent registry is prepared; inspect agent.registry.status and reconcile",
                ));
            }
            confirm_durable()?;
            let before_roster = registry.roster.clone();
            let before_projects = registry.pm_projects.clone();
            let before_assignments = registry.project_assignments.clone();
            if let Some(proof) = registry
                .pm_projects
                .get(key.as_str())
                .and_then(|project| project.legacy_sessions.get(&session.id))
            {
                if proof.session_identity_sha256 != identity {
                    return Err(invalid("Registered legacy PM proof changed; retain its assignment and refresh Agents"));
                }
                return Ok(true);
            }
            let observation = crate::session_inventory::observe_session(&session, sessions);
            let hosts: BTreeSet<_> = observation
                .sessions
                .iter()
                .map(|entry| entry.host_pid)
                .collect();
            if hosts.len() > 1 || !observation.uncertainties.is_empty() {
                return Err(invalid("Registered PM runtime is unknown or ambiguous; open its exact PM conversation and refresh Agents"));
            }
            let host_pid = hosts.into_iter().next().unwrap_or(0);
            let configured = selected_pm_member(&registry, key.as_str()).is_some();
            let member_id = if let Some(id) = session.agent_member_id.as_ref() {
                let member = project_member(&registry, key.as_str(), id).ok_or_else(|| {
                    invalid("Registered PM member is unavailable; refresh Agents")
                })?;
                if member
                    .pm_project_key
                    .as_deref()
                    .is_some_and(|project| project != key.as_str())
                    || member.assignment.as_ref().is_some_and(|assignment| {
                        assignment.role != AgentAssignmentRole::Pm
                            || assignment.session_id.as_deref() != Some(&session.id)
                            || assignment.project_key.as_deref() != Some(key.as_str())
                    })
                {
                    return Err(invalid(
                        "Registered PM member retains a conflicting project assignment",
                    ));
                }
                registry
                    .roster
                    .as_mut()
                    .expect("registered roster")
                    .members
                    .iter_mut()
                    .find(|member| &member.agent_member_id == id)
                    .expect("registered member")
                    .pm_eligible = true;
                if !configured {
                    registry
                        .pm_projects
                        .entry(key.to_string())
                        .or_default()
                        .member_id = Some(id.clone());
                }
                id.clone()
            } else {
                let name = session
                    .agent_name
                    .as_ref()
                    .filter(|name| !name.trim().is_empty())
                    .ok_or_else(|| {
                        invalid("Registered PM name is unknown; open the PM and refresh Agents")
                    })?
                    .clone();
                crate::agent_names::remember(
                    &history_path(),
                    &std::collections::HashSet::from([name.clone()]),
                )
                .map_err(io::Error::other)?;
                let id = uuid::Uuid::new_v4().to_string();
                registry
                    .roster
                    .get_or_insert_with(|| AgentRoster {
                        schema_version: 3,
                        revision: 0,
                        members: Vec::new(),
                    })
                    .members
                    .push(AgentMember {
                        agent_member_id: id.clone(),
                        agent_id: Some(session.agent_id.command().into()),
                        name,
                        pm_eligible: true,
                        pm_project_key: None,
                        created_at: session.created_at.to_rfc3339(),
                        origin_session_id: Some(session.id.clone()),
                        last_issue_number: None,
                        last_spec_number: None,
                        last_owner_project_key: None,
                        assignment: None,
                        traits: Default::default(),
                        avatar: Default::default(),
                        only_projects: Default::default(),
                        left_out: false,
                        place: false,
                    });
                if !configured {
                    registry
                        .pm_projects
                        .entry(key.to_string())
                        .or_default()
                        .member_id = Some(id.clone());
                }
                let registration_identity = fingerprint(
                    &serde_json::to_string(&(
                        &registration.session_id,
                        normalized_pm_path(Path::new(&registration.worktree_path)),
                        &registration.agent_id,
                        &registration.created_at,
                    ))
                    .map_err(io::Error::other)?,
                );
                registry
                    .pm_projects
                    .entry(key.to_string())
                    .or_default()
                    .legacy_sessions
                    .insert(
                        session.id.clone(),
                        PmLegacyMemberProof {
                            member_id: id.clone(),
                            session_identity_sha256: identity.clone(),
                            registration_identity_sha256: registration_identity,
                            imported_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
                        },
                    );
                id
            };
            registry.pm_projects.entry(key.to_string()).or_default();
            if project_assignment(&registry, key.as_str(), &member_id).is_none() {
                set_project_assignment(
                    &mut registry,
                    key.as_str(),
                    &member_id,
                    Some(crate::agent_names::AgentMemberAssignment {
                        role: AgentAssignmentRole::Pm,
                        pm_profile_revision: None,
                        project_key: Some(key.to_string()),
                        reservation_id: legacy_pm_reservation(key.as_str(), &session.id, &identity),
                        session_id: Some(session.id.clone()),
                        issue_number: None,
                        spec_number: None,
                        delivery_id: None,
                        host_id: if host_pid == 0 {
                            String::new()
                        } else {
                            crate::process::current_hostname()
                        },
                        host_pid,
                        host_started_at: (host_pid > 0)
                            .then(|| crate::process::host_process_start_time(host_pid))
                            .flatten(),
                        scope: None,
                        restore: None,
                        succeeded_sessions: Vec::new(),
                    }),
                );
            }
            if registry.roster == before_roster
                && registry.pm_projects == before_projects
                && registry.project_assignments == before_assignments
            {
                return Ok(true);
            }
            let roster = registry.roster.as_mut().expect("imported roster");
            roster.schema_version = 3;
            roster.revision = roster
                .revision
                .checked_add(1)
                .ok_or_else(|| invalid("Agent roster revision exhausted"))?;
            registry.schema_version = 3;
            registry.revision = registry
                .revision
                .checked_add(1)
                .ok_or_else(|| invalid("Agent registry revision exhausted"))?;
            ensure_cores(&mut registry);
            save(&registry)?;
            Ok(true)
        })
    })
}

/// The existing shared configuration revision, without acquiring writer locks.
/// Project runtime commits advance the durable generation independently.
pub(crate) fn active_settings_revision(prefs_path: &Path) -> io::Result<Option<u64>> {
    let Some(key) = source_key(prefs_path) else {
        return Ok(None);
    };
    let Some(registry) = load_proving(Mirrors::Agents(Some(&key)))? else {
        return Ok(None);
    };
    if registry.phase != RegistryPhase::Active {
        return Err(invalid(
            "Agent registry is prepared; inspect agent.registry.status and reconcile",
        ));
    }
    Ok(Some(project_settings_revision(&registry, &key)))
}

pub fn resolve_member_id_in_source(source: &ProjectKey, observed_id: &str) -> io::Result<String> {
    SessionMemberSnapshot::load()?.resolve_member_id(source, observed_id)
}

/// Exact core observation; names, pool routing and unrelated members are excluded.
pub fn implementation_core_revision(member_id: &str, core: &AgentProfileCore) -> String {
    let bytes = serde_json::to_vec(&(member_id, core)).expect("serializable implementation core");
    format!(
        "implementation-core-v1:{}",
        hex::encode(Sha256::digest(bytes))
    )
}

pub struct MemberTuningOutcome {
    pub snapshot: Option<SessionMemberSnapshot>,
    pub error: Option<String>,
}

/// A target-only transaction. Activation, replay and Session cleanup are separate operations.
pub fn set_member_tuning(request: &crate::agent_names::MemberTuning) -> MemberTuningOutcome {
    let mut snapshot = None;
    let result = (|| -> io::Result<()> {
        loop {
            let observed =
                load()?.ok_or_else(|| invalid("Load the Agent roster before editing tuning"))?;
            let mut keys = source_keys()?;
            keys.extend(observed.sources.keys().cloned());
            let _sources = source_locks(&keys)?;
            let _registry = lock()?;
            let mut current =
                load()?.ok_or_else(|| invalid("Agent registry is unavailable; reload"))?;
            let mut fresh_keys = source_keys()?;
            fresh_keys.extend(current.sources.keys().cloned());
            if fresh_keys != keys {
                continue;
            }
            if keys.iter().any(|key| !current.sources.contains_key(key)) {
                return Err(invalid("Agent source enrollment is required. Refresh the Agent roster before editing tuning."));
            }
            if current.phase != RegistryPhase::Active {
                return Err(invalid(
                    "Agent registry needs recovery; inspect agent.registry.status and reconcile",
                ));
            }
            confirm_durable()?;
            for (key, source) in &current.sources {
                let path = prefs_path(key)?;
                let observed = raw(&path)?;
                assert_known(&current, key, observed.as_deref())?;
                assert_known_floor(source, &path)?;
                if raw_hash(observed.as_deref()) != source.after_sha256
                    || raw_hash(raw(&path.with_extension("committed.json"))?.as_deref())
                        != source.after_sha256
                {
                    return Err(invalid("Agent mirrors need confirmation. Refresh the Agent roster or inspect agent.registry.status and reconcile before editing tuning."));
                }
            }
            snapshot = Some(SessionMemberSnapshot {
                registry: Some(current.clone()),
            });
            let member = current
                .roster
                .as_ref()
                .and_then(|roster| {
                    roster
                        .members
                        .iter()
                        .find(|member| member.agent_member_id == request.member_id)
                })
                .ok_or_else(|| {
                    invalid("Agent member no longer exists; reload registered members")
                })?;
            let core = current
                .profiles
                .get(&request.member_id)
                .ok_or_else(|| invalid("Saved implementation core is unavailable; reload"))?;
            if member.agent_id.as_deref() != Some(core.agent_id.as_str()) {
                return Err(invalid("The member's saved implementation tool is inconsistent; inspect agent.registry.status"));
            }
            if implementation_core_revision(&request.member_id, core)
                != request.expected_core_revision
            {
                return Err(invalid("This implementation profile changed elsewhere. Reload, review your draft and retry."));
            }
            let normalize = |value: &Option<String>| {
                value
                    .as_ref()
                    .map(|text| text.trim().to_string())
                    .filter(|text| !text.is_empty())
            };
            let mut next = core.clone();
            let agent =
                gwt_agent::resolve_agent_id(request.agent_id.as_deref().unwrap_or(&core.agent_id))
                    .ok_or_else(|| invalid("Unknown Agent tool"))?;
            if let gwt_agent::AgentId::Custom(id) = &agent {
                crate::scheduler::custom_coding_agent_definition(id)
                    .ok_or_else(|| invalid("Choose a known coding tool when editing an Agent"))?;
            }
            let model = normalize(&request.model);
            let reasoning = normalize(&request.reasoning);
            gwt_agent::validate_native_tuning(
                agent.command(),
                model.as_deref(),
                reasoning.as_deref(),
            )
            .map_err(invalid)?;
            if next.agent_id != agent.command() {
                next.agent_id = agent.command().into();
                next.model = None;
                next.reasoning = None;
                next.version = None;
                next.fast_mode = false;
                next.codex_speed = gwt_agent::CodexSpeed::Off;
            } else {
                next.model = model;
                next.reasoning = reasoning;
            }
            if let Some(runtime) = request.runtime_target {
                next.runtime_target = runtime;
            }
            if *core == next {
                return Ok(());
            }
            current
                .profiles
                .insert(request.member_id.clone(), next.clone());
            current
                .roster
                .as_mut()
                .expect("checked roster")
                .members
                .iter_mut()
                .find(|member| member.agent_member_id == request.member_id)
                .expect("checked member")
                .agent_id = Some(next.agent_id);
            current.revision = current
                .revision
                .checked_add(1)
                .ok_or_else(|| invalid("Agent registry revision exhausted"))?;
            let roster = current.roster.as_mut().expect("checked member roster");
            roster.revision = roster
                .revision
                .checked_add(1)
                .ok_or_else(|| invalid("Agent roster revision exhausted"))?;
            if let Err(error) = save(&current) {
                // Rename may have committed. Never replay or ACK an uncertain write.
                snapshot = None;
                if confirm_durable().is_ok() {
                    if let Ok(Some(readback)) = load() {
                        snapshot = Some(SessionMemberSnapshot {
                            registry: Some(readback),
                        });
                    }
                }
                return Err(io::Error::other(format!(
                    "Profile write outcome is unknown; reload before retrying: {error}"
                )));
            }
            snapshot = Some(SessionMemberSnapshot {
                registry: Some(current),
            });
            return Ok(());
        }
    })();
    MemberTuningOutcome {
        snapshot,
        error: result.err().map(|error| error.to_string()),
    }
}

/// Keep the selected-member proof locked through the caller's PM durable save.
pub(crate) fn with_configured_pm_guard<T>(
    key: &ProjectKey,
    member_id: &str,
    operation: impl FnOnce(&AgentMember) -> io::Result<T>,
) -> io::Result<T> {
    let _guard = lock()?;
    let registry =
        load()?.ok_or_else(|| invalid("Load registered members before editing the PM profile"))?;
    if registry.phase != RegistryPhase::Active {
        return Err(invalid(
            "Agent registry needs recovery; inspect agent.registry.status and reconcile",
        ));
    }
    confirm_durable()?;
    let Some(member) =
        selected_pm_member(&registry, key.as_str()).filter(|m| m.agent_member_id == member_id)
    else {
        return Err(invalid(
            "The configured Project Manager changed. Reload and review this draft.",
        ));
    };
    operation(&member)
}

/// Read-only PM settings and member identity, each from one committed generation.
///
/// Issue #8551 AC-2: lock-free and without fsync. `pm.json` and the shared
/// core are each replaced by an atomic rename, and the PM status needs only
/// the core (roster, selection and assignments), so each read sees one whole
/// committed generation. A status shown before a writer confirmed its
/// durability is only a display; every mutation still confirms it.
pub fn pm_profile_status_snapshot(
    root: &Path,
) -> io::Result<(crate::pm_registry::PmPrefs, SessionMemberSnapshot)> {
    let prefs =
        crate::pm_registry::load_pm_prefs(&crate::pm_registry::pm_prefs_path_for_repo_path(root))?;
    let key = gwt_core::paths::project_scope_hash(root);
    let registry = load_proving(Mirrors::Agents(Some(key.as_str())))?;
    if registry
        .as_ref()
        .is_some_and(|registry| registry.phase != RegistryPhase::Active)
    {
        return Err(invalid(
            "Agent registry needs recovery; inspect agent.registry.status and reconcile",
        ));
    }
    Ok((prefs, SessionMemberSnapshot { registry }))
}

/// One immutable, validated registry read for a batch of retained Sessions.
/// It carries no write authority and never refreshes itself during a view.
pub struct SessionMemberSnapshot {
    registry: Option<Registry>,
}

impl SessionMemberSnapshot {
    pub fn load() -> io::Result<Self> {
        Ok(Self { registry: load()? })
    }

    /// Issue #7731: `(member id, name)` of every registered member on this
    /// machine, in ledger order. Empty while the registry is not active.
    pub fn registered_members(&self) -> Vec<(String, String)> {
        self.members()
            .iter()
            .map(|member| (member.agent_member_id.clone(), member.name.clone()))
            .collect()
    }

    /// Every registered member on this machine, in ledger order. Empty while
    /// the registry is not active.
    pub fn members(&self) -> &[AgentMember] {
        self.registry
            .as_ref()
            .filter(|registry| registry.phase == RegistryPhase::Active)
            .and_then(|registry| registry.roster.as_ref())
            .map(|roster| roster.members.as_slice())
            .unwrap_or_default()
    }

    /// The most conversations that wait to be restored in one project.
    pub(crate) fn most_waiting_seats(&self) -> usize {
        let registry = self
            .registry
            .as_ref()
            .filter(|registry| registry.phase == RegistryPhase::Active);
        registry
            .into_iter()
            .flat_map(|registry| registry.project_assignments.values())
            .map(|assignments| {
                assignments
                    .values()
                    .filter(|assignment| {
                        assignment.role == crate::agent_names::AgentAssignmentRole::Implementation
                            && assignment.is_waiting_seat()
                    })
                    .count()
            })
            .max()
            .unwrap_or_default()
    }

    /// The icon of the member with this name, or the default one.
    pub fn avatar_of(&self, name: &str) -> crate::agent_names::AgentAvatar {
        self.registry
            .as_ref()
            .and_then(|registry| registry.roster.as_ref())
            .and_then(|roster| roster.members.iter().find(|member| member.name == name))
            .map(|member| member.avatar.clone())
            .unwrap_or_default()
    }

    pub fn designated_pm(
        &self,
        designation: &crate::first_run_setup::PmDesignation,
    ) -> Option<&AgentMember> {
        let registry = self.registry.as_ref()?;
        if registry.phase != RegistryPhase::Active {
            return None;
        }
        registry
            .roster
            .as_ref()?
            .members
            .iter()
            .find(|member| designation.names(&member.agent_member_id, &member.name))
    }

    /// Issue #8086: the `(name, avatar)` of the PM Home and the Projects list
    /// name. The device's first-run designation decides it; a machine without
    /// one (set up before the designation existed) names the ledger PM of the
    /// first open project that has one, as that project's own page does.
    pub fn home_pm(
        &self,
        designation: Option<crate::first_run_setup::PmDesignation>,
        open_projects: &[ProjectKey],
    ) -> Option<(String, crate::agent_names::AgentAvatar)> {
        if let Some(member) = self.dedicated_pm() {
            return Some((member.name.clone(), member.avatar.clone()));
        }
        if let Some(designation) = designation {
            return Some(match self.designated_pm(&designation) {
                Some(member) => (member.name.clone(), member.avatar.clone()),
                None => (designation.name, Default::default()),
            });
        }
        open_projects.iter().find_map(|key| {
            let member = self.configured_pm_member(key).ok()??;
            Some((member.name, member.avatar))
        })
    }

    pub fn project_snapshot(&self, key: &ProjectKey) -> io::Result<SchedulerPrefs> {
        let registry = self
            .registry
            .as_ref()
            .filter(|registry| registry.phase == RegistryPhase::Active)
            .ok_or_else(|| invalid("Agent registry snapshot is unavailable; reload"))?;
        project(
            registry,
            key.as_str(),
            registry
                .sources
                .get(key.as_str())
                .map(|source| source.after_json.as_str()),
        )
    }

    pub fn implementation_core(&self, member_id: &str) -> Option<(AgentProfileCore, String)> {
        let registry = self
            .registry
            .as_ref()
            .filter(|registry| registry.phase == RegistryPhase::Active)?;
        let core = registry.profiles.get(member_id)?;
        Some((core.clone(), implementation_core_revision(member_id, core)))
    }

    pub fn configured_pm_member(&self, source: &ProjectKey) -> io::Result<Option<AgentMember>> {
        let Some(registry) = &self.registry else {
            return Ok(None);
        };
        if registry.phase != RegistryPhase::Active {
            return Err(invalid(
                "Agent registry is prepared; inspect agent.registry.status and reconcile",
            ));
        }
        Ok(selected_pm_member(registry, source.as_str()))
    }

    pub fn assignments_for_member(
        &self,
        member_id: &str,
    ) -> io::Result<Vec<crate::agent_names::AgentMemberAssignment>> {
        let Some(registry) = &self.registry else {
            return Ok(Vec::new());
        };
        if registry.phase != RegistryPhase::Active {
            return Err(invalid(
                "Agent registry is prepared; inspect agent.registry.status and reconcile",
            ));
        }
        Ok(registry
            .project_assignments
            .values()
            .filter_map(|assignments| assignments.get(member_id).cloned())
            .collect())
    }

    pub(crate) fn member_in_project(
        &self,
        source: &ProjectKey,
        member_id: &str,
    ) -> io::Result<Option<AgentMember>> {
        let Some(registry) = &self.registry else {
            return Ok(None);
        };
        if registry.phase != RegistryPhase::Active {
            return Err(invalid(
                "Agent registry is prepared; inspect agent.registry.status and reconcile",
            ));
        }
        Ok(project_member(registry, source.as_str(), member_id))
    }

    fn resolve_member_id(&self, source: &ProjectKey, observed_id: &str) -> io::Result<String> {
        let Some(registry) = &self.registry else {
            return Ok(observed_id.into());
        };
        if registry.phase != RegistryPhase::Active {
            return Err(invalid(
                "Agent registry is prepared; inspect agent.registry.status and reconcile",
            ));
        }
        resolve(registry, source.as_str(), observed_id)
    }

    fn legacy_session_member_id(
        &self,
        source: &ProjectKey,
        session_id: &str,
    ) -> io::Result<Option<String>> {
        let Some(registry) = self
            .registry
            .as_ref()
            .filter(|registry| registry.phase == RegistryPhase::Active)
        else {
            return Ok(None);
        };
        let Some(source) = registry.sources.get(source.as_str()) else {
            return Ok(None);
        };
        let mut matches = BTreeSet::new();
        for id in [
            source.session_aliases.get(session_id),
            source.aliases.get(session_id),
        ]
        .into_iter()
        .flatten()
        {
            if registry.roster.as_ref().is_some_and(|roster| {
                roster.members.iter().any(|member| {
                    &member.agent_member_id == id
                        && member.origin_session_id.as_deref() == Some(session_id)
                })
            }) {
                matches.insert(id.clone());
            }
        }
        if matches.len() > 1 {
            return Err(invalid(
                "Legacy Session has ambiguous source-qualified Agent proofs",
            ));
        }
        Ok(matches.into_iter().next())
    }

    /// Whose session this is, for readers that go on without a registration
    /// (work-slots FR-020 and FR-021). A record that cannot be read, or that
    /// names two members at once, stays a failure.
    pub fn session_member(&self, session: &gwt_agent::Session) -> io::Result<SessionMember> {
        if self.is_unregistered(session)? {
            return Ok(SessionMember::Unregistered);
        }
        Ok(match self.resolve_session(session)? {
            Some(id) => SessionMember::Registered(id),
            None => SessionMember::Unrecorded,
        })
    }

    fn is_unregistered(&self, session: &gwt_agent::Session) -> io::Result<bool> {
        let (Some(id), Some(registry)) = (session.agent_member_id.as_deref(), &self.registry)
        else {
            return Ok(false);
        };
        if registry.phase != RegistryPhase::Active {
            return Ok(false);
        }
        let source = session_source(session)?;
        let known = |source: &Source| source.aliases.contains_key(id);
        Ok(!registry.sources.get(source.as_str()).is_some_and(known)
            && !registry.roster.as_ref().is_some_and(|roster| {
                roster
                    .members
                    .iter()
                    .any(|member| member.agent_member_id == id)
            }))
    }

    pub fn resolve_session(&self, session: &gwt_agent::Session) -> io::Result<Option<String>> {
        if session.agent_member_id.is_none() {
            if let Some(registry) = self
                .registry
                .as_ref()
                .filter(|registry| registry.phase == RegistryPhase::Active)
            {
                let mut matches = BTreeSet::new();
                for (key, project) in &registry.pm_projects {
                    let Some(proof) = project.legacy_sessions.get(&session.id) else {
                        continue;
                    };
                    let key = ProjectKey::parse(key).map_err(|error| invalid(error.to_string()))?;
                    if !matches_legacy_pm(registry, &key, session, proof)? {
                        continue;
                    }
                    matches.insert(proof.member_id.clone());
                }
                if matches.len() > 1 {
                    return Err(invalid(
                        "Legacy PM Session has ambiguous project-qualified identity proofs",
                    ));
                }
                if let Some(id) = matches.into_iter().next() {
                    return Ok(Some(id));
                }
            }
        }
        let source = session_source(session)?;
        match session.agent_member_id.as_deref() {
            Some(id) => self.resolve_member_id(&source, id).map(Some),
            None => self.legacy_session_member_id(&source, &session.id),
        }
    }
}

/// The project a session was recorded in.
fn session_source(session: &gwt_agent::Session) -> io::Result<ProjectKey> {
    match session.repo_hash.as_deref() {
        Some(key) => ProjectKey::parse(key).map_err(|error| invalid(error.to_string())),
        None => Ok(gwt_core::paths::project_scope_hash(
            session
                .project_state_root
                .as_deref()
                .unwrap_or(&session.worktree_path),
        )),
    }
}

/// Whose session a record is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionMember {
    Registered(String),
    /// The recorded id is not registered here any more.
    Unregistered,
    /// The session predates member ids.
    Unrecorded,
}

fn bind_project_profiles(registry: &Registry, key: &str, prefs: &mut SchedulerPrefs) {
    let local_roster = project_roster(registry, key);
    let mut profiles = prefs.launch_profile_pool();
    for profile in &mut profiles {
        if let Some(id) = profile.agent_member_id.as_deref() {
            if let Ok(global) = resolve(registry, key, id) {
                profile.agent_member_id = Some(global);
            }
        } else if let Some(roster) = &local_roster {
            let source = registry.sources.get(key);
            let matching = |member: &&AgentMember| {
                member.implementation_eligible()
                    && member.agent_id.as_ref() == Some(&profile.agent_id)
            };
            let local = roster.members.iter().filter(matching).find(|member| {
                source.is_some_and(|source| {
                    source
                        .aliases
                        .values()
                        .any(|id| id == &member.agent_member_id)
                })
            });
            if let Some(member) = local.or_else(|| roster.members.iter().find(matching)) {
                profile.agent_member_id = Some(member.agent_member_id.clone());
            }
        }
    }
    prefs.set_launch_profile_pool(profiles);
}

fn project_profiles(registry: &Registry, key: &str, prefs: &mut SchedulerPrefs) {
    bind_project_profiles(registry, key, prefs);
    let mut profiles = prefs.launch_profile_pool();
    for profile in &mut profiles {
        if let Some(core) = profile
            .agent_member_id
            .as_ref()
            .and_then(|id| registry.profiles.get(id))
        {
            core.apply(profile);
        }
    }
    prefs.set_launch_profile_pool(profiles);
}

fn project_identity(registry: &Registry, key: &str, prefs: &mut SchedulerPrefs) -> io::Result<()> {
    // Every persisted project pin is qualified by this exact source store.
    for entry in &mut prefs.agent_issue_schedule.reservations {
        entry.agent_member_id = resolve(registry, key, &entry.agent_member_id)?;
    }
    // A decision is history as well as a plan: it may name a member that has
    // been removed since, which the schedule reports as a new assignment wait.
    for entry in &mut prefs.agent_issue_schedule.decisions {
        if let Ok(id) = resolve(registry, key, &entry.agent_member_id) {
            entry.agent_member_id = id;
        }
    }
    for delivery in &mut prefs.pending_launch_deliveries {
        if let Some(id) = &mut delivery.agent_member_id {
            *id = resolve(registry, key, id)?;
        }
    }
    for intent in prefs.agent_switch_intents.values_mut() {
        intent.request.member_id = resolve(registry, key, &intent.request.member_id)?;
        intent.source.assignment.project_key = Some(key.into());
    }
    project_profiles(registry, key, prefs);
    Ok(())
}

fn project(registry: &Registry, key: &str, raw: Option<&str>) -> io::Result<SchedulerPrefs> {
    project_decoded(registry, key, decode(raw)?)
}

/// Project a mirror that was already decoded from its committed bytes.
fn project_decoded(
    registry: &Registry,
    key: &str,
    mut prefs: SchedulerPrefs,
) -> io::Result<SchedulerPrefs> {
    project_identity(registry, key, &mut prefs)?;
    prefs.agent_roster = project_roster(registry, key);
    if let Some(roster) = &mut prefs.agent_roster {
        crate::scheduler::ProjectCrew::mark(roster, key);
        prefs.max_active_agents = roster.enabled_count();
    }
    prefs.schema_version = 2;
    prefs.agent_registry_revision = Some(project_settings_revision(registry, key));
    prefs.agent_registry_project_key = Some(key.into());
    prefs.agent_registry_profiles = registry.profiles.clone();
    Ok(prefs)
}

/// Encode the mirror a project commits, keeping what this version cannot read.
///
/// `decoded` is `original` as [`decode`] reads it. A caller that already holds
/// that decode passes it, so the committed bytes are not parsed a second time.
///
/// `history` says where the closed Issue history goes (Issue #7575).
fn mirror_json(
    prefs: &SchedulerPrefs,
    original: Option<&str>,
    decoded: Option<&SchedulerPrefs>,
    history: ClosedHistoryPlace<'_>,
) -> io::Result<String> {
    let mut mirror = prefs.clone();
    let named_history = match history {
        ClosedHistoryPlace::InRecord => None,
        ClosedHistoryPlace::BesideRecord(key) => Some(mirror.take_closed_history().store(key)?),
    };
    mirror.schema_version = 2;
    mirror.agent_roster = None;
    let mut profiles = mirror.launch_profile_pool();
    for profile in &mut profiles {
        if profile.agent_member_id.is_none() {
            continue;
        }
        profile.model = None;
        profile.reasoning = None;
        profile.version = None;
        profile.fast_mode = false;
        profile.codex_speed = gwt_agent::CodexSpeed::Off;
    }
    mirror.set_launch_profile_pool(profiles);
    let fields_of =
        |prefs: &SchedulerPrefs| -> io::Result<serde_json::Map<String, serde_json::Value>> {
            match serde_json::to_value(prefs).map_err(io::Error::other)? {
                serde_json::Value::Object(object) => Ok(object),
                _ => Err(invalid("Project preferences must be an object")),
            }
        };
    let mut object = serde_json::Map::new();
    if let Some(original) = original {
        // Only the top level is read: a field this version knows is replaced
        // whole below, and one it does not know is carried as it was written.
        let fields: BTreeMap<String, &serde_json::value::RawValue> = serde_json::from_str(original)
            .map_err(|error| {
                if error.is_data() {
                    invalid("Project preferences must be an object")
                } else {
                    io::Error::other(error)
                }
            })?;
        let mut known = fields_of(&SchedulerPrefs::default())?;
        let mut decoded = match decoded {
            Some(decoded) => decoded.clone(),
            None => decode(Some(original))?,
        };
        // Only the names are wanted; these four are known by name.
        drop(decoded.take_closed_history());
        known.extend(fields_of(&decoded)?);
        for field in closed_history::FIELDS
            .into_iter()
            .chain([closed_history::HISTORY_FIELD])
        {
            known.insert(field.into(), serde_json::Value::Null);
        }
        for (field, value) in fields {
            if field != "agent_roster" && !known.contains_key(&field) {
                object.insert(
                    field,
                    serde_json::from_str(value.get()).map_err(io::Error::other)?,
                );
            }
        }
    }
    object.extend(fields_of(&mirror)?);
    if let Some(named) = named_history {
        object.insert(closed_history::HISTORY_FIELD.into(), named);
        object.insert(
            "schema_version".into(),
            closed_history::SPLIT_HISTORY_SCHEMA_VERSION.into(),
        );
    }
    serde_json::to_string_pretty(&serde_json::Value::Object(object)).map_err(io::Error::other)
}

/// A record as one file that needs no other, for a copy that is kept.
fn whole_record(record: &str) -> io::Result<std::borrow::Cow<'_, str>> {
    if !closed_history::is_split(record)? {
        return Ok(record.into());
    }
    let prefs = decode(Some(record))?;
    let place = ClosedHistoryPlace::InRecord;
    mirror_json(&prefs, Some(record), Some(&prefs), place).map(Into::into)
}

/// Where a project's record keeps the history of its closed Issues.
#[derive(Clone, Copy)]
enum ClosedHistoryPlace<'a> {
    InRecord,
    /// In a file of this project, which the record names.
    BesideRecord(&'a str),
}

impl<'a> ClosedHistoryPlace<'a> {
    fn of(key: &'a str, record: Option<&str>) -> io::Result<Self> {
        Ok(match record {
            Some(record) if closed_history::is_split(record)? => Self::BesideRecord(key),
            _ => Self::InRecord,
        })
    }
}

/// Move the closed history of every enrolled project out of its record
/// (Issue #7575). Only the app and the daemon call this, once at startup: a
/// gwt older than this refuses such a record instead of reading an empty
/// history, so helper CLIs keep whichever form they find.
///
/// Each project is its own transaction. One that cannot be moved now keeps
/// its record as it is and is tried again at the next start.
pub fn move_closed_histories_out() -> io::Result<usize> {
    let mut moved = 0;
    for key in enrolled_projects()? {
        match rewrite_closed_history(&key, true) {
            Ok(true) => moved += 1,
            Ok(false) => {}
            Err(error) => tracing::warn!(
                target: "gwt::storage",
                project = key,
                %error,
                "the closed Issue history stays in the record until the next start"
            ),
        }
    }
    Ok(moved)
}

/// Put every closed history back in its record, for a gwt older than
/// Issue #7575. Stop the app and the daemon first: their next start moves the
/// histories out again.
///
/// A registry whose activation was interrupted is refused: it can hold moved
/// histories that nothing here may rewrite, and the older gwt would still
/// refuse them.
pub fn restore_closed_histories() -> io::Result<RegistryStatus> {
    if load_proving(Mirrors::None)?.is_some_and(|registry| registry.phase != RegistryPhase::Active)
    {
        return Err(invalid(
            "Agent registry is prepared, so no closed Issue history was restored. Start this gwt once so that it completes the activation, stop it, then repeat. If agent.registry.status still reports prepared, reconcile the sources it names first",
        ));
    }
    for key in enrolled_projects()? {
        rewrite_closed_history(&key, false)?;
    }
    status(None)
}

fn enrolled_projects() -> io::Result<Vec<String>> {
    Ok(load_proving(Mirrors::None)?
        .filter(|registry| registry.phase == RegistryPhase::Active)
        .map(|registry| {
            registry
                .sources
                .into_keys()
                .chain(registry.store.unloaded.into_keys())
                .collect()
        })
        .unwrap_or_default())
}

fn rewrite_closed_history(key: &str, beside_record: bool) -> io::Result<bool> {
    let path = prefs_path(key)?;
    crate::scheduler::with_scheduler_prefs_lock(&path, |registry| {
        registry.rewrite_closed_history(&path, beside_record)
    })
}

fn source_from(
    registry: &Registry,
    key: &str,
    prefs: &SchedulerPrefs,
    original: Option<&str>,
    aliases: BTreeMap<String, String>,
) -> io::Result<Source> {
    let place = ClosedHistoryPlace::of(key, original)?;
    let after = mirror_json(prefs, original, None, place)?;
    let floor = raw(&prefs_path(key)?.with_extension("committed.json"))?;
    Ok(Source {
        was_active: registry
            .sources
            .get(key)
            .is_some_and(|source| source.was_active),
        aliases,
        session_aliases: registry
            .sources
            .get(key)
            .map(|source| source.session_aliases.clone())
            .unwrap_or_default(),
        transaction_id: uuid::Uuid::new_v4().to_string(),
        before_sha256: raw_hash(original),
        before_json: original.map(str::to_string),
        floor_before_sha256: raw_hash(floor.as_deref()),
        floor_before_json: floor,
        after_sha256: fingerprint(&after),
        after_json: after,
        rosterless_snapshots: registry
            .sources
            .get(key)
            .map(|source| source.rosterless_snapshots.clone())
            .unwrap_or_default(),
    })
}

fn assert_known(registry: &Registry, key: &str, observed: Option<&str>) -> io::Result<()> {
    let source = registry
        .sources
        .get(key)
        .ok_or_else(|| invalid(format!("Agent source {key} is not enrolled")))?;
    let hash = raw_hash(observed);
    if hash != source.after_sha256 && hash != source.before_sha256 {
        return Err(invalid(format!(
            "Agent mirror conflict: project={key}, phase={:?}, revision={}, transaction={}, before={}, after={}, observed={hash}; inspect agent.registry.status, then explicitly quarantine_replay_mirror",
            registry.phase, registry.revision, source.transaction_id, source.before_sha256, source.after_sha256,
        )));
    }
    Ok(())
}

fn assert_known_floor(source: &Source, path: &Path) -> io::Result<()> {
    let observed = raw_hash(raw(&path.with_extension("committed.json"))?.as_deref());
    assert_known_floor_hash(source, path, &observed)
}

fn assert_known_floor_hash(source: &Source, path: &Path, observed: &str) -> io::Result<()> {
    if observed != source.floor_before_sha256 && observed != source.after_sha256 {
        return Err(invalid(format!(
            "Agent recovery floor conflict: project={}, transaction={}, before={}, after={}, observed={observed}; read agent.registry.status and explicitly reconcile with expected_floor_sha256",
            source_key(path).as_deref().unwrap_or("unknown"), source.transaction_id,
            source.floor_before_sha256, source.after_sha256,
        )));
    }
    Ok(())
}

fn publish(source: &Source, path: &Path) -> io::Result<()> {
    assert_known_floor(source, path)?;
    publish_verified(source, path)
}

fn publish_verified(source: &Source, path: &Path) -> io::Result<()> {
    #[cfg(test)]
    record_io(|io| io.mirror_publishes += 1);
    // The schema1 recovery writer must not be able to restore an old schema1
    // floor after the canonical schema2 file is damaged.
    crate::scheduler::durable_atomic_write_siblings(
        path,
        &path.with_extension("committed.json"),
        source.after_json.as_bytes(),
    )
}

/// Where the mirror is kept as it was before retention first dropped entries.
pub(crate) fn pre_retention_mirror_path(path: &Path) -> PathBuf {
    path.with_extension("pre-retention.json")
}

/// Keep one generation: the mirror the first retention pass is about to shrink.
fn keep_pre_retention_mirror(path: &Path, committed: &str) -> io::Result<()> {
    let kept = pre_retention_mirror_path(path);
    if kept.try_exists()? {
        return Ok(());
    }
    crate::scheduler::durable_atomic_write(&kept, committed.as_bytes())
}

fn quarantine(path: &Path, contents: &str) -> io::Result<()> {
    let destination = path.with_file_name(format!(
        "{}.registry-quarantine-{}.json",
        path.file_name().expect("prefs file").to_string_lossy(),
        uuid::Uuid::new_v4()
    ));
    crate::scheduler::durable_atomic_write(&destination, contents.as_bytes())
}

#[cfg(test)]
thread_local! {
    static READ_PROJECT_AFTER_SOURCE: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
thread_local! {
    static READ_PROJECT_UNLOCKED_ATTEMPT: std::cell::RefCell<Option<std::rc::Rc<dyn Fn()>>> =
        const { std::cell::RefCell::new(None) };
}

/// Run `observer` inside every lock-free attempt of this thread's reads.
#[cfg(test)]
pub(crate) fn set_unlocked_read_observer_for_test(observer: Option<std::rc::Rc<dyn Fn()>>) {
    READ_PROJECT_UNLOCKED_ATTEMPT.with(|slot| *slot.borrow_mut() = observer);
}

/// Issue #8121: a host reads every open project in turn, so retaining only the
/// last one decoded and proved all of them again on each round.
const PROVEN_PROJECT_READS: usize = 16;

static PROVEN_READS: Mutex<ProvenReads> = Mutex::new(ProvenReads(Vec::new()));

/// Read one stable registry/raw/registry generation, lock-free unless a commit
/// tears the first attempt (Issue #7851).
pub(crate) fn read_project(path: &Path) -> io::Result<Option<SchedulerPrefs>> {
    read_project_with_cache(path, &PROVEN_READS)
}

/// The project's committed preferences, only while a write transaction would
/// find nothing to do before its mutation: the mirror and recovery floor are
/// the committed generation and no write awaits its durability confirmation.
/// Anything else, including an error, is left to that transaction.
pub(crate) fn read_settled_project(path: &Path) -> Option<SchedulerPrefs> {
    let key = source_key(path)?;
    let (prefs, settled) = read_project_generation(path, &PROVEN_READS).ok()??;
    let confirmed = |marker: PathBuf| matches!(marker.try_exists(), Ok(false));
    (settled && confirmed(unconfirmed_path()) && confirmed(record_unconfirmed_path(&key)))
        .then_some(prefs)
}

// Only fully published projects are retained, one generation each. The read
// fence still runs on every call, including checks of the canonical mirror and
// recovery floor.
#[derive(Clone)]
struct ProvenProjectRead {
    path: PathBuf,
    generation: (String, Option<String>),
    mirror: String,
    prefs: SchedulerPrefs,
    files: Option<GenerationFiles>,
}

/// The four files of one project's generation, by what a look at them says. The
/// host and every daemon ask for each open project all day, and reading them
/// whole only to compare the text was most of that (Issue #8631).
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct GenerationFiles {
    core: FileVersion,
    record: Option<FileVersion>,
    mirror: FileVersion,
    floor: FileVersion,
}

impl GenerationFiles {
    /// For what a caller derived from the preferences at `path`: it stands while
    /// this stays the same. Look before reading them.
    pub(crate) fn of_project(path: &Path) -> Option<Self> {
        let files = Self::look(path, &source_key(path)?)?;
        final_storage::require_ready().is_ok().then_some(files)
    }

    /// `None` while one of them cannot be looked at, or could still be written
    /// again under the same version.
    fn look(path: &Path, key: &str) -> Option<Self> {
        let settled = |path: &Path| FileVersion::read(path).filter(FileVersion::is_settled);
        let core = settled(&self::path())?;
        let record_path = record_path(key);
        let record = match record_path.try_exists() {
            Ok(false) => None,
            _ => Some(settled(&record_path)?),
        };
        let files = Self {
            mirror: settled(path)?,
            floor: settled(&path.with_extension("committed.json"))?,
            core,
            record,
        };
        // Core and record again, as the read itself does: a commit in between
        // replaces at least one of them.
        let again = FileVersion::read(&self::path()).as_ref() == Some(&files.core)
            && FileVersion::read(&record_path) == files.record;
        again.then_some(files)
    }
}

/// Proven reads, least recently used first.
#[derive(Default)]
struct ProvenReads(Vec<Arc<ProvenProjectRead>>);

impl ProvenReads {
    fn get(&mut self, path: &Path) -> Option<Arc<ProvenProjectRead>> {
        let position = self.0.iter().position(|read| read.path == path)?;
        let read = self.0.remove(position);
        self.0.push(Arc::clone(&read));
        Some(read)
    }

    fn insert(&mut self, read: ProvenProjectRead) {
        self.0.retain(|previous| previous.path != read.path);
        if self.0.len() >= PROVEN_PROJECT_READS {
            self.0.remove(0);
        }
        self.0.push(Arc::new(read));
    }
}

pub(crate) const CHANGED_DURING_READ: &str =
    "Agent registry changed during read; retry the same operation";
pub(crate) const READ_OUT_OF_TIME: &str =
    "Reading the Agent registry ran out of time; retry the same operation";

/// Whether an operation only failed because the list of agents could not be
/// read in time. Nothing is wrong with the work it was for.
pub(crate) fn is_roster_read_timeout(message: &str) -> bool {
    [
        CHANGED_DURING_READ,
        READ_OUT_OF_TIME,
        "operation=shared Agent registry",
    ]
    .iter()
    .any(|known| message.contains(known))
}

fn read_project_with_cache(
    path: &Path,
    cache: &Mutex<ProvenReads>,
) -> io::Result<Option<SchedulerPrefs>> {
    Ok(read_project_generation(path, cache)?.map(|(prefs, _)| prefs))
}

/// The preferences, and whether the mirror and floor are that generation.
fn read_project_generation(
    path: &Path,
    cache: &Mutex<ProvenReads>,
) -> io::Result<Option<(SchedulerPrefs, bool)>> {
    let Some(key) = source_key(path) else {
        return Ok(None);
    };
    let files = GenerationFiles::look(path, &key);
    #[cfg(test)]
    let files = files.filter(|_| {
        // An observer waits for the read itself.
        READ_PROJECT_AFTER_SOURCE.with(|slot| slot.borrow().is_none())
            && READ_PROJECT_UNLOCKED_ATTEMPT.with(|slot| slot.borrow().is_none())
    });
    if files.is_some() {
        final_storage::require_ready()?;
        let previous = cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(path);
        if let Some(previous) = previous.filter(|previous| previous.files == files) {
            return Ok(Some((previous.prefs.clone(), true)));
        }
    }
    let deadline = gwt_core::operation_deadline::current()
        .unwrap_or_else(|| gwt_core::operation_deadline::now() + std::time::Duration::from_secs(5));
    // Issue #7851: writers committing back to back can starve a lock-free
    // reader until its deadline. After one torn attempt, hold the registry lock
    // exclusively: every project transaction holds it shared and every core
    // writer holds it, so the next attempt reads one generation. The wait is
    // short and falls back to lock-free retries, so a thread that already
    // holds the lock is never worse off than before.
    let mut stable: Option<gwt_core::operation_deadline::NamedFileLock> = None;
    let mut torn = false;
    loop {
        if gwt_core::operation_deadline::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                if torn {
                    CHANGED_DURING_READ
                } else {
                    // Nothing was written meanwhile: the time was used up before.
                    READ_OUT_OF_TIME
                },
            ));
        }
        if torn && stable.is_none() {
            let wait = deadline
                .min(gwt_core::operation_deadline::now() + std::time::Duration::from_millis(250));
            stable = NamedFileLock::acquire_until(
                &lock_path()?,
                "shared Agent registry read",
                Some(wait),
            )
            .ok();
        }
        let generation = || -> io::Result<Option<(String, Option<String>)>> {
            final_storage::require_ready()?;
            let Some(core) = raw(&self::path())? else {
                return Ok(None);
            };
            Ok(Some((core, raw(&record_path(&key))?)))
        };
        let Some(before) = generation()? else {
            return Ok(None);
        };
        let observed = raw(path)?;
        let floor = raw(&path.with_extension("committed.json"))?;
        #[cfg(test)]
        if let Some(observer) = READ_PROJECT_AFTER_SOURCE.with(|slot| slot.borrow_mut().take()) {
            observer();
        }
        #[cfg(test)]
        if stable.is_none() {
            if let Some(observer) = READ_PROJECT_UNLOCKED_ATTEMPT.with(|slot| slot.borrow().clone())
            {
                observer();
            }
        }
        let Some(after) = generation()? else {
            continue;
        };
        // Identical bytes are one generation: decode and prove it once.
        if before != after {
            torn = true;
            std::thread::yield_now();
            continue;
        }
        let previous = cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(path);
        if let Some(previous) = previous.filter(|previous| {
            previous.generation == after
                && observed.as_ref() == Some(&previous.mirror)
                && floor.as_ref() == Some(&previous.mirror)
        }) {
            // The same text in other files, or in files that settled since.
            if files.is_some() {
                let read = ProvenProjectRead {
                    files,
                    ..ProvenProjectRead::clone(&previous)
                };
                cache
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(read);
            }
            return Ok(Some((previous.prefs.clone(), true)));
        }
        let (core, record) = after;
        let (after, mut proven) =
            decode_registry_proven(&core, Mirrors::Only(&key), &|_| Ok(record.clone()))?;
        if after.phase != RegistryPhase::Active {
            return Err(invalid(
                "Agent registry is prepared; inspect agent.registry.status and reconcile",
            ));
        }
        if let Some(source) = after.sources.get(&key) {
            let committed = Some(source.after_json.as_str());
            if observed.as_deref() != committed {
                assert_known(&after, &key, observed.as_deref())?;
            }
            if floor.as_deref() != committed {
                let floor_hash = raw_hash(floor.as_deref());
                if floor_hash != source.floor_before_sha256 && floor_hash != source.after_sha256 {
                    return Err(invalid(format!("Agent recovery floor conflict for {key}: observed={floor_hash}; read agent.registry.status and explicitly reconcile with expected_floor_sha256")));
                }
            }
            let prefs = match proven.remove(&key) {
                Some(committed) => project_decoded(&after, &key, committed),
                None => project(&after, &key, Some(&source.after_json)),
            }?;
            let mirror = observed
                .filter(|mirror| mirror == &source.after_json && floor.as_ref() == Some(mirror));
            let settled = mirror.is_some();
            if let Some(mirror) = mirror {
                cache
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(ProvenProjectRead {
                        path: path.to_owned(),
                        generation: (core, record),
                        mirror,
                        prefs: prefs.clone(),
                        files,
                    });
            }
            return Ok(Some((prefs, settled)));
        }
        let prefs = decode(observed.as_deref())?;
        if prefs.schema_version != 1 || prefs.agent_roster.is_some() {
            return Err(invalid(format!(
                "Agent source {key} needs enrollment; read Agents before retrying"
            )));
        }
        // A new rosterless project can read the shared snapshot before its first
        // mutation enrolls its execution mirror under source -> registry locks.
        return Ok(Some((project(&after, &key, observed.as_deref())?, false)));
    }
}

pub fn member_profile(prefs: &SchedulerPrefs, member_id: &str) -> Option<SchedulerLaunchProfile> {
    if let Some(profile) = prefs
        .launch_profile_pool()
        .into_iter()
        .find(|profile| profile.agent_member_id.as_deref() == Some(member_id))
    {
        return Some(profile);
    }
    let core = prefs.agent_registry_profiles.get(member_id)?;
    let mut profile = prefs
        .launch_profile_pool()
        .into_iter()
        .next()
        .unwrap_or_else(|| SchedulerLaunchProfile {
            agent_id: core.agent_id.clone(),
            agent_member_id: None,
            model: None,
            reasoning: None,
            version: None,
            session_mode: Default::default(),
            skip_permissions: false,
            fast_mode: false,
            codex_speed: gwt_agent::CodexSpeed::Off,
            runtime_inherit: false,
            runtime_target: Default::default(),
            docker_service: None,
            docker_lifecycle_intent: Default::default(),
            windows_shell: None,
            prefer_for: Vec::new(),
        });
    profile.agent_member_id = Some(member_id.into());
    profile.prefer_for.clear();
    core.apply(&mut profile);
    Some(profile)
}

/// Held strictly after a project prefs lock. No method takes another source lock.
///
/// The core lock is held until the transaction is known to leave the shared
/// core unchanged; the registry lock is shared unless enrollment needs it whole.
pub(crate) struct RegistryWrite {
    _lock: Option<NamedFileLock>,
    core_lock: Option<NamedFileLock>,
    registry: Option<Registry>,
    key: Option<String>,
    before: Option<SchedulerPrefs>,
    /// The committed mirror as decoded, so it is decoded once per generation.
    committed: Option<SchedulerPrefs>,
    /// Both mirror files hold the committed generation, proven under these locks.
    mirrors_current: bool,
    /// Where the next commit keeps the closed history. `None`: where it is.
    closed_history_beside: Option<bool>,
}

impl RegistryWrite {
    pub(crate) fn acquire(path: &Path) -> io::Result<Self> {
        let Some(key) = source_key(path) else {
            return Ok(Self {
                _lock: None,
                core_lock: None,
                registry: None,
                key: None,
                before: None,
                committed: None,
                mirrors_current: false,
                closed_history_beside: None,
            });
        };
        let core = core_lock()?;
        let mut guard = NamedFileLock::acquire_shared(&lock_path()?, "shared Agent registry")?;
        final_storage::require_ready()?;
        let loaded = raw(&self::path())?
            .map(|core| {
                decode_registry_proven(&core, Mirrors::Only(&key), &|key| raw(&record_path(key)))
            })
            .transpose()?;
        let (mut registry, mut decoded) = match loaded {
            Some((registry, mut proven)) => (Some(registry), proven.remove(&key)),
            None => (None, None),
        };
        if let Some(current) = &mut registry {
            if current.phase != RegistryPhase::Active {
                return Err(invalid(
                    "Agent registry is prepared; inspect agent.registry.status and reconcile",
                ));
            }
            // Every registry write lowers this marker once it is durable.
            let record_marker = record_unconfirmed_path(&key);
            if unconfirmed_path().try_exists()? {
                confirm_durable()?;
            }
            if record_marker.try_exists()? {
                confirm_file_and_parent(&record_path(&key))?;
                clear_marker(&record_marker)?;
            }
            if !current.sources.contains_key(&key) {
                if path.try_exists()?
                    || crate::agent_names::observed_project_member_seeds(
                        &gwt_core::paths::gwt_sessions_dir(),
                    )
                    .map_err(io::Error::other)?
                    .contains_key(&key)
                {
                    return Err(io::Error::new(io::ErrorKind::WouldBlock, "Legacy Agent source needs enrollment before its prefs lock; retry the same command after preflight"));
                }
                // Enrollment rewrites shared identity: prove every mirror first,
                // with no other project's record write open. The core lock
                // held throughout keeps the shared core as it was just read.
                drop(guard);
                guard = NamedFileLock::acquire(&lock_path()?, "shared Agent registry")?;
                *current = load()?.ok_or_else(|| invalid("Agent registry disappeared"))?;
                enroll(current, &key, None, &[])?;
                save(current)?;
                decoded = None;
            }
            let source = &current.sources[&key];
            crate::launch_trace::readback(&key, &source.transaction_id);
            if decoded.is_none() {
                decoded = Some(decode(Some(&source.after_json))?);
            }
            let committed = Some(source.after_json.as_str());
            let observed = raw(path)?;
            let floor = raw(&path.with_extension("committed.json"))?;
            // Equal bytes are the committed generation; only a difference is hashed.
            let mirror_current = observed.as_deref() == committed;
            let floor_current = floor.as_deref() == committed;
            if !mirror_current {
                assert_known(current, &key, observed.as_deref())?;
            }
            if !floor_current {
                assert_known_floor_hash(source, path, &raw_hash(floor.as_deref()))?;
            }
            if !mirror_current || !floor_current {
                publish_verified(source, path)?;
            }
        }
        Ok(Self {
            _lock: Some(guard),
            core_lock: Some(core),
            mirrors_current: registry.is_some(),
            registry,
            key: Some(key),
            before: None,
            committed: decoded,
            closed_history_beside: None,
        })
    }

    /// Rewrite the committed generation with its closed history beside the
    /// record or in it. Returns whether that changed anything.
    fn rewrite_closed_history(&mut self, path: &Path, beside: bool) -> io::Result<bool> {
        let Some(prefs) = self.load(path)? else {
            return Ok(false);
        };
        let (Some(registry), Some(key)) = (&self.registry, &self.key) else {
            return Ok(false);
        };
        let record = &registry.sources[key].after_json;
        if closed_history::is_split(record)? == beside {
            return Ok(false);
        }
        if beside {
            closed_history::keep_before_split(key, record)?;
        }
        self.closed_history_beside = Some(beside);
        let result = self.commit(path, &prefs, false);
        self.closed_history_beside = None;
        result.map(|saved| saved.is_some())
    }

    /// The committed generation as its readers see it.
    fn project_committed(&self, registry: &Registry, key: &str) -> io::Result<SchedulerPrefs> {
        match &self.committed {
            Some(committed) => project_decoded(registry, key, committed.clone()),
            None => project(registry, key, Some(&registry.sources[key].after_json)),
        }
    }

    pub(crate) fn load(&mut self, path: &Path) -> io::Result<Option<SchedulerPrefs>> {
        let (Some(registry), Some(key)) = (&self.registry, &self.key) else {
            return Ok(None);
        };
        let prefs = self.project_committed(registry, key)?;
        self.before = Some(prefs.clone());
        let _ = path;
        Ok(Some(prefs))
    }

    pub(crate) fn commit(
        &mut self,
        path: &Path,
        prefs: &SchedulerPrefs,
        mutation: bool,
    ) -> io::Result<Option<SchedulerPrefs>> {
        let (Some(registry), Some(key)) = (&self.registry, &self.key) else {
            return Ok(None);
        };
        let mut next = registry.clone();
        // `before` is this same committed generation whenever it was loaded.
        let latest = match &self.before {
            Some(before) => before.clone(),
            None => self.project_committed(registry, key)?,
        };
        let mut candidate = prefs.clone();
        if mutation {
            if prefs.agent_registry_revision != Some(project_settings_revision(registry, key))
                || prefs.agent_registry_project_key.as_deref() != Some(key)
            {
                return Err(invalid(
                    "Agent registry changed; reload the exact project before retrying",
                ));
            }
            if prefs.agent_roster != latest.agent_roster {
                store_project_roster(&mut next, key, prefs.agent_roster.clone())?;
            }
            bind_project_profiles(&next, key, &mut candidate);
            for profile in candidate.launch_profile_pool() {
                let Some(id) = profile.agent_member_id.as_ref() else {
                    continue;
                };
                let changed = self
                    .before
                    .as_ref()
                    .and_then(|before| {
                        before
                            .launch_profile_pool()
                            .into_iter()
                            .find(|before| before.agent_member_id.as_ref() == Some(id))
                    })
                    .is_none_or(|before| {
                        AgentProfileCore::from_profile(&before)
                            != AgentProfileCore::from_profile(&profile)
                    });
                if changed || !next.profiles.contains_key(id) {
                    let core = AgentProfileCore::from_profile(&profile)
                        .retaining_overrides(next.profiles.get(id));
                    next.profiles.insert(id.clone(), core);
                }
            }
        }
        ensure_cores(&mut next);
        let global_changed = next.roster != registry.roster
            || next.profiles != registry.profiles
            || shared_agents_changed(registry, &next, key);
        if registry.store.split && !global_changed {
            // Only this project's record can change from here on, and the
            // prefs lock already orders its writers: let the other projects
            // read the shared core before the mirror is encoded and written.
            self.core_lock = None;
        }
        candidate.agent_roster = project_roster(&next, key);
        if let Some(roster) = &mut candidate.agent_roster {
            crate::scheduler::ProjectCrew::mark(roster, key);
            candidate.max_active_agents = roster.enabled_count();
        }
        project_profiles(&next, key, &mut candidate);
        crate::agent_names::validate_registered_profiles(
            &candidate,
            &candidate.launch_profile_pool(),
        )
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        // Issue #7550: every writer saves through here, so none can keep or
        // bring back what the retention rule drops.
        candidate.enforce_retention();
        let source = &registry.sources[key];
        let place = match self.closed_history_beside {
            Some(true) => ClosedHistoryPlace::BesideRecord(key),
            Some(false) => ClosedHistoryPlace::InRecord,
            None => ClosedHistoryPlace::of(key, Some(&source.after_json))?,
        };
        let after_json = mirror_json(
            &candidate,
            Some(&source.after_json),
            self.committed.as_ref(),
            place,
        )?;
        if next.roster == registry.roster
            && next.profiles == registry.profiles
            && next.project_assignments == registry.project_assignments
            && next.pm_projects == registry.pm_projects
            && next.store.histories == registry.store.histories
            && after_json == source.after_json
        {
            return Ok(Some(latest));
        }
        if !self.mirrors_current {
            // An earlier save of this transaction left its copy behind. A mirror
            // may be one generation old and no older, so it follows first; until
            // it does, nothing more is saved.
            publish_verified(&registry.sources[key], path)?;
            self.mirrors_current = true;
        }
        if next.store.project_records
            && (next.project_assignments.get(key) != registry.project_assignments.get(key)
                || next.pm_projects.get(key) != registry.pm_projects.get(key)
                || next.store.histories.get(key) != registry.store.histories.get(key))
        {
            let revision = next.store.agent_revisions.entry(key.clone()).or_default();
            *revision = revision
                .checked_add(1)
                .ok_or_else(|| invalid("Agent state revision exhausted"))?;
        }
        // In split storage the revision belongs to the shared core, which a
        // transaction that changes only this project's mirror never writes.
        if global_changed || !registry.store.split {
            next.revision = next
                .revision
                .checked_add(1)
                .ok_or_else(|| invalid("Agent registry revision exhausted"))?;
        }
        if let Some(roster) = &mut next.roster {
            roster.schema_version = 3;
            if global_changed {
                roster.revision = settings_revision(registry)
                    .checked_add(1)
                    .ok_or_else(|| invalid("Agent settings revision exhausted"))?;
            }
        }
        let committed = if self.mirrors_current {
            // Both files hold `source.after_json`: it is the superseded
            // canonical and floor snapshot without reading or hashing it again.
            Source {
                transaction_id: uuid::Uuid::new_v4().to_string(),
                before_sha256: source.after_sha256.clone(),
                before_json: Some(source.after_json.clone()),
                floor_before_sha256: source.after_sha256.clone(),
                floor_before_json: Some(source.after_json.clone()),
                after_sha256: fingerprint(&after_json),
                after_json,
                was_active: source.was_active,
                aliases: source.aliases.clone(),
                session_aliases: source.session_aliases.clone(),
                rosterless_snapshots: source.rosterless_snapshots.clone(),
            }
        } else {
            source_from(
                &next,
                key,
                &candidate,
                Some(&source.after_json),
                source.aliases.clone(),
            )?
        };
        next.sources.insert(key.clone(), committed);
        if self
            .committed
            .clone()
            .is_some_and(|mut committed| committed.enforce_retention())
        {
            keep_pre_retention_mirror(path, &whole_record(&source.after_json)?)?;
        }
        // Decode the new mirror before it becomes the committed generation.
        let proven = decode(Some(&next.sources[key].after_json))?;
        let saved = project_decoded(&next, key, proven.clone())?;
        // The sole logical commit point for an Active transaction. Its mirror
        // was serialized, fingerprinted and decoded just above.
        if registry.store.split && !global_changed {
            save_record(&next, key, &source.transaction_id).inspect_err(|e| {
                crate::launch_trace::save_failed(
                    key,
                    &source.transaction_id,
                    &next.sources[key].transaction_id,
                    prefs,
                    "authority_save",
                    e,
                )
            })?;
        } else if self.core_lock.is_some() {
            save_proving(&next, Mirrors::None).inspect_err(|e| {
                crate::launch_trace::save_failed(
                    key,
                    &source.transaction_id,
                    &next.sources[key].transaction_id,
                    prefs,
                    "authority_save",
                    e,
                )
            })?;
        } else {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Agent registry changed; reload the exact project before retrying",
            ));
        }
        let previous = source.transaction_id.clone();
        let histories =
            closed_history::histories_of_commit(&source.after_json, &next.sources[key].after_json)?;
        self.registry = Some(next.clone());
        self.committed = Some(proven);
        // `acquire` proved both mirrors under the locks this transaction still holds.
        self.mirrors_current = false;
        self.before = Some(saved.clone());
        // The generation is committed and every reader sees it, so a mirror that
        // could not follow is no failed save: a caller told so kept working from
        // the state before it. The next `acquire` publishes the mirrors.
        if let Err(error) = publish_verified(&next.sources[key], path) {
            crate::launch_trace::save_failed(
                key,
                &previous,
                &next.sources[key].transaction_id,
                prefs,
                "mirror_save",
                &error,
            );
            tracing::warn!(target: "gwt::storage", project = key, %error, "the Issues state is saved; its copy follows with the next save");
            return Ok(Some(saved));
        }
        self.mirrors_current = true;
        if let Err(error) = closed_history::collect_superseded(key, &histories) {
            tracing::warn!(target: "gwt::storage", project = key, %error, "superseded closed Issue histories stay on disk");
        }
        Ok(Some(saved))
    }
}

fn add_source(
    registry: &mut Registry,
    key: &str,
    raw: Option<&str>,
    mut aliases: BTreeMap<String, String>,
    seeds: &[AgentMember],
) -> io::Result<()> {
    let mut prefs = decode(raw)?;
    if prefs.schema_version != 1 {
        return Err(invalid(format!("New Agent source {key} is not schema1")));
    }
    let rosterless = prefs.agent_roster.is_none();
    let mut rosterless_snapshots = registry
        .sources
        .get(key)
        .map(|source| source.rosterless_snapshots.clone())
        .unwrap_or_default();
    if rosterless || !rosterless_snapshots.is_empty() {
        let observation = RawSnapshot {
            sha256: raw_hash(raw),
            raw: raw.map(str::to_string),
        };
        if rosterless_snapshots.last() != Some(&observation) {
            rosterless_snapshots.push(observation);
        }
    }
    if let Some(mut roster) = prefs.agent_roster.take() {
        roster.validate().map_err(invalid)?;
        let pool = prefs.launch_profile_pool();
        let canonical = |tool: &str| {
            gwt_agent::resolve_agent_id(tool)
                .map(|tool| tool.command().to_string())
                .ok_or_else(|| invalid("Unknown legacy Agent tool"))
        };
        let tools: Vec<_> = pool
            .iter()
            .map(|profile| canonical(&profile.agent_id))
            .collect::<io::Result<_>>()?;
        for (index, member) in roster.members.iter_mut().enumerate() {
            let old = member.agent_member_id.clone();
            let observed = member
                .assignment
                .as_ref()
                .and_then(|assignment| assignment.session_id.as_ref())
                .and_then(|id| {
                    if let Some(seed) = seeds
                        .iter()
                        .find(|seed| seed.origin_session_id.as_ref() == Some(id))
                    {
                        return seed.agent_id.clone();
                    }
                    let session = gwt_agent::Session::load(
                        &gwt_core::paths::gwt_sessions_dir().join(format!("{id}.toml")),
                    )
                    .ok()?;
                    let root = session
                        .project_state_root
                        .as_deref()
                        .unwrap_or(&session.worktree_path);
                    let exact_project = if root.exists() {
                        gwt_core::paths::project_scope_hash(root).as_str() == key
                    } else {
                        session.repo_hash.as_deref() == Some(key)
                    };
                    (session.id == *id && exact_project)
                        .then(|| session.agent_id.command().to_string())
                });
            let fixed = member.agent_id.as_deref().map(canonical).transpose()?;
            if fixed
                .as_ref()
                .zip(observed.as_ref())
                .is_some_and(|(fixed, observed)| fixed != observed)
            {
                return Err(invalid(format!("Agent {} has a different exact live tool; retain its assignment before retrying", member.name)));
            }
            member.agent_id = Some(
                fixed
                    .or(observed)
                    .or_else(|| {
                        pool.iter()
                            .find(|profile| profile.agent_member_id.as_deref() == Some(&old))
                            .map(|profile| profile.agent_id.clone())
                    })
                    .or_else(|| tools.get(index % tools.len().max(1)).cloned())
                    .unwrap_or_else(|| "codex".into()),
            );
            member.agent_member_id = aliases
                .get(&old)
                .ok_or_else(|| invalid("Imported Agent alias missing"))?
                .clone();
            if let Some(assignment) = &mut member.assignment {
                assignment.project_key = Some(key.into());
            }
            if member.last_issue_number.is_some() || member.last_spec_number.is_some() {
                member.last_owner_project_key = Some(key.into());
            }
        }
        roster.schema_version = 3;
        match &mut registry.roster {
            Some(global) => global.members.extend(roster.members),
            None => registry.roster = Some(roster),
        }
    } else if !seeds.is_empty() {
        let mut seeds = seeds.to_vec();
        seeds.sort_by(|left, right| {
            (&left.created_at, &left.origin_session_id)
                .cmp(&(&right.created_at, &right.origin_session_id))
        });
        for member in &mut seeds {
            member.agent_member_id = aliases
                .entry(member.agent_member_id.clone())
                .or_insert_with(|| uuid::Uuid::new_v4().to_string())
                .clone();
            member.last_owner_project_key = Some(key.into());
            if let Some(assignment) = &mut member.assignment {
                assignment.project_key = Some(key.into());
            }
        }
        match &mut registry.roster {
            Some(roster) => roster.members.extend(seeds),
            None => {
                registry.roster = Some(AgentRoster {
                    schema_version: 3,
                    revision: 1,
                    members: seeds,
                })
            }
        }
    }
    // Insert aliases before translating project pins and saved profiles.
    let placeholder = Source {
        was_active: registry
            .sources
            .get(key)
            .map_or(registry.phase == RegistryPhase::Active, |source| {
                source.was_active
            }),
        aliases,
        session_aliases: registry
            .sources
            .get(key)
            .map(|source| source.session_aliases.clone())
            .unwrap_or_default(),
        transaction_id: uuid::Uuid::new_v4().to_string(),
        before_sha256: raw_hash(raw),
        before_json: raw.map(str::to_string),
        floor_before_sha256: "missing".into(),
        floor_before_json: None,
        after_sha256: String::new(),
        after_json: String::new(),
        rosterless_snapshots,
    };
    registry.sources.insert(key.into(), placeholder);
    extract_legacy_runtime(registry)?;
    let proven: Vec<_> = registry
        .roster
        .as_ref()
        .into_iter()
        .flat_map(|roster| &roster.members)
        .filter_map(|member| {
            let session_id = member.origin_session_id.as_ref()?;
            let owns = registry.sources[key]
                .aliases
                .values()
                .any(|id| id == &member.agent_member_id);
            (owns
                && seeds.iter().any(|seed| {
                    seed.origin_session_id.as_ref() == Some(session_id)
                        && seed.agent_id == member.agent_id
                }))
            .then(|| (session_id.clone(), member.agent_member_id.clone()))
        })
        .collect();
    for (session, id) in proven {
        let aliases = &mut registry
            .sources
            .get_mut(key)
            .expect("source inserted")
            .session_aliases;
        if aliases
            .get(&session)
            .is_some_and(|existing| existing != &id)
        {
            return Err(invalid("Source Session identity changed during Agent migration; preserve the recorded alias before retrying"));
        }
        aliases.insert(session, id);
    }
    let mut profiles = prefs.launch_profile_pool();
    for profile in &mut profiles {
        if let Some(id) = &mut profile.agent_member_id {
            *id = resolve(registry, key, id)?;
        }
    }
    prefs.set_launch_profile_pool(profiles);
    project_profiles(registry, key, &mut prefs);
    for profile in prefs.launch_profile_pool() {
        if let Some(id) = &profile.agent_member_id {
            let core = AgentProfileCore::from_profile(&profile)
                .retaining_overrides(registry.profiles.get(id));
            registry.profiles.insert(id.clone(), core);
        }
    }
    project_identity(registry, key, &mut prefs)?;
    let before = registry.sources[key].clone();
    let source = source_from(registry, key, &prefs, raw, before.aliases)?;
    registry.sources.insert(key.into(), source);
    ensure_cores(registry);
    Ok(())
}

fn enroll(
    registry: &mut Registry,
    key: &str,
    observed: Option<&str>,
    seeds: &[AgentMember],
) -> io::Result<()> {
    let previous_roster = registry.roster.clone();
    let previous_profiles = registry.profiles.clone();
    let previous_settings_revision = settings_revision(registry);
    let prefs = decode(observed)?;
    let aliases = if prefs.agent_roster.is_some() {
        let _import_lock = crate::agent_registry_import::lock_for_registry()?;
        let mut imports = crate::agent_registry_import::load()?.unwrap_or_default();
        let imported = crate::agent_registry_import::stage_locked(
            &mut imports,
            key,
            observed.expect("roster source"),
            false,
        )?;
        imported.member_aliases
    } else {
        BTreeMap::new()
    };
    add_source(registry, key, observed, aliases, seeds)?;
    registry.revision = registry
        .revision
        .checked_add(1)
        .ok_or_else(|| invalid("Agent registry revision exhausted"))?;
    if registry.roster != previous_roster || registry.profiles != previous_profiles {
        if let Some(roster) = &mut registry.roster {
            roster.revision = previous_settings_revision
                .checked_add(1)
                .ok_or_else(|| invalid("Agent settings revision exhausted"))?;
        }
    }
    Ok(())
}

fn source_keys() -> io::Result<BTreeSet<String>> {
    let mut keys = BTreeSet::new();
    match fs::read_dir(gwt_core::paths::gwt_projects_dir()) {
        Ok(entries) => {
            for entry in entries {
                let entry = entry?;
                if !entry.file_type()?.is_dir() {
                    continue;
                }
                let key = entry.file_name().to_string_lossy().into_owned();
                if ProjectKey::parse(&key).is_ok() && prefs_path(&key)?.try_exists()? {
                    keys.insert(key);
                }
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    if let Some(imports) = crate::agent_registry_import::load()? {
        keys.extend(imports.sources.into_keys());
    }
    Ok(keys)
}

fn source_locks(keys: &BTreeSet<String>) -> io::Result<Vec<NamedFileLock>> {
    keys.iter()
        .map(|key| {
            let path = prefs_path(key)?;
            fs::create_dir_all(path.parent().expect("project state parent"))?;
            NamedFileLock::acquire(&path.with_extension("lock"), "Agent registry source")
        })
        .collect()
}

fn leased_seeds() -> io::Result<(
    BTreeMap<String, Vec<AgentMember>>,
    gwt_agent::SessionPathLeases,
)> {
    let sessions = gwt_core::paths::gwt_sessions_dir();
    let before =
        crate::agent_names::observed_project_member_seeds(&sessions).map_err(io::Error::other)?;
    let ids: BTreeSet<_> = before
        .values()
        .flatten()
        .filter_map(|member| member.origin_session_id.as_deref())
        .collect();
    let leases = gwt_agent::acquire_session_path_leases(
        &sessions,
        &ids.iter().copied().collect::<Vec<_>>(),
    )?;
    let after =
        crate::agent_names::observed_project_member_seeds(&sessions).map_err(io::Error::other)?;
    if before != after {
        return Err(io::Error::new(io::ErrorKind::WouldBlock, "Current named Sessions changed before Agent migration; retry after their launch settles"));
    }
    Ok((after, leases))
}

fn activate_prepared(registry: &mut Registry) -> io::Result<()> {
    confirm_durable()?;
    // Refuse all unknown source/floor bytes before publishing any fence.
    for key in registry.sources.keys() {
        let path = prefs_path(key)?;
        assert_known(registry, key, raw(&path)?.as_deref())?;
        assert_known_floor(&registry.sources[key], &path)?;
    }
    if let Some(key) = registry.sources.keys().next() {
        // Preserve the existing machine-policy migration while every legacy
        // source still exists. Schema2 is deliberately excluded from discovery.
        crate::machine_agent_settings::migration_before_project_save(&prefs_path(key)?)?;
        // Initialize the existing global update preference even for an empty
        // first project, so modern autonomous mode is never mistaken for legacy ON.
        crate::update_settings::set(None)?;
    }
    for (key, source) in &registry.sources {
        let path = prefs_path(key)?;
        assert_known(registry, key, raw(&path)?.as_deref())?;
        publish(source, &path)?;
    }
    // Verify both fences while every source lock is still held.
    for (key, source) in &registry.sources {
        let path = prefs_path(key)?;
        for fenced in [&path, &path.with_extension("committed.json")] {
            if raw_hash(raw(fenced)?.as_deref()) != source.after_sha256 {
                return Err(invalid(format!("Agent source fence is incomplete: {key}")));
            }
        }
    }
    registry.phase = RegistryPhase::Active;
    for source in registry.sources.values_mut() {
        source.was_active = true;
    }
    registry.revision = registry
        .revision
        .checked_add(1)
        .ok_or_else(|| invalid("Agent registry revision exhausted"))?;
    save(registry)
}

/// Roster operations and owner/CLI mutation preflights establish shared ownership.
/// Ordinary preference queries remain read-only.
pub fn ensure_active_for_project(root: &Path) -> io::Result<()> {
    let path = crate::scheduler_prefs_path_for_repo_path(root);
    let Some(key) = source_key(&path) else {
        return Ok(());
    };
    ensure_active_for_source(&ProjectKey::parse(&key).map_err(|error| invalid(error.to_string()))?)
}

/// Starting a physical owner does not opt a PM-only project into the Monitor.
/// Real Monitor sources and observed implementation seeds retain their fences.
pub(crate) fn ensure_active_for_owner(root: &Path) -> io::Result<()> {
    let key = gwt_core::paths::project_scope_hash(root);
    let current = crate::scheduler_prefs_path_for_repo_path(root);
    if current.try_exists()?
        || current.with_extension("committed.json").try_exists()?
        || load()?.is_some_and(|registry| registry.sources.contains_key(key.as_str()))
        || crate::agent_registry_import::load()?
            .is_some_and(|imports| imports.sources.contains_key(key.as_str()))
    {
        ensure_active_for_project(root)
    } else {
        ensure_active(None)
    }
}

/// Called only at mutating entry points, before their source writer lock.
/// Ordinary public preference reads never materialize an enrollment.
pub(crate) fn preflight_write(path: &Path) -> io::Result<()> {
    let Some(key) = source_key(path) else {
        return Ok(());
    };
    // Enrollment is shared state; this project's mirror is proven under its lock.
    let Some(registry) = load_proving(Mirrors::None)? else {
        return Ok(());
    };
    if registry.phase == RegistryPhase::Active && registry.enrolled(&key) {
        return Ok(());
    }
    if registry.phase == RegistryPhase::Active
        && !path.try_exists()?
        && !crate::agent_names::observed_project_member_seeds(&gwt_core::paths::gwt_sessions_dir())
            .map_err(io::Error::other)?
            .contains_key(&key)
    {
        return Ok(());
    }
    if gwt_agent::current_thread_holds_session_lease() {
        return Err(io::Error::new(io::ErrorKind::WouldBlock, format!(
            "Agent source {key} needs registry enrollment before this Session operation; release its Session lease and retry the same command"
        )));
    }
    ensure_active_for_source(&ProjectKey::parse(&key).map_err(|error| invalid(error.to_string()))?)
}

fn ensure_active_for_source(source: &ProjectKey) -> io::Result<()> {
    ensure_active(Some(source))
}

fn ensure_active(source: Option<&ProjectKey>) -> io::Result<()> {
    let key = source.map(ToString::to_string);
    let current_path = key.as_deref().map(prefs_path).transpose()?;
    let observed_registry = load()?;
    if let Some(current_path) = current_path.as_ref().filter(|_| {
        observed_registry.as_ref().is_some_and(|registry| {
            registry.phase == RegistryPhase::Active
                && key
                    .as_ref()
                    .is_some_and(|key| registry.sources.contains_key(key))
        })
    }) {
        fs::create_dir_all(current_path.parent().expect("project state parent"))?;
        let settle = || {
            let _source = NamedFileLock::acquire(
                &current_path.with_extension("lock"),
                "Agent registry enrollment",
            )?;
            RegistryWrite::acquire(current_path).map(|_| ())
        };
        return match (settle(), &key) {
            (Err(_), Some(key)) if follow_moved_project(key)? => settle(),
            (settled, _) => settled,
        };
    }
    if gwt_agent::current_thread_holds_session_lease() {
        return Err(io::Error::new(io::ErrorKind::WouldBlock, format!(
            "Agent source {key:?} needs migration outside the current Session lease; retry after the Session operation settles"
        )));
    }
    let (seeds, session_leases) = leased_seeds()?;
    let mut keys = source_keys()?;
    keys.extend(seeds.keys().cloned());
    if let Some(registry) = &observed_registry {
        keys.extend(registry.sources.keys().cloned());
    }
    keys.extend(key);
    // Enrolling a project proves every other project's record too.
    for key in observed_registry
        .iter()
        .flat_map(|registry| registry.sources.keys())
    {
        if let Err(error) = follow_moved_project(key) {
            tracing::warn!(target: "gwt::storage", project = key, %error, "the record of a moved project was not updated");
        }
    }
    let sources = source_locks(&keys)?;
    let registry_lock = lock()?;
    if crate::agent_names::observed_project_member_seeds(&gwt_core::paths::gwt_sessions_dir())
        .map_err(io::Error::other)?
        != seeds
    {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "Current named Sessions changed during Agent migration; retry the same operation",
        ));
    }
    if let Some(mut registry) = load()? {
        if registry.sources.keys().any(|key| !keys.contains(key)) {
            drop(registry_lock);
            drop(sources);
            drop(session_leases);
            return ensure_active(source);
        }
        if registry.phase == RegistryPhase::Prepared {
            activate_prepared(&mut registry)?;
        }
        let additions: Vec<_> = keys
            .iter()
            .filter(|key| !registry.sources.contains_key(*key))
            .cloned()
            .collect();
        if additions.is_empty() {
            return Ok(());
        }
        let mut requires_fence = false;
        for key in &additions {
            requires_fence |= prefs_path(key)?.try_exists()?
                || seeds.get(key).is_some_and(|seeds| !seeds.is_empty());
        }
        if requires_fence {
            // Previously Active source data remains authoritative; the new
            // source is only an intent until every legacy writer is fenced.
            for (key, entry) in &registry.sources {
                let path = prefs_path(key)?;
                assert_known(&registry, key, raw(&path)?.as_deref())?;
                assert_known_floor(entry, &path)?;
            }
            registry.phase = RegistryPhase::Prepared;
        }
        for key in additions {
            let path = prefs_path(&key)?;
            enroll(
                &mut registry,
                &key,
                raw(&path)?.as_deref(),
                seeds.get(&key).map_or(&[], Vec::as_slice),
            )?;
        }
        save(&registry)?;
        if requires_fence {
            activate_prepared(&mut registry)?;
        } else {
            for key in &keys {
                let path = prefs_path(key)?;
                publish(&registry.sources[key], &path)?;
            }
        }
        return Ok(());
    }
    if source_keys()?.iter().any(|key| !keys.contains(key)) {
        drop(registry_lock);
        drop(sources);
        drop(session_leases);
        return ensure_active(source);
    }
    let imports_lock = crate::agent_registry_import::lock_for_registry()?;
    let mut imports = crate::agent_registry_import::load()?.unwrap_or_default();
    let mut registry = Registry {
        schema_version: 3,
        phase: RegistryPhase::Prepared,
        revision: 1,
        roster: None,
        profiles: BTreeMap::new(),
        sources: BTreeMap::new(),
        pm_projects: BTreeMap::new(),
        project_assignments: BTreeMap::new(),
        store: Store {
            split: true,
            project_records: true,
            ..Store::default()
        },
    };
    for key in &keys {
        let observed = raw(&prefs_path(key)?)?;
        let imported = imports.sources.get(key).cloned();
        let source_raw = imported
            .as_ref()
            .map(|source| source.preferences_json.clone())
            .or(observed);
        let aliases = if let Some(imported) = imported {
            imported.member_aliases
        } else if decode(source_raw.as_deref())?.agent_roster.is_some() {
            crate::agent_registry_import::stage_locked(
                &mut imports,
                key,
                source_raw.as_deref().expect("roster source"),
                false,
            )?
            .member_aliases
        } else {
            BTreeMap::new()
        };
        add_source(
            &mut registry,
            key,
            source_raw.as_deref(),
            aliases,
            seeds.get(key).map_or(&[], Vec::as_slice),
        )?;
    }
    if let Some(roster) = &mut registry.roster {
        roster.revision = 1;
    }
    save(&registry)?;
    drop(imports_lock);
    activate_prepared(&mut registry)
}

pub(crate) fn inactive_import_guard() -> io::Result<RegistryLock> {
    let guard = lock()?;
    if load()?.is_some() {
        return Err(invalid("Agent registry is prepared or active; use agent.registry.status/reconcile instead of inactive imports"));
    }
    Ok(guard)
}

pub fn status(source_key: Option<&str>) -> io::Result<RegistryStatus> {
    if let Some(key) = source_key {
        ProjectKey::parse(key).map_err(|error| invalid(error.to_string()))?;
    }
    let Some(registry) = load()? else {
        return Ok(RegistryStatus {
            phase: RegistryPhase::Inactive,
            registry_revision: 0,
            projects: Vec::new(),
            assigned_members: 0,
            unknown_assignments: 0,
        });
    };
    let mut projects = Vec::new();
    for (key, source) in &registry.sources {
        if source_key.is_some_and(|requested| requested != key) {
            continue;
        }
        let path = prefs_path(key)?;
        let observed = raw_hash(raw(&path)?.as_deref());
        let floor_observed = raw_hash(raw(&path.with_extension("committed.json"))?.as_deref());
        let pending = observed == source.before_sha256 && observed != source.after_sha256;
        let conflict = observed != source.before_sha256 && observed != source.after_sha256;
        let floor_pending =
            floor_observed == source.floor_before_sha256 && floor_observed != source.after_sha256;
        let floor_conflict =
            floor_observed != source.floor_before_sha256 && floor_observed != source.after_sha256;
        let recovery_action = (conflict || floor_conflict).then_some(
            if registry.phase == RegistryPhase::Prepared
                && !source.was_active
                && observed != source.after_sha256
            {
                RegistryReconcileAction::RefreshPreparedSource
            } else if registry.phase == RegistryPhase::Active
                && outside_change::moved_by_hand(key, source)?
            {
                RegistryReconcileAction::AdoptMovedMirror
            } else {
                RegistryReconcileAction::QuarantineReplayMirror
            },
        );
        projects.push(RegistryProjectStatus {
            source_key: key.clone(),
            transaction_id: source.transaction_id.clone(),
            before_sha256: source.before_sha256.clone(),
            after_sha256: source.after_sha256.clone(),
            observed_sha256: observed,
            floor_before_sha256: source.floor_before_sha256.clone(),
            floor_observed_sha256: floor_observed,
            floor_pending,
            floor_conflict,
            pending,
            conflict,
            recovery_action,
        });
    }
    let assignments: Vec<_> = registry
        .project_assignments
        .values()
        .flat_map(|assignments| assignments.values())
        .collect();
    Ok(RegistryStatus {
        phase: registry.phase,
        registry_revision: registry.revision,
        projects,
        assigned_members: registry
            .project_assignments
            .values()
            .flat_map(|assignments| assignments.keys())
            .collect::<BTreeSet<_>>()
            .len(),
        unknown_assignments: assignments
            .iter()
            .filter(|assignment| {
                assignment.host_id.is_empty()
                    || assignment.host_id != crate::process::current_hostname()
                    || assignment.host_started_at.is_none()
                    || assignment.session_id.as_ref().is_none_or(|id| {
                        gwt_agent::Session::load(
                            &gwt_core::paths::gwt_sessions_dir().join(format!("{id}.toml")),
                        )
                        .is_err()
                    })
            })
            .count(),
    })
}

pub fn reconcile(request: &RegistryReconcileRequest) -> io::Result<RegistryStatus> {
    let key = ProjectKey::parse(&request.source_key).map_err(|error| invalid(error.to_string()))?;
    let snapshot = load()?.ok_or_else(|| invalid("Agent registry is inactive"))?;
    let keys = if snapshot.phase == RegistryPhase::Prepared {
        snapshot.sources.keys().cloned().collect()
    } else {
        BTreeSet::from([key.to_string()])
    };
    // Refresh imports current, physically observed Sessions, so acquire their
    // leases before any source/registry locks and retain them through all fences.
    let fresh = matches!(
        request.action,
        RegistryReconcileAction::RefreshPreparedSource
    )
    .then(leased_seeds)
    .transpose()?;
    let _sources = source_locks(&keys)?;
    let _registry = lock()?;
    if let Some((seeds, _)) = &fresh {
        if crate::agent_names::observed_project_member_seeds(&gwt_core::paths::gwt_sessions_dir())
            .map_err(io::Error::other)?
            != *seeds
        {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Current named Sessions changed during Agent recovery; retry the same operation",
            ));
        }
    }
    let mut registry = load()?.ok_or_else(|| invalid("Agent registry disappeared"))?;
    let source = registry
        .sources
        .get(key.as_str())
        .ok_or_else(|| invalid("Agent source is not enrolled"))?
        .clone();
    let path = prefs_path(key.as_str())?;
    let observed = raw(&path)?;
    let floor_path = path.with_extension("committed.json");
    let floor = raw(&floor_path)?;
    let floor_hash = raw_hash(floor.as_deref());
    let floor_unknown =
        floor_hash != source.floor_before_sha256 && floor_hash != source.after_sha256;
    if registry.phase != request.expected_phase
        || registry.revision != request.expected_registry_revision
        || source.transaction_id != request.expected_transaction_id
        || raw_hash(observed.as_deref()) != request.expected_source_sha256
    {
        return Err(invalid(
            "Agent recovery observation changed; read agent.registry.status and retry",
        ));
    }
    if request
        .expected_floor_sha256
        .as_ref()
        .is_some_and(|expected| expected != &floor_hash)
        || floor_unknown && request.expected_floor_sha256.is_none()
    {
        return Err(invalid(format!("Agent recovery floor observation changed or is missing: observed={floor_hash}; read agent.registry.status and supply expected_floor_sha256")));
    }
    confirm_durable()?;
    match request.action {
        RegistryReconcileAction::RefreshPreparedSource => {
            if registry.phase != RegistryPhase::Prepared
                || source.was_active
                || decode(observed.as_deref())?.schema_version != 1
            {
                return Err(invalid(
                    "refresh_prepared_source requires a new, never-Active prepared schema1 source",
                ));
            }
            let observed = observed
                .as_deref()
                .ok_or_else(|| invalid("Cannot refresh a missing Agent source"))?;
            let seeds = fresh
                .as_ref()
                .and_then(|(seeds, _)| seeds.get(key.as_str()))
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let refreshed = decode(Some(observed))?;
            if let Some(roster) = &refreshed.agent_roster {
                // A fresh schema1 roster cannot discard an already recorded
                // current live identity or replace its exact claim. Refuse
                // before changing either migration ledger or canonical bytes.
                for seed in seeds {
                    let Some(global) = source.aliases.get(&seed.agent_member_id) else {
                        return Err(io::Error::new(io::ErrorKind::WouldBlock,
                            "Refreshed Agent roster does not retain a current source identity; restore its recorded member and exact assignment before retrying"));
                    };
                    let current =
                        project_member(&registry, key.as_str(), global).ok_or_else(|| {
                            invalid("Current Agent source proof has no recorded member")
                        })?;
                    let retained = roster.members.iter().any(|member| {
                        if source.aliases.get(&member.agent_member_id) != Some(global)
                            || member.origin_session_id != current.origin_session_id
                        {
                            return false;
                        }
                        let mut assignment = member.assignment.clone();
                        if let Some(assignment) = &mut assignment {
                            assignment.project_key = Some(key.to_string());
                        }
                        assignment == current.assignment
                            && member.agent_id.as_deref().is_none_or(|tool| {
                                gwt_agent::resolve_agent_id(tool).is_some_and(|tool| {
                                    current.agent_id.as_deref() == Some(tool.command())
                                })
                            })
                    });
                    if !retained {
                        return Err(io::Error::new(io::ErrorKind::WouldBlock,
                            "Refreshed Agent roster would drop a current source identity or assignment; restore its recorded member and exact assignment before retrying"));
                    }
                }
            }
            if floor_unknown {
                if let Some(floor) = &floor {
                    quarantine(&floor_path, floor)?;
                }
            }
            let _imports = crate::agent_registry_import::lock_for_registry()?;
            let mut imports = crate::agent_registry_import::load()?.unwrap_or_default();
            let mut aliases = if !source.rosterless_snapshots.is_empty() {
                // These identities were committed directly with rosterless
                // live provenance. Preserve that lineage in the same registry;
                // an inactive import would allocate a second UUID for them.
                let mut aliases = source.aliases.clone();
                if let Some(roster) = &refreshed.agent_roster {
                    roster.validate().map_err(invalid)?;
                    for member in &roster.members {
                        aliases
                            .entry(member.agent_member_id.clone())
                            .or_insert_with(|| uuid::Uuid::new_v4().to_string());
                    }
                }
                aliases
            } else if refreshed.agent_roster.is_some() {
                crate::agent_registry_import::stage_locked(
                    &mut imports,
                    key.as_str(),
                    observed,
                    true,
                )?
                .member_aliases
            } else {
                source.aliases.clone()
            };
            for (old, global) in &source.aliases {
                if aliases.get(old).is_some_and(|id| id != global) {
                    return Err(invalid("Refreshed Agent source changed an immutable identity alias; retain the recorded source identity before retrying"));
                }
                aliases.insert(old.clone(), global.clone());
            }
            let retired: BTreeSet<_> = source.aliases.values().cloned().collect();
            if let Some(assignments) = registry.project_assignments.get_mut(key.as_str()) {
                assignments.retain(|id, _| !retired.contains(id));
            }
            if let Some(roster) = &mut registry.roster {
                roster
                    .members
                    .retain(|member| !retired.contains(&member.agent_member_id));
            }
            registry.profiles.retain(|id, _| !retired.contains(id));
            add_source(&mut registry, key.as_str(), Some(observed), aliases, seeds)?;
            registry.revision = registry
                .revision
                .checked_add(1)
                .ok_or_else(|| invalid("Agent registry revision exhausted"))?;
            save(&registry)?;
            drop(_imports);
            activate_prepared(&mut registry)?;
        }
        RegistryReconcileAction::QuarantineReplayMirror => {
            if registry.phase != RegistryPhase::Active
                && !(registry.phase == RegistryPhase::Prepared
                    && (source.was_active || raw_hash(observed.as_deref()) == source.after_sha256))
            {
                return Err(invalid(
                    "quarantine_replay_mirror requires Active or a Prepared source with its verified canonical fence",
                ));
            }
            outside_change::replay(&source, &path, &observed, &floor)?;
            if registry.phase == RegistryPhase::Prepared {
                activate_prepared(&mut registry)?;
            }
        }
        RegistryReconcileAction::AdoptMovedMirror => {
            if registry.phase != RegistryPhase::Active {
                return Err(invalid("adopt_moved_mirror requires an Active registry"));
            }
            outside_change::adopt(&mut registry, key.as_str())?;
        }
    }
    drop(_registry);
    status(Some(key.as_str()))
}

/// Fill a project's prefs to the record size Issue #7550 measured (1.3 MB).
#[cfg(test)]
pub(crate) fn fill_heavy_prefs_for_test(prefs: &mut SchedulerPrefs) {
    prefs.closure_records = (0..2_237u64)
        .map(|issue| crate::scheduler::IssueClosureRecord {
            issue_number: 10_000 + issue,
            generation: 3,
            state: Default::default(),
            evidence: Default::default(),
            issue_updated_at: Some("2026-11-17T12:16:00Z".into()),
            reopened_after_close: false,
        })
        .collect();
    prefs.claim_diagnostics = (0..377u64)
        .map(|issue| {
            let diagnostics = crate::scheduler::SchedulerClaimDiagnostics {
                claim_id: Some(format!(
                    "gwt-queue:{issue}:b47249f5-bb49-4252-a319-5eebc718ab61"
                )),
                owner: Some("ccs-win-125:operator:50212".into()),
                expires_at: Some("2026-11-17T12:47:49.661945900+00:00".into()),
                last_attempt_at: Some("2026-11-17T12:32:49.661938400+00:00".into()),
                last_success_at: Some("2026-11-17T12:32:49.661938400+00:00".into()),
                ..Default::default()
            };
            (20_000 + issue, diagnostics)
        })
        .collect();
    prefs.claim_identities = (0..471u64)
        .map(|issue| crate::scheduler::SchedulerClaimIdentity {
            issue_number: 20_000 + issue,
            claim_id: format!("gwt-queue:{issue}:b47249f5-bb49-4252-a319-5eebc718ab61"),
            owner: "ccs-win-125:operator:50212".into(),
        })
        .collect();
    prefs.merged_issues = (0..52_000).map(|index| 1_000_000 + index).collect();
}

#[cfg(test)]
mod tests {
    use super::*;
    use gwt_core::test_support::{ScopedEnvOverride, ScopedGwtHome};

    #[test]
    fn issue_8530_repair_reports_the_conflicting_fields_and_expected_owner() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, mut session, _) = pm_only_fixture();
        let expected = session.worktree_path.clone();
        let key = gwt_core::paths::project_scope_hash(&root);
        let (other, worktree) = fresh_pm_project("other");
        session.worktree_path = worktree;
        session.repo_hash = Some("aaaaaaaaaaaaaaaa".into());
        session.project_state_root = Some(other);
        let sessions = gwt_core::paths::gwt_sessions_dir();
        session.save(&sessions).unwrap();
        let message = pm_repair_state(&root, &sessions).unwrap().reason.unwrap();
        for field in [
            "worktree_path",
            "repo_hash",
            "project_state_root",
            key.as_str(),
            &normalized_pm_path(&expected).display().to_string(),
        ] {
            assert!(message.contains(field), "{field} missing from {message}");
        }
    }

    #[test]
    fn issue_8530_restart_does_not_clear_a_changed_registration_with_the_same_session_id() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, _, prefs) = pm_only_fixture();
        let path = crate::pm_registry::pm_prefs_path_for_repo_path(&root);
        let mut stale = prefs.registration.clone().unwrap();
        stale.created_at = None;
        let error =
            take_pm_for_restart(&root, &gwt_core::paths::gwt_sessions_dir(), &stale).unwrap_err();
        assert!(
            error.to_string().contains("registration changed"),
            "{error}"
        );
        assert_eq!(
            crate::pm_registry::load_pm_prefs(&path)
                .unwrap()
                .registration,
            prefs.registration
        );
    }

    fn pm_only_fixture() -> (PathBuf, gwt_agent::Session, crate::pm_registry::PmPrefs) {
        let root = gwt_core::paths::gwt_home().join("pm-only-project");
        fs::create_dir_all(&root).unwrap();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let key = gwt_core::paths::project_scope_hash(&root);
        let worktree = crate::pm_registry::pm_worktree_path_for_repo_path(&root);
        fs::create_dir_all(&worktree).unwrap();
        let mut session =
            gwt_agent::Session::new(&worktree, "gwt/pm", gwt_agent::AgentId::ClaudeCode);
        session.repo_hash = Some(key.to_string());
        session.project_state_root = Some(root.clone());
        session.agent_name = Some("Legacy PM".into());
        session.model = Some("historical-model".into());
        session.agent_session_id = Some(uuid::Uuid::new_v4().to_string());
        session.save(&sessions).unwrap();
        let prefs_path = crate::pm_registry::pm_prefs_path_for_repo_path(&root);
        let prefs = crate::pm_registry::PmPrefs {
            registration: Some(crate::pm_registry::PmRegistration {
                session_id: session.id.clone(),
                agent_id: "claude".into(),
                worktree_path: worktree.to_string_lossy().into_owned(),
                created_at: Some(session.created_at.to_rfc3339()),
                consecutive_crashes: 0,
                next_not_before: None,
            }),
            ..Default::default()
        };
        crate::pm_registry::save_pm_prefs(&prefs_path, &prefs).unwrap();
        (root, session, prefs)
    }

    fn measured_machine_budget(budget: usize) {
        let observed_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let path = gwt_core::paths::gwt_home().join("machine-state/agent-capacity.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            path,
            serde_json::to_vec(&serde_json::json!({
                "observed_at": observed_at,
                "expires_at": observed_at + 30,
                "machine_budget": budget,
            }))
            .unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn a_mismatched_pm_keeps_every_project_roster_and_launch_available() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let sessions = gwt_core::paths::gwt_sessions_dir();
        measured_machine_budget(8);
        let (broken, mut session, _) = pm_only_fixture();
        crate::agent_names::read_project_roster(&broken, &sessions).unwrap();
        // The registered PM Session now names another worktree: its project
        // attribution no longer matches (Issue #8533 / #8530).
        session.worktree_path = home.path().join("elsewhere");
        session.save(&sessions).unwrap();
        assert!(ensure_current_pm_identity(&broken, &sessions).is_err());

        crate::agent_names::read_project_roster(&broken, &sessions)
            .expect("the mismatched project still lists its members");
        let other = home.path().join("other-project");
        fs::create_dir_all(&other).unwrap();
        crate::agent_names::read_project_roster(&other, &sessions)
            .expect("another project lists its members");
        crate::agent_names::reserve_project_member(
            &other,
            &sessions,
            "other-launch",
            None,
            None,
            None,
            None,
        )
        .expect("another project still launches");
    }

    #[test]
    fn dedicated_pm_keeps_the_registered_conversation_and_uses_d8_traits_for_new() {
        use crate::agent_names::{TraitReasoningLevel, TraitSpeed};
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, session, owner) = orphaned_current_pm_fixture();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        ensure_current_pm_identity(&root, &sessions).unwrap();
        let source = sessions.join(format!("{}.toml", session.id));
        let original = fs::read(&source).unwrap();
        let key = gwt_core::paths::project_scope_hash(&root);
        let file = crate::pm_registry::pm_prefs_path_for_repo_path(&root);
        let registration = crate::pm_registry::load_pm_prefs(&file)
            .unwrap()
            .registration;
        let mut registry = load().unwrap().unwrap();
        let traits = &mut registry.roster.as_mut().unwrap().members[0].traits;
        traits.speed = Some(TraitSpeed::Fast);
        traits.personality = Some("Review priorities".into());
        save(&registry).unwrap();
        let machine = path().with_file_name("pm-settings.json");
        let mut settings: serde_json::Value =
            serde_json::from_slice(&fs::read(&machine).unwrap()).unwrap();
        settings["adopted_from"] = serde_json::json!(key.as_str());
        settings["settings"]["launch_profile"] =
            serde_json::json!({"agent_id":"claude","reasoning":"low"});
        fs::write(&machine, serde_json::to_vec(&settings).unwrap()).unwrap();

        prepare_agent_storage().unwrap();
        let before = fs::read(path()).unwrap();
        prepare_agent_storage().unwrap();
        assert_eq!(fs::read(path()).unwrap(), before);
        let snapshot = SessionMemberSnapshot::load().unwrap();
        let pm = snapshot.dedicated_pm().unwrap();
        assert_ne!(pm.agent_member_id, owner);
        assert_eq!(pm.traits.speed, Some(TraitSpeed::Fast));
        assert_eq!(pm.traits.reasoning_level, Some(TraitReasoningLevel::Low));
        assert!(crate::pm_registry::load_pm_prefs(&file)
            .unwrap()
            .settings
            .launch_profile
            .unwrap()
            .reasoning
            .is_none());
        assert_eq!(pm.traits.personality.as_deref(), Some("Review priorities"));
        assert_eq!(
            snapshot
                .pm_launch_member(&key, Some((&sessions, &session.id)))
                .unwrap()
                .unwrap()
                .agent_member_id,
            owner
        );
        assert_eq!(
            snapshot.resolve_session(&session).unwrap(),
            Some(owner.clone())
        );
        assert_eq!(
            crate::pm_registry::load_pm_prefs(&file)
                .unwrap()
                .registration,
            registration
        );
        crate::pm_registry::deregister_pm(&file, &session.id).unwrap();
        let prefs = crate::pm_registry::load_pm_prefs(&file).unwrap();
        let profile = prefs
            .settings
            .launch_profile_with_agent_defaults(&root)
            .for_project_manager("claude", Some(&pm.traits));
        let draft = PmLaunchDraft {
            predecessor_session_id: Some(&session.id),
            member_id: Some(&owner),
            profile_revision: &crate::pm_registry::pm_profile_revision(&prefs),
            agent_id: &profile.agent_id,
            model: profile.model.as_deref(),
            reasoning: profile.reasoning.as_deref(),
            codex_speed: gwt_agent::CodexSpeed::Off,
            fast_mode: profile.fast_mode.unwrap_or(false),
        };
        let continuing = reserve_new_pm_member_from_draft(
            &root,
            &sessions,
            &session.worktree_path,
            "continuing",
            &draft,
        )
        .unwrap();
        assert_eq!(continuing.member.agent_member_id, owner);
        assert!(
            reserve_new_pm_member(&root, &sessions, &session.worktree_path, "during-restart")
                .is_err()
        );
        let mut candidate = session.clone();
        candidate.id = uuid::Uuid::new_v4().to_string();
        candidate.agent_name = Some(continuing.member.name.clone());
        candidate.model = profile.model.clone();
        candidate.reasoning_level = profile.reasoning.clone();
        candidate.restore_source_session_id = Some("different".into());
        candidate.save(&sessions).unwrap();
        let bind = |id: &str| {
            bind_prepared_pm_member_session(
                &root,
                &owner,
                "continuing",
                id,
                Some(draft.profile_revision),
            )
        };
        assert!(bind(&candidate.id).is_err());
        candidate.restore_source_session_id = Some(session.id.clone());
        candidate.save(&sessions).unwrap();
        bind(&candidate.id).unwrap();
        assert!(cancel_unspawned_pm_member(
            &root,
            &sessions,
            &owner,
            "continuing",
            Some(&candidate),
            None
        )
        .unwrap());
        let prepared =
            reserve_new_pm_member(&root, &sessions, &session.worktree_path, "dedicated").unwrap();
        assert_eq!(prepared.member.agent_member_id, pm.agent_member_id);
        let registry = load().unwrap().unwrap();
        assert_eq!(
            registry.pm_projects[key.as_str()].member_id.as_ref(),
            Some(&pm.agent_member_id)
        );
        assert!(project_member(&registry, key.as_str(), &owner)
            .unwrap()
            .implementation_eligible());
        assert_eq!(fs::read(source).unwrap(), original);
    }

    #[test]
    fn dedicated_pm_prefers_existing_traits_and_does_not_restore_cleared_reasoning() {
        use crate::agent_names::TraitReasoningLevel;
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, _, _) = orphaned_current_pm_fixture();
        let key = gwt_core::paths::project_scope_hash(&root);
        let mut registry = load().unwrap().unwrap();
        registry.roster.as_mut().unwrap().members[0]
            .traits
            .reasoning_level = Some(TraitReasoningLevel::Max);
        let roster = registry.roster.as_mut().unwrap();
        roster
            .add(&history_path(), Some("claude".into()), Some("Successor"))
            .unwrap();
        let other = roster.members.last_mut().unwrap();
        other.pm_eligible = true;
        registry
            .pm_projects
            .get_mut(key.as_str())
            .unwrap()
            .member_id = Some(other.agent_member_id.clone());
        save(&registry).unwrap();
        let machine = path().with_file_name("pm-settings.json");
        let mut settings: serde_json::Value =
            serde_json::from_slice(&fs::read(&machine).unwrap()).unwrap();
        settings["adopted_from"] = serde_json::json!(key.as_str());
        settings["settings"]["launch_profile"] =
            serde_json::json!({"agent_id":"claude","reasoning":"low"});
        fs::write(&machine, serde_json::to_vec(&settings).unwrap()).unwrap();
        prepare_agent_storage().unwrap();
        let snapshot = SessionMemberSnapshot::load().unwrap();
        assert_eq!(
            snapshot.dedicated_pm().unwrap().traits.reasoning_level,
            Some(TraitReasoningLevel::Max)
        );
        let profile = crate::pm_registry::PmLaunchProfile {
            agent_id: "claude".into(),
            reasoning: Some("low".into()),
            ..Default::default()
        };
        assert_eq!(
            profile
                .for_project_manager("claude", snapshot.dedicated_pm().map(|pm| &pm.traits))
                .reasoning
                .as_deref(),
            Some("high"),
            "what is saved stays saved; gwt chooses the reasoning"
        );
    }

    #[test]
    fn dedicated_pm_preserves_codex_reasoning_and_ignores_bad_designation() {
        use crate::agent_names::TraitReasoningLevel;
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _ = orphaned_current_pm_fixture();
        let machine = path().with_file_name("pm-settings.json");
        let mut settings: serde_json::Value =
            serde_json::from_slice(&fs::read(&machine).unwrap()).unwrap();
        settings["settings"]["launch_profile"] = serde_json::json!({
            "agent_id":"codex", "model":"gpt-6-astra", "reasoning":"minimal"
        });
        fs::write(&machine, serde_json::to_vec(&settings).unwrap()).unwrap();
        let legacy = crate::first_run_setup::path();
        fs::write(&legacy, b"{").unwrap();
        prepare_agent_storage().unwrap();
        assert_eq!(fs::read(legacy).unwrap(), b"{");
        assert_eq!(
            SessionMemberSnapshot::load()
                .unwrap()
                .dedicated_pm()
                .unwrap()
                .traits
                .reasoning_level,
            Some(TraitReasoningLevel::Low)
        );
    }

    #[test]
    fn dedicated_pm_is_available_before_launch_when_setup_was_skipped() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        prepare_agent_storage().unwrap();
        ensure_pm_for_launch().unwrap();
        let pm = SessionMemberSnapshot::load()
            .unwrap()
            .dedicated_pm()
            .unwrap()
            .clone();
        fs::write(unconfirmed_path(), b"").unwrap();
        prepare_agent_storage().unwrap();
        assert!(!unconfirmed_path().exists());
        ensure_pm_for_launch().unwrap();
        let snapshot = SessionMemberSnapshot::load().unwrap();
        assert_eq!(snapshot.registered_members().len(), 5);
        assert_eq!(snapshot.dedicated_pm(), Some(&pm));
    }

    #[test]
    fn policy_only_install_preserves_the_first_board_launch_tool() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, _) = fresh_pm_project("board");
        crate::pm_registry::save_pm_prefs(
            &crate::pm_registry::pm_prefs_path_for_repo_path(&root),
            &crate::pm_registry::PmPrefs {
                settings: crate::pm_registry::PmSettings {
                    auto_start: false,
                    ..Default::default()
                },
                ..Default::default()
            },
        )
        .unwrap();
        prepare_agent_storage().unwrap();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let worker = crate::agent_names::reserve_project_member_for_agent(
            &root, &sessions, "board", None, None, None, None, "claude", None,
        )
        .unwrap();
        assert!(!worker.traits.dedicated_pm);
        assert_eq!(worker.agent_id.as_deref(), Some("claude"));
    }

    #[test]
    fn dedicated_pm_retains_a_name_only_designation_and_skips_clean_installs() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        prepare_agent_storage().unwrap();
        assert!(!path().exists());
        crate::first_run_setup::save_designation(&crate::first_run_setup::PmDesignation {
            member_id: None,
            name: "Aoi".into(),
        })
        .unwrap();
        prepare_agent_storage().unwrap();
        let snapshot = SessionMemberSnapshot::load().unwrap();
        assert_eq!(snapshot.dedicated_pm().unwrap().name, "Aoi");
        assert_eq!(snapshot.registered_members().len(), 5);
    }

    #[test]
    fn pm_repair_only_detaches_here_and_only_registers_at_the_verified_owner() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let (owner, session, prefs) = pm_only_fixture();
        let source = sessions.join(format!("{}.toml", session.id));
        let original = fs::read(&source).unwrap();
        ensure_current_pm_identity(&owner, &sessions).unwrap();
        let owner_file = crate::pm_registry::pm_prefs_path_for_repo_path(&owner);
        let owner_before = fs::read(&owner_file).unwrap();
        let (other, _) = fresh_pm_project("wrong-project");
        let other_file = crate::pm_registry::pm_prefs_path_for_repo_path(&other);
        crate::pm_registry::save_pm_prefs(&other_file, &prefs).unwrap();

        let wrong = pm_repair_state(&other, &sessions).unwrap();
        assert!(wrong.reason.is_some() && wrong.candidates.is_empty());
        assert!(
            repair_pm_registration(&other, &sessions, &wrong.revision, Some(&session.id)).is_err()
        );
        repair_pm_registration(&other, &sessions, &wrong.revision, None).unwrap();
        assert!(crate::pm_registry::load_pm_prefs(&other_file)
            .unwrap()
            .registration
            .is_none());
        assert_eq!(fs::read(&owner_file).unwrap(), owner_before);
        assert!(pm_repair_state(&owner, &sessions).is_err());

        crate::pm_registry::deregister_pm(&owner_file, &session.id).unwrap();
        let vacant = pm_repair_state(&owner, &sessions).unwrap();
        assert_eq!(vacant.candidates.len(), 1);
        assert_eq!(vacant.candidates[0].session_id, session.id);
        repair_pm_registration(&owner, &sessions, &vacant.revision, Some(&session.id)).unwrap();
        assert_eq!(
            crate::pm_registry::load_pm_prefs(&owner_file)
                .unwrap()
                .registration,
            prefs.registration
        );
        assert!(repair_pm_registration(&owner, &sessions, &vacant.revision, None).is_err());
        assert_eq!(fs::read(source).unwrap(), original);
        assert!(!owner_file.with_file_name("pm.json").exists());
        assert!(!path().with_file_name("agent-registry.json").exists());
    }

    #[test]
    fn pm_repair_rechecks_the_selected_conversation_and_clears_foreign_bindings() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let (root, mut session, prefs) = pm_only_fixture();
        ensure_current_pm_identity(&root, &sessions).unwrap();
        let file = crate::pm_registry::pm_prefs_path_for_repo_path(&root);
        crate::pm_registry::deregister_pm(&file, &session.id).unwrap();
        let vacant = pm_repair_state(&root, &sessions).unwrap();
        session.worktree_path = fresh_pm_project("different").1;
        session.save(&sessions).unwrap();
        assert!(
            repair_pm_registration(&root, &sessions, &vacant.revision, Some(&session.id)).is_err()
        );
        crate::pm_registry::save_pm_prefs(&file, &prefs).unwrap();
        let mismatch = pm_repair_state(&root, &sessions).unwrap();
        repair_pm_registration(&root, &sessions, &mismatch.revision, None).unwrap();
        let key = gwt_core::paths::project_scope_hash(&root);
        let registry = load().unwrap().unwrap();
        let member = selected_pm_member(&registry, key.as_str()).unwrap();
        assert!(member.assignment.is_none());
        // Imported names can coincide across projects. The original proof
        // preserves that provenance without granting the foreign Session.
        assert!(registry.pm_projects[key.as_str()]
            .legacy_sessions
            .contains_key(&session.id));
        assert!(SessionMemberSnapshot::load()
            .unwrap()
            .resolve_session(&session)
            .unwrap()
            .is_none());
    }

    #[test]
    fn pm_repair_unlinks_the_missing_session_before_replacement() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let (root, mut session, _) = orphaned_current_pm_fixture();
        ensure_current_pm_identity(&root, &sessions).unwrap();
        fs::remove_file(sessions.join(format!("{}.toml", session.id))).unwrap();
        session.id = uuid::Uuid::new_v4().to_string();
        session.save(&sessions).unwrap();
        let missing = pm_repair_state(&root, &sessions).unwrap();
        repair_pm_registration(&root, &sessions, &missing.revision, None).unwrap();
        let vacant = pm_repair_state(&root, &sessions).unwrap();
        assert_eq!(vacant.candidates[0].session_id, session.id);
        repair_pm_registration(&root, &sessions, &vacant.revision, Some(&session.id)).unwrap();
    }

    #[test]
    fn pm_repair_clears_only_the_reviewed_generation() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let (root, mut session, _) = pm_only_fixture();
        let roster = crate::agent_names::read_project_roster(&root, &sessions).unwrap();
        session.agent_member_id = Some(roster.members[0].agent_member_id.clone());
        session.save(&sessions).unwrap();
        let file = crate::pm_registry::pm_prefs_path_for_repo_path(&root);
        let mut doc: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        doc["registration"] = serde_json::Value::Null;
        doc["pm_review"] =
            serde_json::json!({"session_id":"foreign","reason":"Mismatch","quarantine":"backup"});
        doc["start_block"] = serde_json::json!(crate::pm_registry::PmStartBlock::new(
            crate::pm_registry::PmStartBlockKind::RegistrationReview,
            "Mismatch"
        ));
        fs::write(&file, serde_json::to_vec(&doc).unwrap()).unwrap();
        let stale = pm_repair_state(&root, &sessions).unwrap();
        assert_eq!(stale.reason.as_deref(), Some("Mismatch"));
        doc["pm_review"]["reason"] = serde_json::json!("Updated");
        fs::write(&file, serde_json::to_vec(&doc).unwrap()).unwrap();
        assert!(repair_pm_registration(&root, &sessions, &stale.revision, None).is_err());
        let current = pm_repair_state(&root, &sessions).unwrap();
        repair_pm_registration(&root, &sessions, &current.revision, Some(&session.id)).unwrap();
        let prefs = crate::pm_registry::load_pm_prefs(&file).unwrap();
        assert_eq!(prefs.registration.unwrap().session_id, session.id);
        assert!(prefs.start_block.is_none());
        assert!(crate::pm_registry::pending_pm_review(&file)
            .unwrap()
            .is_none());
    }

    #[test]
    fn pm_only_identity_import_preserves_legacy_bytes_without_a_monitor_source() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, session, _) = pm_only_fixture();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let key = gwt_core::paths::project_scope_hash(&root);
        let worktree = session.worktree_path.clone();
        let prefs_path = crate::pm_registry::pm_prefs_path_for_repo_path(&root);
        let session_path = sessions.join(format!("{}.toml", session.id));
        let session_bytes = fs::read(&session_path).unwrap();
        let pm_prefs = crate::pm_registry::load_pm_prefs(&prefs_path).unwrap();
        let roster = crate::agent_names::read_project_roster(&root, &sessions).unwrap();
        let monitor_path = crate::scheduler_prefs_path_for_repo_path(&root);
        assert!(
            !monitor_path.exists(),
            "PM identity import must not invent a Monitor source"
        );
        assert!(!monitor_path.with_extension("committed.json").exists());
        assert_eq!(roster.schema_version, 3);
        assert_eq!(roster.members.len(), 1);
        let member = &roster.members[0];
        assert_eq!(
            member.origin_session_id.as_deref(),
            Some(session.id.as_str())
        );
        assert_eq!(member.pm_project_key.as_deref(), Some(key.as_str()));
        assert!(member.pm_eligible);
        assert_eq!(roster.implementation_enabled_count(), 0);
        assert_eq!(
            SessionMemberSnapshot::load()
                .unwrap()
                .resolve_session(&session)
                .unwrap(),
            Some(member.agent_member_id.clone())
        );
        assert_eq!(
            crate::agent_names::read_project_roster(&root, &sessions).unwrap(),
            roster
        );
        assert_eq!(fs::read(&session_path).unwrap(), session_bytes);
        assert_eq!(
            crate::pm_registry::load_pm_prefs(&prefs_path).unwrap(),
            pm_prefs
        );
        let core: serde_json::Value = serde_json::from_slice(&fs::read(path()).unwrap()).unwrap();
        assert!(core["standalone"][key.as_str()].is_string());
        assert_eq!(core["pm_projects"], serde_json::json!({}));
        // A prepared NEW may not bind after its independently saved PM profile changes.
        let mut registry = load().unwrap().unwrap();
        let member_id = member.agent_member_id.clone();
        set_project_assignment(&mut registry, key.as_str(), &member_id, None);
        save(&registry).unwrap();
        crate::pm_registry::mutate_pm_prefs(&prefs_path, |prefs| prefs.registration = None)
            .unwrap();
        let prepared =
            reserve_new_pm_member(&root, &sessions, &worktree, "pm-new-attempt").unwrap();
        assert_eq!(prepared.member.agent_member_id, member_id);
        assert_eq!(
            prepared.member.assignment.as_ref().unwrap().role,
            AgentAssignmentRole::Pm
        );
        let mut candidate =
            gwt_agent::Session::new(&worktree, "gwt/pm", gwt_agent::AgentId::ClaudeCode);
        candidate.repo_hash = Some(key.to_string());
        candidate.project_state_root = Some(root.clone());
        candidate.agent_member_id = Some(member_id.clone());
        candidate.agent_name = Some(member.name.clone());
        candidate.save(&sessions).unwrap();
        crate::pm_registry::mutate_pm_prefs(&prefs_path, |prefs| {
            let mut profile = prefs.settings.launch_profile_or_default();
            profile.model = Some("next-new-model".into());
            prefs.settings.launch_profile = Some(profile);
        })
        .unwrap();
        let before = fs::read(path()).unwrap();
        assert!(
            crate::agent_names::bind_project_member_session(
                &root,
                &member_id,
                "pm-new-attempt",
                &candidate.id
            )
            .is_err(),
            "a stale captured PM profile must be rejected before provider handoff"
        );
        assert_eq!(fs::read(path()).unwrap(), before);
        assert!(!monitor_path.exists());
        assert_eq!(fs::read(&session_path).unwrap(), session_bytes);
        candidate.update_status(gwt_agent::AgentStatus::Stopped);
        candidate.save(&sessions).unwrap();
        assert!(cancel_unspawned_pm_member(
            &root,
            &sessions,
            &member_id,
            "pm-new-attempt",
            Some(&candidate),
            None
        )
        .unwrap());
        let fresh = reserve_new_pm_member(&root, &sessions, &worktree, "fresh-pm-attempt").unwrap();
        assert_eq!(fresh.member.agent_member_id, member_id);
        assert_eq!(fresh.profile.model.as_deref(), Some("fable"));
        let before = fs::read(path()).unwrap();
        assert!(!cancel_unspawned_pm_member(
            &root,
            &sessions,
            &member_id,
            "pm-new-attempt",
            Some(&candidate),
            None
        )
        .unwrap());
        assert_eq!(
            fs::read(path()).unwrap(),
            before,
            "an old cancellation must retain the fresh reservation"
        );
        assert!(cancel_unspawned_pm_member(
            &root,
            &sessions,
            &member_id,
            "fresh-pm-attempt",
            None,
            None
        )
        .unwrap());
        assert_eq!(fs::read(&session_path).unwrap(), session_bytes);
        // A provider-only saved row is not an explicit person pin.
        let (source_root, source_path, _) = source();
        ensure_active_for_project(&source_root).unwrap();
        let source_key = source_key(&source_path).unwrap();
        let registry = load().unwrap().unwrap();
        let target = registry.sources[&source_key]
            .aliases
            .values()
            .next()
            .unwrap()
            .clone();
        let eligible = crate::agent_names::mutate_project_roster(
            &root,
            &sessions,
            AgentRosterAction::SetPmEligibility {
                member_id: target.clone(),
                eligible: true,
            },
            Some(registry.roster.as_ref().unwrap().revision),
        )
        .unwrap();
        let write_candidate = |registry: &mut Registry, profile: SchedulerLaunchProfile| {
            let mut prefs = decode(Some(&registry.sources[&source_key].after_json)).unwrap();
            prefs.set_launch_profile_pool(vec![profile]);
            let before = registry.sources[&source_key].clone();
            let next = source_from(
                registry,
                &source_key,
                &prefs,
                Some(&before.after_json),
                before.aliases.clone(),
            )
            .unwrap();
            registry.sources.insert(source_key.clone(), next);
            registry.revision += 1;
            save(registry).unwrap();
            publish(&registry.sources[&source_key], &source_path).unwrap();
        };
        let provider_only: SchedulerLaunchProfile =
            serde_json::from_value(serde_json::json!({"agent_id":"codex"})).unwrap();
        write_candidate(&mut load().unwrap().unwrap(), provider_only.clone());
        let selected = crate::agent_names::mutate_project_roster(
            &root,
            &sessions,
            AgentRosterAction::SelectPm { member_id: target },
            Some(eligible.revision),
        )
        .expect("provider-only input must not become an inferred person pin");
        let added = crate::agent_names::mutate_project_roster(
            &root,
            &sessions,
            AgentRosterAction::Add {
                model: Some("pm-only-registration-model".into()),
                reasoning: Some("high".into()),
                agent_id: Some("codex".into()),
                name: Some("Pinned candidate".into()),
                pm_eligible: true,
            },
            Some(selected.revision),
        )
        .unwrap();
        let pinned = added.members.last().unwrap().agent_member_id.clone();
        let core = SessionMemberSnapshot::load()
            .unwrap()
            .implementation_core(&pinned)
            .unwrap()
            .0;
        assert_eq!(core.model.as_deref(), Some("pm-only-registration-model"));
        assert_eq!(core.reasoning.as_deref(), Some("high"));
        assert!(!monitor_path.exists());
        let mut explicit = provider_only;
        explicit.agent_member_id = Some(pinned.clone());
        write_candidate(&mut load().unwrap().unwrap(), explicit);
        let before = fs::read(path()).unwrap();
        let source_before = fs::read(&source_path).unwrap();
        crate::agent_names::mutate_project_roster(
            &root,
            &sessions,
            AgentRosterAction::SelectPm {
                member_id: pinned.clone(),
            },
            Some(added.revision),
        )
        .expect("a candidate in another project does not exclude this project's PM");
        assert_ne!(fs::read(path()).unwrap(), before);
        assert_eq!(
            selected_pm_member(&load().unwrap().unwrap(), key.as_str())
                .unwrap()
                .agent_member_id,
            pinned
        );
        assert_eq!(fs::read(&source_path).unwrap(), source_before);
        assert!(!monitor_path.exists());
    }

    #[test]
    fn pm_fresh_owner_draft_reuses_only_its_exact_unpublished_bootstrap_reservation() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let root = home.path().join("fresh-pm");
        fs::create_dir_all(&root).unwrap();
        let worktree = crate::pm_registry::pm_worktree_path_for_repo_path(&root);
        fs::create_dir_all(&worktree).unwrap();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        fs::create_dir_all(&sessions).unwrap();
        let prefs = crate::pm_registry::load_pm_prefs(
            &crate::pm_registry::pm_prefs_path_for_repo_path(&root),
        )
        .unwrap();
        let revision = crate::pm_registry::pm_profile_revision(&prefs);
        let draft = PmLaunchDraft {
            predecessor_session_id: None,
            member_id: None,
            profile_revision: &revision,
            agent_id: "claude",
            model: Some("fable"),
            reasoning: Some("high"),
            codex_speed: gwt_agent::CodexSpeed::Off,
            fast_mode: false,
        };
        for stale in [
            PmLaunchDraft {
                codex_speed: gwt_agent::CodexSpeed::Fast,
                ..draft
            },
            PmLaunchDraft {
                fast_mode: true,
                ..draft
            },
        ] {
            assert!(
                reserve_new_pm_member_from_draft(
                    &root,
                    &sessions,
                    &worktree,
                    "stale-speed",
                    &stale
                )
                .is_err(),
                "PM speed and Fast Mode must be fenced before reserving a member"
            );
        }
        let first = reserve_new_pm_member_from_draft(
            &root,
            &sessions,
            &worktree,
            "bootstrap-attempt",
            &draft,
        )
        .unwrap();
        let before = fs::read(path()).unwrap();
        let replay = reserve_new_pm_member_from_draft(
            &root,
            &sessions,
            &worktree,
            "bootstrap-attempt",
            &draft,
        )
        .expect("the same exact unpublished bootstrap attempt is idempotent");
        assert_eq!(replay.member, first.member);
        assert_eq!(fs::read(path()).unwrap(), before);
        let registry = load().unwrap().unwrap();
        let roster = project_roster(
            &registry,
            gwt_core::paths::project_scope_hash(&root).as_str(),
        )
        .unwrap();
        assert_eq!(roster.members.len(), 1);
        assert_eq!(roster.implementation_enabled_count(), 0);
        assert!(gwt_agent::session_ledger::load_sessions_shared(&sessions)
            .unwrap()
            .is_empty());
        assert!(!crate::scheduler_prefs_path_for_repo_path(&root).exists());
        assert!(reserve_new_pm_member_from_draft(
            &root,
            &sessions,
            &worktree,
            "other-attempt",
            &draft
        )
        .is_err());
        assert_eq!(fs::read(path()).unwrap(), before);
        let added = crate::agent_names::mutate_project_roster(
            &root,
            &sessions,
            AgentRosterAction::Add {
                model: None,
                reasoning: None,
                agent_id: Some("codex".into()),
                name: Some("Successor".into()),
                pm_eligible: true,
            },
            Some(roster.revision),
        )
        .unwrap();
        let successor = added.members.last().unwrap().agent_member_id.clone();
        crate::agent_names::mutate_project_roster(
            &root,
            &sessions,
            AgentRosterAction::SelectPm {
                member_id: successor,
            },
            Some(added.revision),
        )
        .unwrap();
        let changed = fs::read(path()).unwrap();
        assert!(reserve_new_pm_member_from_draft(
            &root,
            &sessions,
            &worktree,
            "bootstrap-attempt",
            &draft
        )
        .is_err());
        assert_eq!(fs::read(path()).unwrap(), changed);
        assert_eq!(
            project_assignment(
                &load().unwrap().unwrap(),
                gwt_core::paths::project_scope_hash(&root).as_str(),
                &first.member.agent_member_id
            )
            .cloned(),
            first.member.assignment
        );
        let defaults_root = home.path().join("pm-with-agent-defaults");
        fs::create_dir_all(&defaults_root).unwrap();
        crate::try_mutate_scheduler_prefs(
            &crate::scheduler_prefs_path_for_repo_path(&defaults_root),
            |prefs| {
                prefs.set_launch_profile_pool(vec![serde_json::from_value(serde_json::json!({
                    "agent_id":"codex", "model":"gpt-6-astra", "reasoning":"high", "codex_speed":"ultrafast"
                })).unwrap()]);
                Ok(())
            },
        ).unwrap();
        let pm_path = crate::pm_registry::pm_prefs_path_for_repo_path(&defaults_root);
        let mut prefs = crate::pm_registry::load_pm_prefs(&pm_path).unwrap();
        prefs.settings.launch_profile = Some(crate::pm_registry::PmLaunchProfile {
            agent_id: "codex".into(),
            ..Default::default()
        });
        crate::pm_registry::mutate_pm_prefs(&pm_path, |current| {
            current
                .settings
                .launch_profile
                .clone_from(&prefs.settings.launch_profile);
        })
        .unwrap();
        let revision = crate::pm_registry::pm_profile_revision(&prefs);
        let configured = SessionMemberSnapshot::load()
            .unwrap()
            .configured_pm_member(&gwt_core::paths::project_scope_hash(&defaults_root))
            .unwrap();
        let effective = prefs
            .settings
            .launch_profile_with_agent_defaults(&defaults_root);
        assert_eq!(effective.model.as_deref(), Some("gpt-6-astra"));
        assert_eq!(
            effective.codex_speed,
            Some(gwt_agent::CodexSpeed::Ultrafast)
        );
        measured_machine_budget(2);
        let inherited = reserve_new_pm_member_from_draft(
            &defaults_root,
            &sessions,
            &crate::pm_registry::pm_worktree_path_for_repo_path(&defaults_root),
            "inherited-defaults",
            &PmLaunchDraft {
                predecessor_session_id: None,
                member_id: configured
                    .as_ref()
                    .map(|member| member.agent_member_id.as_str()),
                profile_revision: &revision,
                agent_id: "codex",
                model: Some("gpt-6.3-astra"),
                reasoning: Some("high"),
                codex_speed: gwt_agent::CodexSpeed::Ultrafast,
                fast_mode: false,
            },
        )
        .expect("owner admission must resolve the same inherited defaults as its NEW draft");
        assert_eq!(inherited.profile.model.as_deref(), Some("gpt-6.3-astra"));
        assert_eq!(
            inherited.profile.codex_speed,
            Some(gwt_agent::CodexSpeed::Ultrafast)
        );
        // Issue #7647 AC-1: the Project Manager's own speed wins over its
        // launch profile. Its reasoning is gwt's (Issue #9052).
        let traits = crate::agent_names::AgentTraits {
            reasoning_level: Some(crate::agent_names::TraitReasoningLevel::Low),
            speed: Some(crate::agent_names::TraitSpeed::Normal),
            personality: None,
            ..Default::default()
        };
        crate::agent_names::mutate_project_roster(
            &defaults_root,
            &sessions,
            crate::agent_names::AgentRosterAction::SetTraits {
                member_id: inherited.member.agent_member_id.clone(),
                traits: traits.clone(),
            },
            Some(
                crate::agent_names::read_project_roster(&defaults_root, &sessions)
                    .unwrap()
                    .revision,
            ),
        )
        .unwrap();
        let with_traits = effective
            .clone()
            .for_project_manager("codex", Some(&traits));
        assert_eq!(with_traits.reasoning.as_deref(), Some("high"));
        assert_eq!(with_traits.codex_speed, Some(gwt_agent::CodexSpeed::Off));
        // It works at Level 3 whatever model is saved, and it starts even when
        // its tool lists no such model.
        let model_on = |tool: &str| {
            let profile = effective.clone().for_project_manager(tool, Some(&traits));
            assert_eq!(profile.agent_id, tool);
            profile.model
        };
        assert_eq!(model_on("codex").as_deref(), Some("gpt-6.3-astra"));
        assert_eq!(model_on("claude").as_deref(), Some("fable"));
        let catalog = home.path().join("models_cache.json");
        fs::write(
            &catalog,
            r#"{"models":[{"slug":"gpt-8-sol","visibility":"list"}]}"#,
        )
        .unwrap();
        let listed = crate::launch_wizard::codex_models::test_override::set(catalog);
        assert_eq!(model_on("codex"), None);
        drop(listed);
        let draft = |codex_speed| PmLaunchDraft {
            predecessor_session_id: None,
            member_id: Some(inherited.member.agent_member_id.as_str()),
            profile_revision: &revision,
            agent_id: "codex",
            model: Some("gpt-6.3-astra"),
            reasoning: Some("high"),
            codex_speed,
            fast_mode: false,
        };
        let reserve = |draft: &PmLaunchDraft<'_>| {
            reserve_new_pm_member_from_draft(
                &defaults_root,
                &sessions,
                &crate::pm_registry::pm_worktree_path_for_repo_path(&defaults_root),
                "inherited-defaults",
                draft,
            )
        };
        assert!(
            reserve(&draft(gwt_agent::CodexSpeed::Ultrafast)).is_err(),
            "a draft prepared before the traits is refused"
        );
        let prepared = reserve(&draft(gwt_agent::CodexSpeed::Off))
            .expect("the draft prepared with the traits is admitted");
        assert_eq!(prepared.profile, with_traits);
    }

    #[test]
    fn reservations_are_not_capped_outside_machine_admission() {
        // Owner decision (c) on Issue #8551: the machine limit applies only to
        // Monitor launches, through machine admission. A PM, a manual launch or
        // a restore reserves its member even when the budget is full.
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let a = home.path().join("a");
        let b = home.path().join("b");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        crate::agent_names::read_project_roster(&b, &sessions).unwrap();
        crate::machine_agent_settings::set(
            Some(1),
            crate::scheduler::SchedulerMaxActiveChangeSource::JsonOperation,
            "2026-11-10T00:00:00Z",
        )
        .unwrap();
        measured_machine_budget(0);
        reserve_new_pm_member(
            &a,
            &sessions,
            &crate::pm_registry::pm_worktree_path_for_repo_path(&a),
            "pm-over-budget",
        )
        .expect("a PM is not capped by the machine budget");
        for reservation in ["manual-first", "manual-over-limit"] {
            crate::agent_names::reserve_project_member(
                &b,
                &sessions,
                reservation,
                None,
                None,
                None,
                None,
            )
            .expect("a manual launch is not capped by the Manual limit");
        }
    }

    #[test]
    fn pm_restore_retains_original_member_profile_and_prior_absence_on_cancel() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, source, mut prefs) = pm_only_fixture();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let pm_path = crate::pm_registry::pm_prefs_path_for_repo_path(&root);
        let original = crate::agent_names::read_project_roster(&root, &sessions).unwrap();
        let old_id = original.members[0].agent_member_id.clone();
        let added = crate::agent_names::mutate_project_roster(
            &root,
            &sessions,
            AgentRosterAction::Add {
                model: None,
                reasoning: None,
                agent_id: Some("codex".into()),
                name: Some("Successor".into()),
                pm_eligible: true,
            },
            Some(original.revision),
        )
        .unwrap();
        let successor = added.members.last().unwrap().agent_member_id.clone();
        crate::agent_names::mutate_project_roster(
            &root,
            &sessions,
            AgentRosterAction::SelectPm {
                member_id: successor.clone(),
            },
            Some(added.revision),
        )
        .unwrap();
        // A completed crash reap can retain registration/backoff with no assignment.
        let mut registry = load().unwrap().unwrap();
        set_project_assignment(
            &mut registry,
            gwt_core::paths::project_scope_hash(&root).as_str(),
            &old_id,
            None,
        );
        save(&registry).unwrap();
        prefs.settings.launch_profile = Some(crate::pm_registry::PmLaunchProfile {
            agent_id: "codex".into(),
            model: Some("configured-successor-model".into()),
            reasoning: None,
            version: None,
            codex_speed: None,
            fast_mode: None,
        });
        crate::pm_registry::mutate_pm_prefs(&pm_path, |current| {
            current
                .settings
                .launch_profile
                .clone_from(&prefs.settings.launch_profile);
        })
        .unwrap();
        let old_bytes = fs::read(sessions.join(format!("{}.toml", source.id))).unwrap();
        let profile_before = crate::pm_registry::load_pm_prefs(&pm_path).unwrap();
        let restored =
            reserve_resume_pm_member(&root, &sessions, &source, "restore-pm-attempt", false)
                .unwrap();
        assert_eq!(restored.member.agent_member_id, old_id);
        assert!(restored.prior_assignment.is_none());
        measured_machine_budget(0);
        assert_eq!(
            reserve_resume_pm_member(&root, &sessions, &source, "restore-pm-attempt", false)
                .unwrap()
                .member,
            restored.member,
            "same-slot PM Resume remains replayable after capacity changes",
        );
        assert_eq!(restored.profile.agent_id, "claude");
        assert_eq!(restored.profile.model, source.model);
        assert_eq!(
            restored
                .member
                .assignment
                .as_ref()
                .unwrap()
                .session_id
                .as_deref(),
            Some(source.id.as_str())
        );
        let mut config = crate::session_launch::launch_config_from_persisted_session(&source);
        config
            .env_vars
            .insert("GWT_AGENT_MEMBER_ID".into(), old_id.clone());
        config
            .env_vars
            .insert("GWT_AGENT_NAME".into(), restored.member.name.clone());
        let mut candidate =
            crate::session_launch::initialize_launch_session(&source.worktree_path, &root, &config);
        assert_ne!(candidate.id, source.id);
        assert_eq!(
            candidate.restore_source_session_id.as_deref(),
            Some(source.id.as_str())
        );
        candidate.save(&sessions).unwrap();
        crate::agent_names::bind_project_member_session(
            &root,
            &old_id,
            "restore-pm-attempt",
            &candidate.id,
        )
        .unwrap();
        candidate.update_status(gwt_agent::AgentStatus::Stopped);
        candidate.save(&sessions).unwrap();
        assert!(cancel_unspawned_pm_member(
            &root,
            &sessions,
            &old_id,
            "restore-pm-attempt",
            Some(&candidate),
            Some((&source, None))
        )
        .unwrap());
        let after = load().unwrap().unwrap();
        assert!(project_assignment(
            &after,
            gwt_core::paths::project_scope_hash(&root).as_str(),
            &old_id
        )
        .is_none());
        assert_eq!(
            selected_pm_member(&after, gwt_core::paths::project_scope_hash(&root).as_str())
                .unwrap()
                .agent_member_id,
            successor
        );
        assert_eq!(
            fs::read(sessions.join(format!("{}.toml", source.id))).unwrap(),
            old_bytes
        );
        assert_eq!(
            crate::pm_registry::load_pm_prefs(&pm_path).unwrap(),
            profile_before
        );
        let before = fs::read(path()).unwrap();
        let runtime = gwt_agent::runtime_state_path(&sessions, &source.id);
        fs::create_dir_all(runtime.parent().unwrap()).unwrap();
        fs::write(runtime, "unknown runtime").unwrap();
        assert!(
            reserve_resume_pm_member(&root, &sessions, &source, "unknown-restore", false).is_err()
        );
        assert_eq!(fs::read(path()).unwrap(), before);

        // An enrolled PM launch must not migrate unrelated projects again.
        fs::remove_file(gwt_agent::runtime_state_path(&sessions, &source.id)).unwrap();
        ensure_active_for_project(&root).unwrap();
        let unrelated = gwt_core::paths::gwt_home().join("unrelated-migration-project");
        fs::create_dir_all(&unrelated).unwrap();
        let unrelated_prefs = crate::scheduler_prefs_path_for_repo_path(&unrelated);
        fs::create_dir_all(unrelated_prefs.parent().unwrap()).unwrap();
        fs::write(&unrelated_prefs, b"{").unwrap();
        assert!(ensure_current_pm_identity(&root, &sessions).unwrap());
        let registry_bytes = fs::read(path()).unwrap();
        let refusal = reserve_new_pm_member(
            &root,
            &sessions,
            &source.worktree_path,
            "registered-pm-refusal",
        )
        .err()
        .expect("an existing PM must use its saved conversation");
        assert!(refusal
            .to_string()
            .contains("Resume the registered PM conversation before starting a new PM"));
        assert_eq!(fs::read(path()).unwrap(), registry_bytes);
        assert_eq!(fs::read(&unrelated_prefs).unwrap(), b"{");
        assert!(!unrelated_prefs.with_extension("committed.json").exists());
    }

    fn source() -> (PathBuf, PathBuf, String) {
        let root = gwt_core::paths::gwt_home().join("repo");
        fs::create_dir_all(&root).unwrap();
        let path = crate::scheduler_prefs_path_for_repo_path(&root);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut prefs = serde_json::to_value(SchedulerPrefs::default()).unwrap();
        prefs["agent_roster"] = serde_json::json!({"schema_version":1,"revision":1,"members":[{
            "agent_member_id":"a4263a32-14e9-4bb0-ab78-ec3d4816e811", "agent_id":"codex",
            "name":"Cedar", "enabled":true, "created_at":"2026-10-01T00:00:00Z"
        }]});
        let raw = serde_json::to_string_pretty(&prefs).unwrap();
        fs::write(&path, &raw).unwrap();
        fs::write(path.with_extension("committed.json"), &raw).unwrap();
        (root, path, raw)
    }

    #[test]
    fn legacy_resting_member_can_reserve_work_after_registry_import() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, prefs_path, raw) = source();
        let mut legacy: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let mut primary = SchedulerLaunchProfile::for_tool("codex");
        primary.agent_member_id = Some("a4263a32-14e9-4bb0-ab78-ec3d4816e811".into());
        legacy["launch_profile"] = serde_json::to_value(primary).unwrap();
        legacy["agent_roster"]["members"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "agent_member_id": "b4263a32-14e9-4bb0-ab78-ec3d4816e811",
                "agent_id": "codex",
                "name": "Aspen",
                "enabled": false,
                "created_at": "2026-10-01T00:00:00Z"
            }));
        let raw = serde_json::to_vec(&legacy).unwrap();
        fs::write(&prefs_path, &raw).unwrap();
        fs::write(prefs_path.with_extension("committed.json"), &raw).unwrap();

        let sessions = gwt_core::paths::gwt_sessions_dir();
        let roster = crate::agent_names::read_project_roster(&root, &sessions).unwrap();
        assert_eq!(roster.members.len(), 2);
        let aspen = &roster.members[1];
        assert_eq!(aspen.name, "Aspen");
        let prefs = crate::load_scheduler_prefs(&prefs_path).unwrap();
        assert_eq!(prefs.launch_profile_pool().len(), 1);
        assert!(prefs
            .registered_launch_profiles_for_issue(42)
            .iter()
            .any(|profile| profile.agent_member_id.as_deref() == Some(&aspen.agent_member_id)));
        let member = crate::agent_names::reserve_project_member_for_agent(
            &root,
            &sessions,
            "legacy-resting-member",
            Some(42),
            None,
            None,
            None,
            "codex",
            Some(&aspen.agent_member_id),
        )
        .unwrap();
        assert_eq!(member.agent_member_id, aspen.agent_member_id);
        let core: serde_json::Value = serde_json::from_slice(&fs::read(path()).unwrap()).unwrap();
        assert!(core["roster"]["members"][1].get("enabled").is_none());
    }

    #[test]
    fn legacy_single_assignment_migrates_without_changing_its_project_or_aliases() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, prefs_path, _) = source();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let member = crate::agent_names::reserve_project_member(
            &root,
            &sessions,
            "legacy-slot",
            Some(42),
            None,
            None,
            None,
        )
        .unwrap();
        let key = gwt_core::paths::project_scope_hash(&root);
        let before = load().unwrap().unwrap();
        let mut legacy = serde_json::to_value(&before).unwrap();
        // The old single-file format included superseded mirror bytes.
        for source in legacy["sources"].as_object_mut().unwrap().values_mut() {
            source["before_sha256"] = serde_json::json!(raw_hash(None));
            source["floor_before_sha256"] = serde_json::json!(raw_hash(None));
        }
        legacy["schema_version"] = serde_json::json!(2);
        legacy
            .as_object_mut()
            .unwrap()
            .remove("project_assignments");
        let row = legacy["roster"]["members"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|row| row["agent_member_id"] == member.agent_member_id)
            .unwrap();
        row["assignment"] = serde_json::to_value(&member.assignment).unwrap();
        let bytes = serde_json::to_vec(&legacy).unwrap();
        fs::write(path(), &bytes).unwrap();
        let snapshot = SessionMemberSnapshot::load().unwrap();
        assert_eq!(
            snapshot
                .assignments_for_member(&member.agent_member_id)
                .unwrap(),
            vec![member.assignment.clone().unwrap()]
        );
        assert_eq!(
            snapshot
                .project_snapshot(&key)
                .unwrap()
                .agent_roster
                .unwrap()
                .members[0]
                .assignment,
            member.assignment
        );
        assert_eq!(
            fs::read(path()).unwrap(),
            bytes,
            "read-only migration does not rewrite durable state"
        );
        crate::try_mutate_scheduler_prefs(&prefs_path, |prefs| {
            prefs.priority_order = vec![42];
            Ok(())
        })
        .unwrap();
        let saved = load().unwrap().unwrap();
        assert_eq!(saved.schema_version, 3);
        assert!(saved
            .roster
            .as_ref()
            .unwrap()
            .members
            .iter()
            .all(|member| member.assignment.is_none() && member.pm_project_key.is_none()));
        assert_eq!(saved.project_assignments, before.project_assignments);
        assert_eq!(
            saved.sources[key.as_str()].aliases,
            before.sources[key.as_str()].aliases
        );
    }

    #[test]
    fn member_tuning_preserves_candidates_other_cores_and_immutable_refusals() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, mirror, _) = source();
        ensure_active_for_project(&root).unwrap();
        let mut registry = load().unwrap().unwrap();
        let target = registry.roster.as_ref().unwrap().members[0]
            .agent_member_id
            .clone();
        let mut other = registry.roster.as_ref().unwrap().members[0].clone();
        other.agent_member_id = uuid::Uuid::new_v4().to_string();
        other.name = "Another member".into();
        other.assignment = Some(serde_json::from_value(serde_json::json!({
            "reservation_id":"retained-dead","session_id":"dead-session","issue_number":null,"spec_number":null,
            "delivery_id":null,"project_key":gwt_core::paths::project_scope_hash(&root).to_string(),"host_id":"unreachable-host","host_pid":0,"host_started_at":null
        })).unwrap());
        let other_assignment = other.assignment.take();
        registry
            .roster
            .as_mut()
            .unwrap()
            .members
            .push(other.clone());
        set_project_assignment(
            &mut registry,
            gwt_core::paths::project_scope_hash(&root).as_str(),
            &other.agent_member_id,
            other_assignment,
        );
        let core = registry.profiles.get_mut(&target).unwrap();
        core.version = Some("kept-version".into());
        core.fast_mode = true;
        let request = crate::agent_names::MemberTuning {
            member_id: target.clone(),
            model: Some("  private-model  ".into()),
            reasoning: Some("high".into()),
            expected_core_revision: implementation_core_revision(&target, core),
            agent_id: None,
            runtime_target: None,
        };
        registry.profiles.insert(
            other.agent_member_id.clone(),
            AgentProfileCore {
                agent_id: "codex".into(),
                model: Some("newer-other-core".into()),
                reasoning: None,
                version: None,
                fast_mode: false,
                codex_speed: gwt_agent::CodexSpeed::Off,
                runtime_target: None,
                retired_permissions: RetiredPermissions,
            },
        );
        save(&registry).unwrap();
        crate::try_mutate_scheduler_prefs(&mirror, |prefs| {
            prefs.set_launch_profile_pool(vec![serde_json::from_value(serde_json::json!({
                "agent_id":"codex", "agent_member_id":other.agent_member_id,
                "model":"newer-other-core"
            }))
            .unwrap()]);
            Ok(())
        })
        .unwrap();
        let before = load().unwrap().unwrap();
        let old_core_json = serde_json::to_value(before.profiles.get(&target).unwrap()).unwrap();
        assert!(old_core_json.get("runtime_target").is_none());
        assert!(old_core_json.get("skip_permissions").is_none());
        let mirror_bytes = fs::read(&mirror).unwrap();
        let floor_bytes = fs::read(mirror.with_extension("committed.json")).unwrap();
        // agent-tool-configuration AC-003: the member works in a pane meanwhile.
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let mut session = gwt_agent::Session::new(&root, "work", gwt_agent::AgentId::Codex);
        session.status = gwt_agent::AgentStatus::Running;
        session.save(&sessions).unwrap();
        let sidecar = gwt_agent::session::runtime_state_path_for_pid(
            &sessions,
            std::process::id(),
            &session.id,
        );
        gwt_agent::SessionRuntimeState::new(gwt_agent::AgentStatus::Running)
            .save(&sidecar)
            .unwrap();
        let running = || {
            let session = fs::read(sessions.join(format!("{}.toml", session.id))).unwrap();
            (session, fs::read(&sidecar).unwrap())
        };
        let running_before = running();
        let outcome = set_member_tuning(&request);
        assert!(outcome.error.is_none(), "{:?}", outcome.error);
        assert!(
            running() == running_before,
            "new values are for the next start"
        );
        let snapshot = outcome.snapshot.unwrap();
        let prefs = snapshot
            .project_snapshot(&gwt_core::paths::project_scope_hash(&root))
            .unwrap();
        assert_eq!(prefs.launch_profile_pool().len(), 1);
        assert_eq!(prefs.launch_profile_pool()[0].agent_member_id.as_deref(), Some(other.agent_member_id.as_str()), "a concurrently added candidate is retained and the unselected target is never inserted");
        let after = load().unwrap().unwrap();
        let mut expected = before.clone();
        expected.revision += 1;
        expected.roster.as_mut().unwrap().revision += 1;
        expected.profiles.get_mut(&target).unwrap().model = Some("private-model".into());
        expected.profiles.get_mut(&target).unwrap().reasoning = Some("high".into());
        assert_eq!(after, expected);
        assert_eq!(fs::read(&mirror).unwrap(), mirror_bytes);
        assert_eq!(
            fs::read(mirror.with_extension("committed.json")).unwrap(),
            floor_bytes
        );
        let extended: crate::agent_names::MemberTuning = serde_json::from_value(serde_json::json!({
            "member_id": target, "model": null, "reasoning": null, "agent_id": "claude",
            "runtime_target": "Docker",
            "expected_core_revision": implementation_core_revision(&target, after.profiles.get(&target).unwrap())
        })).expect("new execution settings use the same tuning request");
        assert!(set_member_tuning(&extended).error.is_none());
        let edited = load().unwrap().unwrap();
        let core = serde_json::to_value(edited.profiles.get(&target).unwrap()).unwrap();
        assert_eq!(core["agent_id"], "claude");
        assert_eq!(core["runtime_target"], "Docker");
        assert_eq!(core["version"], serde_json::Value::Null);
        assert_eq!(core["fast_mode"], false);
        assert_eq!(edited.project_assignments, after.project_assignments);
        assert!(
            running() == running_before,
            "another tool is for the next start"
        );
        assert_eq!(
            edited.profiles.get(&other.agent_member_id),
            after.profiles.get(&other.agent_member_id)
        );
        assert_eq!(fs::read(&mirror).unwrap(), mirror_bytes);
        let edited_snapshot = SessionMemberSnapshot::load().unwrap();
        let projected = edited_snapshot
            .project_snapshot(&gwt_core::paths::project_scope_hash(&root))
            .unwrap();
        assert_eq!(projected.launch_profile_pool().len(), 1);
        let resolved = member_profile(&projected, &target).unwrap();
        assert_eq!(resolved.agent_id, "claude");
        assert_eq!(
            resolved.runtime_target,
            gwt_agent::LaunchRuntimeTarget::Docker
        );
        let retained: crate::agent_names::MemberTuning =
            serde_json::from_value(serde_json::json!({
                "member_id": target, "model": "changed-model", "reasoning": null,
                "expected_core_revision": edited_snapshot.implementation_core(&target).unwrap().1
            }))
            .unwrap();
        assert!(set_member_tuning(&retained).error.is_none());
        let retained_snapshot = SessionMemberSnapshot::load().unwrap();
        let retained_core = retained_snapshot.implementation_core(&target).unwrap().0;
        assert_eq!(
            retained_core.runtime_target,
            Some(gwt_agent::LaunchRuntimeTarget::Docker)
        );
        let carried = AgentProfileCore::from_profile(&SchedulerLaunchProfile::from(
            &gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::ClaudeCode).build(),
        ))
        .retaining_overrides(Some(&retained_core));
        assert_eq!(carried.runtime_target, retained_core.runtime_target);
        let reset: crate::agent_names::MemberTuning = serde_json::from_value(serde_json::json!({
            "member_id": target, "model": null, "reasoning": null,
            "runtime_target": null,
            "expected_core_revision": retained_snapshot.implementation_core(&target).unwrap().1
        }))
        .unwrap();
        assert!(set_member_tuning(&reset).error.is_none());
        let reset_core = SessionMemberSnapshot::load()
            .unwrap()
            .implementation_core(&target)
            .unwrap()
            .0;
        assert!(reset_core.runtime_target.is_none());
        assert!(serde_json::to_value(&reset_core)
            .unwrap()
            .get("runtime_target")
            .is_none());
        // Issue #4777, FR-042: permissions are not an agent's setting. A value an
        // earlier version saved still loads, but is neither used nor written.
        assert!(
            serde_json::from_value::<crate::agent_names::MemberTuning>(serde_json::json!({
                "member_id": target, "model": null, "reasoning": null,
                "skip_permissions": true, "expected_core_revision": "any"
            }))
            .is_err()
        );
        for saved in [true, false] {
            let mut file: serde_json::Value =
                serde_json::from_slice(&fs::read(path()).unwrap()).unwrap();
            file["profiles"][&target]["skip_permissions"] = serde_json::json!(saved);
            fs::write(path(), serde_json::to_vec_pretty(&file).unwrap()).unwrap();
            let snapshot = SessionMemberSnapshot::load().unwrap();
            let (core, revision) = snapshot.implementation_core(&target).unwrap();
            assert_eq!(revision, implementation_core_revision(&target, &reset_core));
            let mut profile = resolved.clone();
            profile.skip_permissions = !saved;
            core.apply(&mut profile);
            assert_eq!(profile.skip_permissions, !saved);
            let edit: crate::agent_names::MemberTuning =
                serde_json::from_value(serde_json::json!({
                    "member_id": target, "model": format!("model-{saved}"), "reasoning": null,
                    "expected_core_revision": revision
                }))
                .unwrap();
            assert!(set_member_tuning(&edit).error.is_none());
            let file: serde_json::Value =
                serde_json::from_slice(&fs::read(path()).unwrap()).unwrap();
            let written = &file["profiles"][&target];
            assert_eq!(written["model"], format!("model-{saved}"));
            assert!(written.get("skip_permissions").is_none());
            let undo: crate::agent_names::MemberTuning =
                serde_json::from_value(serde_json::json!({
                    "member_id": target, "model": null, "reasoning": null,
                    "expected_core_revision": SessionMemberSnapshot::load()
                        .unwrap().implementation_core(&target).unwrap().1
                }))
                .unwrap();
            assert!(set_member_tuning(&undo).error.is_none());
        }
        // Keep the original invalid/stale regression based on the pre-extension state.
        save(&after).unwrap();
        let bytes = fs::read(path()).unwrap();
        let stale = set_member_tuning(&request);
        assert!(stale.error.unwrap().contains("changed elsewhere"));
        assert!(stale
            .snapshot
            .unwrap()
            .project_snapshot(&gwt_core::paths::project_scope_hash(&root))
            .unwrap()
            .agent_roster
            .unwrap()
            .members
            .iter()
            .any(|member| member.assignment == other.assignment));
        assert_eq!(fs::read(path()).unwrap(), bytes);
        let mut request = request;
        request.expected_core_revision = snapshot.implementation_core(&target).unwrap().1;
        assert!(set_member_tuning(&request).error.is_none());
        assert_eq!(
            fs::read(path()).unwrap(),
            bytes,
            "no-op has no revision or byte changes"
        );
        let late_root = home.path().join("late-project");
        fs::create_dir_all(&late_root).unwrap();
        let late_path = crate::scheduler_prefs_path_for_repo_path(&late_root);
        fs::create_dir_all(late_path.parent().unwrap()).unwrap();
        fs::write(
            &late_path,
            serde_json::to_vec(&SchedulerPrefs::default()).unwrap(),
        )
        .unwrap();
        assert!(set_member_tuning(&request)
            .error
            .unwrap()
            .contains("enrollment"));
        assert_eq!(fs::read(path()).unwrap(), bytes);
        assert!(!late_path.with_extension("committed.json").exists());
        ensure_active_for_project(&late_root).unwrap();
        request.expected_core_revision = SessionMemberSnapshot::load()
            .unwrap()
            .implementation_core(&target)
            .unwrap()
            .1;
        assert!(
            set_member_tuning(&request).error.is_none(),
            "normal prerequisite recovery admits the same legitimate target"
        );
        assert!(late_path.with_extension("committed.json").exists());
        let bytes = fs::read(path()).unwrap();
        request.reasoning = Some("ultracode".into());
        assert!(set_member_tuning(&request)
            .error
            .unwrap()
            .contains("unsupported"));
        assert_eq!(fs::read(path()).unwrap(), bytes);
        fs::write(mirror.with_extension("committed.json"), "unconfirmed floor").unwrap();
        assert!(set_member_tuning(&request).error.is_some());
        assert_eq!(fs::read(path()).unwrap(), bytes);
        assert_eq!(
            fs::read(mirror.with_extension("committed.json")).unwrap(),
            b"unconfirmed floor"
        );
        fs::write(mirror.with_extension("committed.json"), &floor_bytes).unwrap();
        fs::write(&mirror, b"unknown mirror").unwrap();
        assert!(set_member_tuning(&request).error.is_some());
        assert_eq!(fs::read(path()).unwrap(), bytes);
        assert_eq!(fs::read(&mirror).unwrap(), b"unknown mirror");
        let mut prepared = load().unwrap().unwrap();
        prepared.phase = RegistryPhase::Prepared;
        save(&prepared).unwrap();
        let prepared_bytes = fs::read(path()).unwrap();
        assert!(set_member_tuning(&request)
            .error
            .unwrap()
            .contains("recovery"));
        // A rollback that restores nothing must not read as done.
        assert!(restore_closed_histories()
            .unwrap_err()
            .to_string()
            .contains("no closed Issue history was restored"));
        assert_eq!(fs::read(path()).unwrap(), prepared_bytes);
    }

    #[test]
    fn selected_pm_profile_cas_preserves_version_core_and_original_session() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, session, _) = pm_only_fixture();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        ensure_current_pm_identity(&root, &sessions).unwrap();
        let key = gwt_core::paths::project_scope_hash(&root);
        let member = SessionMemberSnapshot::load()
            .unwrap()
            .configured_pm_member(&key)
            .unwrap()
            .unwrap();
        let prefs_path = crate::pm_registry::pm_prefs_path_for_repo_path(&root);
        crate::pm_registry::mutate_pm_prefs(&prefs_path, |prefs| {
            prefs.settings.launch_profile = Some(crate::pm_registry::PmLaunchProfile {
                agent_id: "claude".into(),
                model: Some("opusplan".into()),
                reasoning: None,
                version: Some("keep-version".into()),
                codex_speed: None,
                fast_mode: None,
            })
        })
        .unwrap();
        let before = crate::pm_registry::load_pm_prefs(&prefs_path).unwrap();
        let token = crate::pm_registry::pm_profile_revision(&before);
        let registry_bytes = fs::read(path()).unwrap();
        let session_bytes = fs::read(sessions.join(format!("{}.toml", session.id))).unwrap();
        let saved = crate::pm_registry::set_selected_pm_profile(
            &root,
            &member.agent_member_id,
            &token,
            crate::pm_registry::PmLaunchProfile {
                agent_id: "claude".into(),
                model: Some(" opusplan ".into()),
                reasoning: Some(" high ".into()),
                version: None,
                codex_speed: None,
                fast_mode: None,
            },
        )
        .unwrap();
        assert_eq!(
            saved
                .settings
                .launch_profile
                .as_ref()
                .unwrap()
                .version
                .as_deref(),
            Some("keep-version")
        );
        assert_eq!(
            saved
                .settings
                .launch_profile
                .as_ref()
                .unwrap()
                .reasoning
                .as_deref(),
            Some("high")
        );
        assert_eq!(saved.registration, before.registration);
        assert_eq!(fs::read(path()).unwrap(), registry_bytes);
        assert_eq!(
            fs::read(sessions.join(format!("{}.toml", session.id))).unwrap(),
            session_bytes
        );
        assert!(!crate::scheduler_prefs_path_for_repo_path(&root).exists());
        let core_snapshot = SessionMemberSnapshot::load().unwrap();
        let tuning = crate::agent_names::MemberTuning {
            member_id: member.agent_member_id.clone(),
            model: Some("future-implementation-model".into()),
            reasoning: None,
            expected_core_revision: core_snapshot
                .implementation_core(&member.agent_member_id)
                .unwrap()
                .1,
            agent_id: None,
            runtime_target: None,
        };
        assert!(
            set_member_tuning(&tuning).error.is_none(),
            "PM-only registries need no Monitor source to tune a legitimate member"
        );
        assert!(!crate::scheduler_prefs_path_for_repo_path(&root).exists());
        let bytes = fs::read(&prefs_path).unwrap();
        assert!(crate::pm_registry::set_selected_pm_profile(
            &root,
            &member.agent_member_id,
            &token,
            crate::pm_registry::PmLaunchProfile::default_profile()
        )
        .is_err());
        assert!(crate::pm_registry::selected_pm_profile_snapshot(&root, "another-member").is_err());
        assert_eq!(fs::read(&prefs_path).unwrap(), bytes);
    }

    fn recovery_request(status: &RegistryStatus, floor: &str) -> RegistryReconcileRequest {
        let row = &status.projects[0];
        serde_json::from_value(serde_json::json!({
            "expected_phase": status.phase,
            "expected_registry_revision": status.registry_revision,
            "source_key": row.source_key,
            "expected_transaction_id": row.transaction_id,
            "expected_source_sha256": row.observed_sha256,
            "expected_floor_sha256": floor,
            "action": "quarantine_replay_mirror"
        }))
        .unwrap()
    }

    #[test]
    fn project_only_commits_do_not_invalidate_global_configuration_observations() {
        use crate::project_runtime::installation::SchedulerPrefsStamp;

        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, a_path, _) = source();
        let absent_root = home.path().join("project-without-mirror");
        fs::create_dir_all(&absent_root).unwrap();
        let absent_path = crate::scheduler_prefs_path_for_repo_path(&absent_root);
        let before_active = SchedulerPrefsStamp::read(&absent_path).unwrap();
        assert!(before_active.is_none());
        assert!(SchedulerPrefsStamp::matches_current(
            before_active.as_ref(),
            &absent_path
        ));
        let b_root = home.path().join("project-b");
        fs::create_dir_all(&b_root).unwrap();
        let b_path = crate::scheduler_prefs_path_for_repo_path(&b_root);
        fs::create_dir_all(b_path.parent().unwrap()).unwrap();
        fs::write(
            &b_path,
            serde_json::to_vec(&SchedulerPrefs::default()).unwrap(),
        )
        .unwrap();
        ensure_active_for_project(&root).unwrap();
        crate::try_mutate_scheduler_prefs(&a_path, |prefs| {
            let id = prefs.agent_roster.as_ref().unwrap().members[0]
                .agent_member_id
                .clone();
            prefs.set_launch_profile_pool(vec![serde_json::from_value(serde_json::json!({
                "agent_id": "codex", "agent_member_id": id, "model": "observed-core"
            }))
            .unwrap()]);
            Ok(())
        })
        .unwrap();
        let before = crate::load_scheduler_prefs(&a_path).unwrap();
        let stamp = SchedulerPrefsStamp::read(&a_path).unwrap();
        let mirror = fs::read(&a_path).unwrap();
        let absent_stamp = SchedulerPrefsStamp::read(&absent_path).unwrap();
        assert!(
            absent_stamp.is_some(),
            "Active shared settings must be retained without a project mirror"
        );
        assert!(SchedulerPrefsStamp::matches_current(
            absent_stamp.as_ref(),
            &absent_path
        ));
        assert!(
            !SchedulerPrefsStamp::matches_current(before_active.as_ref(), &absent_path),
            "registry activation must stale an absent legacy snapshot"
        );
        let b_key = source_key(&b_path).unwrap();
        let durable_generation = load().unwrap().unwrap().sources[&b_key]
            .transaction_id
            .clone();
        crate::try_mutate_scheduler_prefs(&b_path, |prefs| {
            prefs.merged_issues.push(77);
            prefs.pending_launch_deliveries.push(serde_json::from_value(serde_json::json!({
                "delivery_id": "launch:runtime-reservation", "issue_number": 78,
                "branch_name": "work/issue-78", "linked_issue_kind": crate::LinkedIssueKind::Issue,
                "claim_id": "claim-runtime", "materializer_id": "runtime-materializer",
                "materializer_pid": std::process::id(), "created_at": "2026-10-31T00:00:00Z"
            })).unwrap());
            prefs.last_scan_at = Some("2026-10-31T00:00:00Z".into());
            Ok(())
        })
        .unwrap();
        let after = crate::load_scheduler_prefs(&a_path).unwrap();
        assert_eq!(
            after.config_token(),
            before.config_token(),
            "another project's runtime history does not change saved global configuration"
        );
        assert_eq!(
            after.agent_roster.as_ref().unwrap().revision,
            before.agent_roster.as_ref().unwrap().revision
        );
        assert_ne!(
            load().unwrap().unwrap().sources[&b_key].transaction_id,
            durable_generation,
            "the project commit generation still changes for exact replay and recovery CAS"
        );
        assert!(
            SchedulerPrefsStamp::matches_current(stamp.as_ref(), &a_path),
            "another project's runtime reservation must not stale launch settings"
        );
        assert!(
            SchedulerPrefsStamp::matches_current(absent_stamp.as_ref(), &absent_path),
            "runtime commits must preserve the shared-settings absence snapshot"
        );
        crate::try_mutate_scheduler_prefs(&a_path, |prefs| {
            let mut profiles = prefs.launch_profile_pool();
            profiles[0].model = Some("changed-core".into());
            prefs.set_launch_profile_pool(profiles);
            Ok(())
        })
        .unwrap();
        assert_eq!(
            crate::load_scheduler_prefs(&a_path)
                .unwrap()
                .launch_profile_pool()[0]
                .model
                .as_deref(),
            Some("changed-core")
        );
        assert_eq!(
            fs::read(&a_path).unwrap(),
            mirror,
            "shared core edits leave the execution mirror unchanged"
        );
        assert!(
            !SchedulerPrefsStamp::matches_current(stamp.as_ref(), &a_path),
            "a shared saved-core change must stale prepared launch settings"
        );
        assert!(
            !SchedulerPrefsStamp::matches_current(absent_stamp.as_ref(), &absent_path),
            "a core edit must stale a missing-mirror snapshot"
        );
        let absent_stamp = SchedulerPrefsStamp::read(&absent_path).unwrap();
        let stamp = SchedulerPrefsStamp::read(&a_path).unwrap();
        let id = after.agent_roster.as_ref().unwrap().members[0]
            .agent_member_id
            .clone();
        crate::agent_names::mutate_project_roster(
            &root,
            &gwt_core::paths::gwt_sessions_dir(),
            crate::agent_names::AgentRosterAction::Rename {
                member_id: id,
                name: "New Cedar".into(),
            },
            None,
        )
        .unwrap();
        assert_ne!(
            crate::load_scheduler_prefs(&a_path).unwrap().config_token(),
            before.config_token(),
            "an actual global edit must invalidate the observation"
        );
        assert_eq!(fs::read(&a_path).unwrap(), mirror);
        assert!(
            !SchedulerPrefsStamp::matches_current(stamp.as_ref(), &a_path),
            "a shared roster edit must stale prepared launch settings"
        );
        assert!(
            !SchedulerPrefsStamp::matches_current(absent_stamp.as_ref(), &absent_path),
            "a roster edit must stale a missing-mirror snapshot"
        );
        let absent_stamp = SchedulerPrefsStamp::read(&absent_path).unwrap();
        let settings_before_mirror = crate::load_scheduler_prefs(&a_path)
            .unwrap()
            .agent_registry_revision;
        assert!(!absent_path.exists());
        ensure_active_for_project(&absent_root).unwrap();
        assert!(absent_path.exists());
        assert_eq!(
            crate::load_scheduler_prefs(&a_path)
                .unwrap()
                .agent_registry_revision,
            settings_before_mirror,
            "enrolling the empty mirror must not change shared settings"
        );
        assert!(
            !SchedulerPrefsStamp::matches_current(absent_stamp.as_ref(), &absent_path),
            "a new project mirror must stale the captured absence"
        );
    }

    fn ledger_add(root: &Path, name: &str, pm_eligible: bool) -> AgentRoster {
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let current = crate::agent_names::mutate_project_roster(
            root,
            &sessions,
            AgentRosterAction::Read,
            None,
        )
        .unwrap();
        crate::agent_names::mutate_project_roster(
            root,
            &sessions,
            AgentRosterAction::Add {
                agent_id: Some("codex".into()),
                name: Some(name.into()),
                pm_eligible,
                model: None,
                reasoning: None,
            },
            Some(current.revision),
        )
        .unwrap()
    }

    // Issue #7646 AC-3: the ledger order is the assignee priority.
    #[test]
    fn ledger_order_decides_which_member_is_assigned_first() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, _, _) = source();
        ensure_active_for_project(&root).unwrap();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let added = ledger_add(&root, "Birch", false);
        let cedar = added.members[0].agent_member_id.clone();
        let birch = added.members[1].agent_member_id.clone();
        let first = crate::agent_names::reserve_project_member(
            &root,
            &sessions,
            "before",
            Some(1),
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(first.agent_member_id, cedar);
        crate::agent_names::release_project_member(&root, &sessions, &cedar, "before").unwrap();
        let current = crate::agent_names::mutate_project_roster(
            &root,
            &sessions,
            AgentRosterAction::Read,
            None,
        )
        .unwrap();
        let moved = crate::agent_names::mutate_project_roster(
            &root,
            &sessions,
            AgentRosterAction::Move {
                member_id: birch.clone(),
                direction: crate::agent_names::RosterMoveDirection::Up,
            },
            Some(current.revision),
        )
        .unwrap();
        assert_eq!(
            moved
                .members
                .iter()
                .map(|member| member.agent_member_id.as_str())
                .collect::<Vec<_>>(),
            [birch.as_str(), cedar.as_str()]
        );
        assert!(moved.revision > current.revision);
        let next = crate::agent_names::reserve_project_member(
            &root,
            &sessions,
            "after",
            Some(2),
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            next.agent_member_id, birch,
            "the member moved to the top is chosen first"
        );
        let latest = crate::agent_names::mutate_project_roster(
            &root,
            &sessions,
            AgentRosterAction::Read,
            None,
        )
        .unwrap();
        let edge = crate::agent_names::mutate_project_roster(
            &root,
            &sessions,
            AgentRosterAction::Move {
                member_id: birch,
                direction: crate::agent_names::RosterMoveDirection::Up,
            },
            Some(latest.revision),
        )
        .unwrap_err();
        assert!(edge.contains("already first"), "{edge}");
    }

    // Issue #7647 AC-1 / AC-2: traits are saved on the agent by the ledger
    // alone, and no other ledger or tuning write changes them.
    #[test]
    fn ledger_traits_are_saved_on_the_member_and_kept_by_other_writes() {
        use crate::agent_names::{AgentTraits, TraitReasoningLevel, TraitSpeed};
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, _, _) = source();
        ensure_active_for_project(&root).unwrap();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let read = || {
            crate::agent_names::mutate_project_roster(
                &root,
                &sessions,
                AgentRosterAction::Read,
                None,
            )
            .unwrap()
        };
        let added = ledger_add(&root, "Birch", false);
        let birch = added.members[1].agent_member_id.clone();
        assert!(
            added.members.iter().all(|member| member.traits.is_unset()),
            "a member starts without traits"
        );
        assert!(
            !serde_json::to_string(&added).unwrap().contains("traits"),
            "an unset member is stored as it was before traits existed"
        );
        let traits = AgentTraits {
            reasoning_level: Some(TraitReasoningLevel::Max),
            speed: Some(TraitSpeed::Fast),
            personality: Some("  Verify before changing.  ".into()),
            ..Default::default()
        };
        let saved = crate::agent_names::mutate_project_roster(
            &root,
            &sessions,
            AgentRosterAction::SetTraits {
                member_id: birch.clone(),
                traits: traits.clone(),
            },
            Some(added.revision),
        )
        .unwrap();
        assert!(saved.revision > added.revision);
        let expected = AgentTraits {
            personality: Some("Verify before changing.".into()),
            ..traits.clone()
        };
        let of = |roster: &AgentRoster| {
            roster
                .members
                .iter()
                .find(|member| member.agent_member_id == birch)
                .unwrap()
                .traits
                .clone()
        };
        assert_eq!(of(&saved), expected);
        assert_eq!(of(&read()), expected, "traits survive a reload");

        // A session started for this agent runs at its speed.
        let prefs =
            crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(&root)).unwrap();
        let mut candidate = member_profile(&prefs, &birch).unwrap();
        assert_eq!(candidate.agent_id, "codex");
        crate::agent_names::apply_speed(&prefs, None, &mut candidate);
        assert_eq!(candidate.codex_speed, gwt_agent::CodexSpeed::Fast);
        let mut unregistered = candidate.clone();
        unregistered.agent_member_id = None;
        unregistered.codex_speed = Default::default();
        let before = unregistered.clone();
        crate::agent_names::apply_speed(&prefs, None, &mut unregistered);
        assert_eq!(unregistered, before, "only a registered agent has traits");

        let stale = crate::agent_names::mutate_project_roster(
            &root,
            &sessions,
            AgentRosterAction::SetTraits {
                member_id: birch.clone(),
                traits: AgentTraits::default(),
            },
            Some(added.revision),
        )
        .unwrap_err();
        assert!(stale.contains("reload"), "{stale}");
        let long = crate::agent_names::mutate_project_roster(
            &root,
            &sessions,
            AgentRosterAction::SetTraits {
                member_id: birch.clone(),
                traits: AgentTraits {
                    personality: Some("x".repeat(crate::agent_names::PERSONALITY_MAX_CHARS + 1)),
                    ..AgentTraits::default()
                },
            },
            Some(saved.revision),
        )
        .unwrap_err();
        assert!(long.contains("limited to"), "{long}");
        assert_eq!(of(&read()), expected, "a refused write changes nothing");

        crate::agent_names::mutate_project_roster(
            &root,
            &sessions,
            AgentRosterAction::Move {
                member_id: birch.clone(),
                direction: crate::agent_names::RosterMoveDirection::Up,
            },
            Some(saved.revision),
        )
        .unwrap();
        let core = SessionMemberSnapshot::load()
            .unwrap()
            .implementation_core(&birch)
            .unwrap();
        let tuned = set_member_tuning(&crate::agent_names::MemberTuning {
            member_id: birch.clone(),
            model: None,
            reasoning: Some("high".into()),
            expected_core_revision: core.1,
            agent_id: None,
            runtime_target: None,
        });
        assert_eq!(tuned.error, None);
        let reserved = crate::agent_names::reserve_project_member(
            &root,
            &sessions,
            "launch",
            Some(1),
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(reserved.agent_member_id, birch);
        assert_eq!(reserved.traits, expected, "a launch reads the saved traits");
        crate::agent_names::release_project_member(&root, &sessions, &birch, "launch").unwrap();
        assert_eq!(
            of(&read()),
            expected,
            "reordering, tuning and a launch leave the saved traits alone"
        );
    }

    // Issue #7635 AC-1..AC-4: the avatar is the agent's own attribute. An
    // unset member stays as stored before avatars existed, a preset survives a
    // reload and a tool change, and an unknown preset is refused.
    #[test]
    fn ledger_avatar_is_saved_on_the_member_and_kept_across_tool_changes() {
        use crate::agent_names::{AgentAvatar, AgentAvatarKind};
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, _, _) = source();
        ensure_active_for_project(&root).unwrap();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let read = || {
            crate::agent_names::mutate_project_roster(
                &root,
                &sessions,
                AgentRosterAction::Read,
                None,
            )
            .unwrap()
        };
        let added = ledger_add(&root, "Birch", false);
        let birch = added.members[1].agent_member_id.clone();
        assert!(
            added.members.iter().all(|member| member.avatar.is_unset()),
            "a member starts on the default avatar"
        );
        assert!(
            !serde_json::to_string(&added).unwrap().contains("avatar"),
            "an unset member is stored as it was before avatars existed"
        );
        let fox = AgentAvatar {
            kind: AgentAvatarKind::Preset,
            preset_id: Some("fox".into()),
            image: None,
            ..Default::default()
        };
        let saved = crate::agent_names::mutate_project_roster(
            &root,
            &sessions,
            AgentRosterAction::SetAvatar {
                member_id: birch.clone(),
                avatar: fox.clone(),
            },
            Some(added.revision),
        )
        .unwrap();
        assert!(saved.revision > added.revision);
        let of = |roster: &AgentRoster| {
            roster
                .members
                .iter()
                .find(|member| member.agent_member_id == birch)
                .unwrap()
                .avatar
                .clone()
        };
        assert_eq!(of(&saved), fox);
        assert_eq!(of(&read()), fox, "the avatar survives a reload");

        for refused in [
            AgentAvatar {
                kind: AgentAvatarKind::Preset,
                preset_id: Some("unicorn".into()),
                image: None,
                ..Default::default()
            },
            AgentAvatar {
                kind: AgentAvatarKind::Preset,
                preset_id: None,
                image: None,
                ..Default::default()
            },
            AgentAvatar {
                kind: AgentAvatarKind::Upload,
                preset_id: None,
                image: None,
                ..Default::default()
            },
        ] {
            let error = crate::agent_names::mutate_project_roster(
                &root,
                &sessions,
                AgentRosterAction::SetAvatar {
                    member_id: birch.clone(),
                    avatar: refused,
                },
                Some(saved.revision),
            )
            .unwrap_err();
            assert!(error.contains("avatar"), "{error}");
        }
        assert_eq!(of(&read()), fox, "a refused write changes nothing");

        let core = SessionMemberSnapshot::load()
            .unwrap()
            .implementation_core(&birch)
            .unwrap();
        let tuned = set_member_tuning(&crate::agent_names::MemberTuning {
            member_id: birch.clone(),
            model: None,
            reasoning: None,
            expected_core_revision: core.1,
            agent_id: Some("claude".into()),
            runtime_target: None,
        });
        assert_eq!(tuned.error, None);
        assert_eq!(of(&read()), fox, "a tool change leaves the avatar alone");

        let cleared = crate::agent_names::mutate_project_roster(
            &root,
            &sessions,
            AgentRosterAction::SetAvatar {
                member_id: birch.clone(),
                avatar: AgentAvatar::default(),
            },
            Some(read().revision),
        )
        .unwrap();
        assert!(
            of(&cleared).is_unset(),
            "the default avatar can be restored"
        );
    }

    // Issue #7646 (A-26): deletion follows the live PM assignment and never
    // leaves a dangling candidate, assignment or saved core behind.
    #[test]
    fn ledger_removal_follows_the_current_pm_assignment_and_candidates() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, a_path, _) = source();
        let mut a: serde_json::Value = serde_json::from_slice(&fs::read(&a_path).unwrap()).unwrap();
        a["launch_profiles"] = serde_json::json!([{
            "agent_id":"codex", "agent_member_id":"a4263a32-14e9-4bb0-ab78-ec3d4816e811"
        }]);
        let raw = serde_json::to_vec(&a).unwrap();
        fs::write(&a_path, &raw).unwrap();
        fs::write(a_path.with_extension("committed.json"), &raw).unwrap();
        ensure_active_for_project(&root).unwrap();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        ledger_add(&root, "Birch", true);
        ledger_add(&root, "Aspen", true);
        let roster = ledger_add(&root, "Dogwood", false);
        let id = |name: &str| {
            roster
                .members
                .iter()
                .find(|member| member.name == name)
                .unwrap()
                .agent_member_id
                .clone()
        };
        let (cedar, birch, aspen, dogwood) = (id("Cedar"), id("Birch"), id("Aspen"), id("Dogwood"));
        let act = |action: AgentRosterAction| {
            let current = crate::agent_names::mutate_project_roster(
                &root,
                &sessions,
                AgentRosterAction::Read,
                None,
            )
            .unwrap();
            crate::agent_names::mutate_project_roster(
                &root,
                &sessions,
                action,
                Some(current.revision),
            )
        };
        let remove = |member_id: &str| {
            act(AgentRosterAction::Remove {
                member_id: member_id.into(),
            })
        };
        act(AgentRosterAction::SelectPm {
            member_id: birch.clone(),
        })
        .unwrap();
        let refused = remove(&birch).unwrap_err();
        assert!(
            refused.contains("Project Manager") && refused.contains("Birch"),
            "{refused}"
        );
        let removed = remove(&dogwood).unwrap();
        assert!(removed
            .members
            .iter()
            .all(|member| member.agent_member_id != dogwood));
        assert!(SessionMemberSnapshot::load()
            .unwrap()
            .implementation_core(&dogwood)
            .is_none());
        act(AgentRosterAction::SelectPm {
            member_id: aspen.clone(),
        })
        .unwrap();
        let reassigned = remove(&birch).expect("the former PM is deletable after reassignment");
        assert_eq!(
            reassigned
                .members
                .iter()
                .map(|member| member.name.as_str())
                .collect::<Vec<_>>(),
            ["Cedar", "Aspen"]
        );
        assert!(remove(&aspen).unwrap_err().contains("Project Manager"));
        assert!(remove(&dogwood).unwrap_err().contains("no longer exists"));
        // Issue #4777 AC-CAND6: nobody is left to start this project's work.
        let mirror = fs::read(&a_path).unwrap();
        let last = remove(&cedar).unwrap_err();
        assert!(
            last.contains("Cedar") && last.contains("Add another agent"),
            "{last}"
        );
        assert_eq!(fs::read(&a_path).unwrap(), mirror);
        ledger_add(&root, "Elm", false);
        // A refused request leaves the candidates alone.
        crate::agent_names::mutate_project_roster(
            &root,
            &sessions,
            AgentRosterAction::Remove {
                member_id: cedar.clone(),
            },
            Some(0),
        )
        .unwrap_err();
        let candidates = || -> Vec<Option<String>> {
            crate::load_scheduler_prefs(&a_path)
                .unwrap()
                .launch_profile_pool()
                .into_iter()
                .map(|profile| profile.agent_member_id)
                .collect()
        };
        assert_eq!(candidates(), [Some(cedar.clone())]);
        let left = remove(&cedar).expect("a launch candidate can be deleted");
        let elm = left.members.last().unwrap();
        assert_eq!(elm.name, "Elm");
        assert_eq!(candidates(), [Some(elm.agent_member_id.clone())]);
        // The same holds for making the candidate the Project Manager.
        let ash = ledger_add(&root, "Ash", false);
        let ash = ash.members.last().unwrap().agent_member_id.clone();
        act(AgentRosterAction::SelectPm {
            member_id: elm.agent_member_id.clone(),
        })
        .expect("a launch candidate can become the Project Manager");
        assert_eq!(candidates(), [Some(ash.clone())]);
        let cedar = ash;
        let stale = crate::agent_names::mutate_project_roster(
            &root,
            &sessions,
            AgentRosterAction::Remove {
                member_id: cedar.clone(),
            },
            None,
        )
        .unwrap_err();
        assert!(stale.contains("reload"), "{stale}");
    }

    /// github-identity-separation AC-023, work-slots AC-014: the App goes only
    /// when the person chooses it, whatever else is gone.
    #[test]
    fn losing_a_session_its_work_and_its_agent_plans_no_github_app_removal() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, prefs_path, _) = source();
        ensure_active_for_project(&root).unwrap();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let roster = ledger_add(&root, "Birch", false);
        let birch = roster.members.last().unwrap().agent_member_id.clone();
        let apps = crate::github_apps::ledger_path();
        fs::create_dir_all(apps.parent().unwrap()).unwrap();
        fs::write(
            &apps,
            serde_json::json!({
                "schema_version": 1, "person": "octo",
                "apps": [{
                    "record_id": "record-1", "account": "octo", "repository": "octo/tool",
                    "proposed_name": "gwt-octo", "key": "stored",
                    "app": {"app_id": 7, "name": "gwt-octo", "slug": "gwt-octo", "account": "octo"},
                }],
                "projects": {"project-1": {"repository": "octo/tool"}},
            })
            .to_string(),
        )
        .unwrap();
        let before = crate::github_apps::load(&apps).unwrap();
        assert!(before.active("octo/tool").is_some(), "the App is in use");

        // Its session ends and its record is deleted.
        crate::agent_names::reserve_project_member(
            &root,
            &sessions,
            "work-41",
            Some(41),
            None,
            None,
            Some(&birch),
        )
        .unwrap();
        let session = gwt_agent::Session::new(&root, "work/issue-41", gwt_agent::AgentId::Codex);
        session.save(&sessions).unwrap();
        crate::agent_names::release_project_member(&root, &sessions, &birch, "work-41").unwrap();
        fs::remove_file(sessions.join(format!("{}.toml", session.id))).unwrap();
        // Its work leaves the queue.
        for queued in [true, false] {
            crate::try_mutate_scheduler_prefs(&prefs_path, |prefs| {
                let mut state = crate::SchedulerState::with_prefs(
                    crate::SchedulerConfig::default(),
                    prefs.clone(),
                );
                let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
                if queued {
                    state.terminal_queue_push(&[41], "operation", &now);
                } else {
                    state.terminal_queue_remove(&[41], &now);
                }
                *prefs = state.prefs();
                Ok(())
            })
            .unwrap();
        }
        // Its registration is deleted.
        let current = crate::agent_names::read_project_roster(&root, &sessions).unwrap();
        let left = crate::agent_names::mutate_project_roster(
            &root,
            &sessions,
            AgentRosterAction::Remove {
                member_id: birch.clone(),
            },
            Some(current.revision),
        )
        .unwrap();
        assert!(left
            .members
            .iter()
            .all(|member| member.agent_member_id != birch));

        let after = crate::github_apps::load(&apps).unwrap();
        assert!(after.apps.iter().all(|app| app.removal.is_none()));
        assert_eq!(after, before, "the App, its key and its projects stay");
    }

    // Issue #7646 AC-5 (items 44 and 100): eligibility is not an attribute;
    // the user's designation alone decides the PM.
    #[test]
    fn ledger_designates_any_member_as_pm() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, _, _) = source();
        ensure_active_for_project(&root).unwrap();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let roster = ledger_add(&root, "Dogwood", false);
        let dogwood = roster.members.last().unwrap().agent_member_id.clone();
        let selected = crate::agent_names::mutate_project_roster(
            &root,
            &sessions,
            AgentRosterAction::SelectPm {
                member_id: dogwood.clone(),
            },
            Some(roster.revision),
        )
        .expect("any member can be designated as PM");
        let member = selected.members.last().unwrap();
        assert!(member.pm_project_key.is_some());
    }

    #[test]
    fn selecting_a_global_person_with_sparse_patch_keeps_omitted_saved_core() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, a_path, _) = source();
        let mut a: serde_json::Value = serde_json::from_slice(&fs::read(&a_path).unwrap()).unwrap();
        a["launch_profiles"] = serde_json::json!([{
            "agent_id":"codex", "agent_member_id":"a4263a32-14e9-4bb0-ab78-ec3d4816e811",
            "model":"saved-global-model", "reasoning":"high", "version":"saved-version", "fast_mode":true,
            "codex_speed":"ultrafast"
        }]);
        fs::write(&a_path, serde_json::to_vec(&a).unwrap()).unwrap();
        let b_root = home.path().join("project-b");
        fs::create_dir_all(&b_root).unwrap();
        let b_path = crate::scheduler_prefs_path_for_repo_path(&b_root);
        fs::create_dir_all(b_path.parent().unwrap()).unwrap();
        fs::write(
            &b_path,
            serde_json::to_vec(&SchedulerPrefs::default()).unwrap(),
        )
        .unwrap();
        ensure_active_for_project(&root).unwrap();
        let b = crate::load_scheduler_prefs(&b_path).unwrap();
        let id = &b.agent_roster.as_ref().unwrap().members[0].agent_member_id;
        let omitted =
            serde_json::from_value(serde_json::json!({"agent_id":"codex", "agent_member_id":id}))
                .unwrap();
        let request =
            crate::scheduler::SchedulerProfilesSetRequest::capture(&b, vec![omitted]).unwrap();
        let (selected, _) = request.resolve(&b).unwrap();
        assert_eq!(
            selected[0].model.as_deref(),
            Some("saved-global-model"),
            "choosing an unselected global person does not clear its omitted tuning"
        );
        assert_eq!(selected[0].reasoning.as_deref(), Some("high"));
        assert_eq!(selected[0].version.as_deref(), Some("saved-version"));
        assert!(selected[0].fast_mode);
        assert_eq!(selected[0].codex_speed, gwt_agent::CodexSpeed::Ultrafast);
        assert!(
            !selected[0].skip_permissions,
            "execution permissions remain this project's defaults"
        );
        let explicit = serde_json::from_value(serde_json::json!({
            "agent_id":"codex", "agent_member_id":id, "model":null, "reasoning":null,
            "version":null, "fast_mode":false, "codex_speed":"off"
        }))
        .unwrap();
        let request =
            crate::scheduler::SchedulerProfilesSetRequest::capture(&b, vec![explicit]).unwrap();
        let (cleared, _) = request.resolve(&b).unwrap();
        assert_eq!(cleared[0].model, None);
        assert_eq!(cleared[0].reasoning, None);
        assert_eq!(cleared[0].version, None);
        assert!(!cleared[0].fast_mode);
        assert_eq!(cleared[0].codex_speed, gwt_agent::CodexSpeed::Off);
    }

    #[test]
    fn legacy_provider_pool_keeps_each_persons_original_tool_and_core() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, path, _) = source();
        let mut prefs: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        prefs["agent_roster"]["members"][0]
            .as_object_mut()
            .unwrap()
            .remove("agent_id");
        prefs["agent_roster"]["members"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "agent_member_id":"b4263a32-14e9-4bb0-ab78-ec3d4816e811", "name":"Aspen",
                "enabled":true, "created_at":"2026-10-01T00:00:00Z"
            }));
        prefs["max_active_agents"] = serde_json::json!(2);
        prefs["launch_profiles"] = serde_json::json!([
            {"agent_id":"codex", "model":"codex-model", "reasoning":"high"},
            {"agent_id":"claude", "model":"claude-model", "fast_mode":true}
        ]);
        fs::write(&path, serde_json::to_vec(&prefs).unwrap()).unwrap();
        ensure_active_for_project(&root).unwrap();
        let projected = crate::load_scheduler_prefs(&path).unwrap();
        let members = &projected.agent_roster.as_ref().unwrap().members;
        assert_eq!(
            members
                .iter()
                .map(|member| member.agent_id.as_deref())
                .collect::<Vec<_>>(),
            [Some("codex"), Some("claude")],
            "the existing provider-pool migration does not turn everyone into its first tool"
        );
        let pool = projected.launch_profile_pool();
        assert_eq!(
            pool.len(),
            2,
            "migration keeps candidate cardinality and order"
        );
        for (profile, member) in pool.iter().zip(members) {
            assert_eq!(
                profile.agent_member_id.as_deref(),
                Some(member.agent_member_id.as_str())
            );
        }
        assert_eq!(pool[0].model.as_deref(), Some("codex-model"));
        assert_eq!(pool[1].model.as_deref(), Some("claude-model"));
        assert!(pool[1].fast_mode);
    }

    #[test]
    fn legacy_unbound_manual_core_and_rosterless_defaults_survive_activation() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, path, _) = source();
        let mut prefs: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        prefs["launch_profiles"] = serde_json::json!([{
            "agent_id":"codex", "model":"legacy-model", "reasoning":"high",
            "version":"legacy-version", "fast_mode":true, "skip_permissions":true
        }]);
        fs::write(&path, serde_json::to_vec_pretty(&prefs).unwrap()).unwrap();
        ensure_active_for_project(&root).unwrap();
        let observed = crate::load_scheduler_prefs(&path).unwrap();
        let profile = &observed.launch_profile_pool()[0];
        assert_eq!(
            profile.model.as_deref(),
            Some("legacy-model"),
            "binding a source person must precede extracting its manual core"
        );
        assert_eq!(profile.reasoning.as_deref(), Some("high"));
        assert_eq!(profile.version.as_deref(), Some("legacy-version"));
        assert!(profile.fast_mode && profile.skip_permissions);

        let empty_home = tempfile::tempdir().unwrap();
        let _empty_home = ScopedGwtHome::set(empty_home.path());
        let empty_root = empty_home.path().join("rosterless");
        fs::create_dir_all(&empty_root).unwrap();
        let empty_path = crate::scheduler_prefs_path_for_repo_path(&empty_root);
        fs::create_dir_all(empty_path.parent().unwrap()).unwrap();
        let mut prefs = serde_json::to_value(SchedulerPrefs::default()).unwrap();
        prefs["launch_profiles"] = serde_json::json!([{"agent_id":"codex", "model":"first-person-model", "reasoning":"high", "fast_mode":true}]);
        fs::write(&empty_path, serde_json::to_vec(&prefs).unwrap()).unwrap();
        ensure_active_for_project(&empty_root).unwrap();
        let unbound = crate::load_scheduler_prefs(&empty_path).unwrap();
        assert_eq!(
            unbound.launch_profile_pool()[0].model.as_deref(),
            Some("first-person-model")
        );
        crate::agent_names::read_project_roster(&empty_root, &gwt_core::paths::gwt_sessions_dir())
            .unwrap();
        let bound = crate::load_scheduler_prefs(&empty_path).unwrap();
        assert!(bound.launch_profile_pool()[0].agent_member_id.is_some());
        assert_eq!(
            bound.launch_profile_pool()[0].model.as_deref(),
            Some("first-person-model")
        );
        assert!(bound.launch_profile_pool()[0].fast_mode);
    }

    #[test]
    fn registry_commit_parent_sync_failure_needs_confirmation_before_noop_ack() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, project_path, _) = source();
        ensure_active_for_project(&root).unwrap();
        let registry_path = super::path();
        let marker = registry_path.with_extension("parent-sync-fail-once");
        let mut failure = None;
        assert!(crate::try_mutate_scheduler_prefs(&project_path, |prefs| {
            // Inject after acquisition so the first failure is the real commit rename.
            fs::write(&marker, b"fail once")?;
            failure = Some(ScopedEnvOverride::set(
                "GWT_TEST_FAIL_ISSUE_MONITOR_PREFS_PARENT_SYNC_ONCE",
                &registry_path,
            ));
            prefs.agent_roster.as_mut().unwrap().members[0].name = "Committed Cedar".into();
            Ok(())
        })
        .is_err());
        let committed = fs::read(&registry_path).unwrap();
        fs::write(&marker, b"fail confirmation once").unwrap();
        assert!(
            crate::try_mutate_scheduler_prefs(&project_path, |_| Ok(())).is_err(),
            "a retry cannot ACK an unchanged logical value before confirming registry durability"
        );
        assert_eq!(fs::read(&registry_path).unwrap(), committed);
        let (replayed, ()) = crate::try_mutate_scheduler_prefs(&project_path, |_| Ok(())).unwrap();
        assert_eq!(
            replayed.agent_roster.unwrap().members[0].name,
            "Committed Cedar"
        );
        assert_eq!(fs::read(&registry_path).unwrap(), committed);
        drop(failure);
    }

    #[test]
    fn recovery_floor_conflicts_require_exact_status_cas_and_preserve_quarantine_bytes() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, path, original) = source();
        ensure_active_for_project(&root).unwrap();
        let registry_before = fs::read(super::path()).unwrap();
        let canonical_before = fs::read(&path).unwrap();
        let floor = path.with_extension("committed.json");
        let unknown = "unknown recovery floor\n";
        fs::write(&floor, unknown).unwrap();
        let observed = status(None).unwrap();
        let status_json = serde_json::to_value(&observed).unwrap();
        assert_eq!(
            status_json["projects"][0]["floor_conflict"], true,
            "status must expose the unknown recovery floor instead of silently replacing it"
        );
        assert!(crate::load_scheduler_prefs(&path).is_err());
        assert!(crate::agent_names::read_project_roster(
            &root,
            &gwt_core::paths::gwt_sessions_dir()
        )
        .is_err());
        assert_eq!(fs::read(&path).unwrap(), canonical_before);
        assert_eq!(fs::read_to_string(&floor).unwrap(), unknown);
        let stale = recovery_request(&observed, "stale-floor-observation");
        assert!(reconcile(&stale).is_err());
        assert_eq!(fs::read(super::path()).unwrap(), registry_before);
        assert_eq!(fs::read_to_string(&floor).unwrap(), unknown);
        let exact = recovery_request(&observed, &fingerprint(unknown));
        let restored = reconcile(&exact).unwrap();
        assert_eq!(restored.phase, RegistryPhase::Active);
        assert_eq!(fs::read(&floor).unwrap(), canonical_before);
        let quarantines: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .contains("registry-quarantine")
            })
            .collect();
        assert!(quarantines
            .iter()
            .any(|path| fs::read_to_string(path).unwrap() == unknown));
        // A known before generation is legitimate replay, not an unknown conflict.
        fs::write(&path, &original).unwrap();
        fs::write(&floor, original).unwrap();
        crate::agent_names::read_project_roster(&root, &gwt_core::paths::gwt_sessions_dir())
            .unwrap();
        assert_eq!(fs::read(&path).unwrap(), canonical_before);
        assert_eq!(fs::read(&floor).unwrap(), canonical_before);
    }

    #[test]
    fn prepared_fenced_source_has_explicit_floor_recovery_before_activation() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, path, _) = source();
        let floor = path.with_extension("committed.json");
        let fail_once = floor.with_extension("parent-sync-fail-once");
        fs::write(&fail_once, b"fail once").unwrap();
        let failure =
            ScopedEnvOverride::set("GWT_TEST_FAIL_ISSUE_MONITOR_PREFS_PARENT_SYNC_ONCE", &floor);
        assert!(ensure_active_for_project(&root).is_err());
        drop(failure);
        let before = status(None).unwrap();
        assert_eq!(before.phase, RegistryPhase::Prepared);
        let canonical: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(canonical["schema_version"], 2);
        let unknown = "unknown floor after the canonical fence\n";
        fs::write(&floor, unknown).unwrap();
        let observed = status(None).unwrap();
        let status_json = serde_json::to_value(&observed).unwrap();
        assert_eq!(status_json["projects"][0]["floor_conflict"], true);
        assert!(ensure_active_for_project(&root).is_err());
        assert_eq!(status(None).unwrap().phase, RegistryPhase::Prepared);
        assert!(reconcile(&recovery_request(&observed, "stale")).is_err());
        let restored = reconcile(&recovery_request(&observed, &fingerprint(unknown))).unwrap();
        assert_eq!(restored.phase, RegistryPhase::Active);
        assert_eq!(fs::read(&path).unwrap(), fs::read(&floor).unwrap());
        let quarantine = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .contains("registry-quarantine")
            })
            .expect("the explicitly replaced floor remains quarantined");
        assert_eq!(fs::read_to_string(quarantine).unwrap(), unknown);
    }
    #[test]
    fn late_legacy_enrollment_fences_before_active_and_cannot_refresh_an_old_active_source() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (a_root, a_path, a_original) = source();
        ensure_active_for_project(&a_root).unwrap();
        let a_committed = fs::read(&a_path).unwrap();
        let b_root = home.path().join("late-project-b");
        fs::create_dir_all(&b_root).unwrap();
        let b_path = crate::scheduler_prefs_path_for_repo_path(&b_root);
        fs::create_dir_all(b_path.parent().unwrap()).unwrap();
        let source_bytes = serde_json::to_vec(&SchedulerPrefs::default()).unwrap();
        fs::write(&b_path, &source_bytes).unwrap();
        let b_floor = b_path.with_extension("committed.json");
        fs::write(&b_floor, source_bytes).unwrap();
        fs::write(
            b_floor.with_extension("parent-sync-fail-once"),
            b"fail once",
        )
        .unwrap();
        let failure = ScopedEnvOverride::set(
            "GWT_TEST_FAIL_ISSUE_MONITOR_PREFS_PARENT_SYNC_ONCE",
            &b_floor,
        );
        assert!(ensure_active_for_project(&b_root).is_err());
        drop(failure);
        assert_eq!(
            status(None).unwrap().phase,
            RegistryPhase::Prepared,
            "a late legacy source cannot grant common admission before both schema fences finish"
        );
        let mut drift: serde_json::Value = serde_json::from_str(&a_original).unwrap();
        drift["enabled"] = serde_json::json!(true);
        let drift = serde_json::to_string(&drift).unwrap();
        fs::write(&a_path, &drift).unwrap();
        let key = source_key(&a_path).unwrap();
        let observed = status(Some(&key)).unwrap();
        assert_eq!(
            observed.projects[0].recovery_action,
            Some(RegistryReconcileAction::QuarantineReplayMirror)
        );
        let floor_hash = raw_hash(
            raw(&a_path.with_extension("committed.json"))
                .unwrap()
                .as_deref(),
        );
        let mut request = recovery_request(&observed, &floor_hash);
        request.action = RegistryReconcileAction::RefreshPreparedSource;
        let before = fs::read(super::path()).unwrap();
        assert!(
            reconcile(&request).is_err(),
            "Prepared does not turn an old Active source back into an import authority"
        );
        assert_eq!(fs::read(super::path()).unwrap(), before);
        assert_eq!(fs::read_to_string(&a_path).unwrap(), drift);
        request.action = RegistryReconcileAction::QuarantineReplayMirror;
        assert_eq!(reconcile(&request).unwrap().phase, RegistryPhase::Active);
        assert_eq!(fs::read(&a_path).unwrap(), a_committed);
        assert_eq!(fs::read(&b_path).unwrap(), fs::read(&b_floor).unwrap());
        let quarantine = fs::read_dir(a_path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .contains("registry-quarantine")
            })
            .unwrap();
        assert_eq!(fs::read_to_string(quarantine).unwrap(), drift);
    }

    #[test]
    fn ordinary_cli_writer_preflights_late_source_before_taking_its_prefs_lock() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (a_root, a_path, _) = source();
        ensure_active_for_project(&a_root).unwrap();
        let a_token = crate::load_scheduler_prefs(&a_path).unwrap().config_token();
        let b_root = home.path().join("late-project-b");
        fs::create_dir_all(&b_root).unwrap();
        let b_path = crate::scheduler_prefs_path_for_repo_path(&b_root);
        fs::create_dir_all(b_path.parent().unwrap()).unwrap();
        let original = serde_json::to_vec(&SchedulerPrefs::default()).unwrap();
        fs::write(&b_path, &original).unwrap();
        let before = fs::read(super::path()).unwrap();
        let mut called = false;
        gwt_agent::with_session_path_lease(
            &gwt_core::paths::gwt_sessions_dir(),
            "late-enrollment-guard",
            |_| {
                let result = crate::try_mutate_scheduler_prefs(&b_path, |_| {
                    called = true;
                    Ok(())
                });
                assert!(
                    result.is_err(),
                    "unknown legacy enrollment must wait until the held Session lease is released"
                );
                Ok(())
            },
        )
        .unwrap();
        assert!(!called);
        assert_eq!(fs::read(super::path()).unwrap(), before);
        assert_eq!(fs::read(&b_path).unwrap(), original);
        let (saved, ()) = crate::try_mutate_scheduler_prefs(&b_path, |prefs| {
            prefs.enabled = true;
            Ok(())
        })
        .unwrap();
        assert!(
            saved.enabled,
            "ordinary CLI writes enroll automatically without a GUI-only detour"
        );
        let raw: serde_json::Value = serde_json::from_slice(&fs::read(&b_path).unwrap()).unwrap();
        assert_eq!(raw["schema_version"], 2);
        assert_eq!(
            fs::read(&b_path).unwrap(),
            fs::read(b_path.with_extension("committed.json")).unwrap()
        );
        assert_eq!(
            crate::load_scheduler_prefs(&a_path).unwrap().config_token(),
            a_token,
            "enrolling a rosterless project does not edit global people or their saved core"
        );
    }

    // Insert these tests into agent_registry.rs::tests. They use only the existing
    // source fixture and existing durable-writer parent-sync fault injection.

    #[test]
    fn prepared_schema1_drift_requires_exact_refresh_before_all_sources_activate() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (a_root, a_path, a_raw) = source();
        let b_root = home.path().join("project-b");
        fs::create_dir_all(&b_root).unwrap();
        let b_path = crate::scheduler_prefs_path_for_repo_path(&b_root);
        fs::create_dir_all(b_path.parent().unwrap()).unwrap();
        let mut b: serde_json::Value = serde_json::from_str(&a_raw).unwrap();
        b["agent_roster"]["members"][0]["agent_member_id"] =
            serde_json::json!("b4263a32-14e9-4bb0-ab78-ec3d4816e811");
        b["agent_roster"]["members"][0]["name"] = serde_json::json!("Birch");
        let b_raw = serde_json::to_string_pretty(&b).unwrap();
        fs::write(&b_path, &b_raw).unwrap();
        fs::write(b_path.with_extension("committed.json"), &b_raw).unwrap();
        let (fenced, unfenced) = if source_key(&a_path) < source_key(&b_path) {
            (&a_path, &b_path)
        } else {
            (&b_path, &a_path)
        };
        // Stop after the first canonical rename; the next source remains schema1.
        let marker = fenced.with_extension("parent-sync-fail-once");
        fs::write(&marker, b"fail canonical sync once").unwrap();
        let failure =
            ScopedEnvOverride::set("GWT_TEST_FAIL_ISSUE_MONITOR_PREFS_PARENT_SYNC_ONCE", fenced);
        assert!(ensure_active_for_project(&a_root).is_err());
        drop(failure);
        assert_eq!(status(None).unwrap().phase, RegistryPhase::Prepared);
        let key = source_key(unfenced).unwrap();
        let aliases = load().unwrap().unwrap().sources[&key].aliases.clone();
        let unfenced_before = fs::read_to_string(unfenced).unwrap();
        let mut drift: serde_json::Value = serde_json::from_str(&unfenced_before).unwrap();
        assert_eq!(drift["schema_version"], 1);
        drift["agent_roster"]["revision"] = serde_json::json!(2);
        drift["agent_roster"]["members"][0]["name"] = serde_json::json!("Drifted Cedar");
        let drift = serde_json::to_string_pretty(&drift).unwrap();
        fs::write(unfenced, &drift).unwrap();
        let registry_before = fs::read(super::path()).unwrap();
        let fenced_before = fs::read(fenced).unwrap();
        assert!(ensure_active_for_project(&a_root).is_err());
        assert_eq!(fs::read(super::path()).unwrap(), registry_before);
        assert_eq!(fs::read(fenced).unwrap(), fenced_before);
        assert_eq!(fs::read_to_string(unfenced).unwrap(), drift);
        let observed = status(Some(&key)).unwrap();
        let row = &observed.projects[0];
        assert!(row.conflict);
        assert_eq!(
            row.recovery_action,
            Some(RegistryReconcileAction::RefreshPreparedSource)
        );
        let request = RegistryReconcileRequest {
            expected_phase: observed.phase,
            expected_registry_revision: observed.registry_revision,
            source_key: key.clone(),
            expected_transaction_id: row.transaction_id.clone(),
            expected_source_sha256: row.observed_sha256.clone(),
            expected_floor_sha256: Some(row.floor_observed_sha256.clone()),
            action: RegistryReconcileAction::RefreshPreparedSource,
        };
        let mut stale = request.clone();
        stale.expected_transaction_id.push_str("-stale");
        assert!(reconcile(&stale).is_err());
        assert_eq!(fs::read(super::path()).unwrap(), registry_before);
        assert_eq!(fs::read_to_string(unfenced).unwrap(), drift);
        assert_eq!(reconcile(&request).unwrap().phase, RegistryPhase::Active);
        let active = load().unwrap().unwrap();
        assert_eq!(active.sources[&key].aliases, aliases);
        let imported = crate::agent_registry_import::load().unwrap().unwrap();
        assert!(imported.sources[&key]
            .previous_snapshots
            .iter()
            .any(|snapshot| snapshot.preferences_json == unfenced_before));
        assert!(crate::load_scheduler_prefs(unfenced)
            .unwrap()
            .agent_roster
            .unwrap()
            .members
            .iter()
            .any(|member| member.name == "Drifted Cedar"));
        for path in [&a_path, &b_path] {
            for mirror in [path.clone(), path.with_extension("committed.json")] {
                let raw: serde_json::Value =
                    serde_json::from_slice(&fs::read(mirror).unwrap()).unwrap();
                assert_eq!(raw["schema_version"], 2);
            }
        }
    }

    #[test]
    fn active_unknown_canonical_requires_fresh_cas_and_quarantines_exact_bytes() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, path, _) = source();
        ensure_active_for_project(&root).unwrap();
        let registry_before = fs::read(super::path()).unwrap();
        let canonical_before = fs::read(&path).unwrap();
        let floor_path = path.with_extension("committed.json");
        let floor_before = fs::read(&floor_path).unwrap();
        let unknown = "unrecognized execution mirror\n";
        fs::write(&path, unknown).unwrap();
        let observed = status(None).unwrap();
        let row = &observed.projects[0];
        assert!(row.conflict);
        assert_eq!(
            row.recovery_action,
            Some(RegistryReconcileAction::QuarantineReplayMirror)
        );
        assert!(!serde_json::to_string(&observed)
            .unwrap()
            .contains("unrecognized execution mirror"));
        assert!(crate::load_scheduler_prefs(&path).is_err());
        assert!(crate::agent_names::read_project_roster(
            &root,
            &gwt_core::paths::gwt_sessions_dir()
        )
        .is_err());
        let request = recovery_request(&observed, &row.floor_observed_sha256);
        let mut stale = request.clone();
        stale.expected_registry_revision -= 1;
        assert!(reconcile(&stale).is_err());
        assert_eq!(fs::read(super::path()).unwrap(), registry_before);
        assert_eq!(fs::read_to_string(&path).unwrap(), unknown);
        assert_eq!(fs::read(&floor_path).unwrap(), floor_before);
        let changed_unknown = "changed execution mirror after status\n";
        fs::write(&path, changed_unknown).unwrap();
        assert!(
            reconcile(&request).is_err(),
            "an inspected source hash cannot authorize replacing newer bytes"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), changed_unknown);
        assert_eq!(fs::read(super::path()).unwrap(), registry_before);
        let fresh = status(None).unwrap();
        let exact = recovery_request(&fresh, &fresh.projects[0].floor_observed_sha256);
        assert_eq!(reconcile(&exact).unwrap().phase, RegistryPhase::Active);
        assert_eq!(fs::read(super::path()).unwrap(), registry_before);
        assert_eq!(fs::read(&path).unwrap(), canonical_before);
        assert_eq!(fs::read(&floor_path).unwrap(), floor_before);
        assert!(fs::read_dir(path.parent().unwrap()).unwrap().any(|entry| {
            let path = entry.unwrap().path();
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .contains("registry-quarantine")
                && fs::read_to_string(path).unwrap() == changed_unknown
        }));
        assert!(crate::load_scheduler_prefs(&path).is_ok());
    }

    #[test]
    fn active_collision_import_keeps_same_names_and_source_qualified_old_ids_distinct() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (a_root, a_path, a_raw) = source();
        let b_root = home.path().join("project-b");
        fs::create_dir_all(&b_root).unwrap();
        let b_path = crate::scheduler_prefs_path_for_repo_path(&b_root);
        fs::create_dir_all(b_path.parent().unwrap()).unwrap();
        let old_id = "a4263a32-14e9-4bb0-ab78-ec3d4816e811";
        let mut originals = Vec::new();
        for (path, model) in [(&a_path, "model-a"), (&b_path, "model-b")] {
            let mut raw: serde_json::Value = serde_json::from_str(&a_raw).unwrap();
            raw["launch_profiles"] = serde_json::json!([{
                "agent_id":"codex", "agent_member_id":old_id, "model":model
            }]);
            let raw = serde_json::to_string_pretty(&raw).unwrap();
            fs::write(path, &raw).unwrap();
            fs::write(path.with_extension("committed.json"), &raw).unwrap();
            originals.push((source_key(path).unwrap(), raw));
        }
        ensure_active_for_project(&a_root).unwrap();
        let a_id = resolve_member_id(&a_root, old_id).unwrap();
        let b_id = resolve_member_id(&b_root, old_id).unwrap();
        assert_ne!(
            a_id, b_id,
            "same old UUIDs from different sources are different people"
        );
        assert_ne!(a_id, old_id);
        assert_ne!(b_id, old_id);
        let a = crate::load_scheduler_prefs(&a_path).unwrap();
        let b = crate::load_scheduler_prefs(&b_path).unwrap();
        assert_eq!(a.agent_roster, b.agent_roster);
        let members = &a.agent_roster.as_ref().unwrap().members;
        assert_eq!(members.len(), 2);
        assert!(members.iter().all(|member| member.name == "Cedar"));
        let a_profile = &a.launch_profile_pool()[0];
        let b_profile = &b.launch_profile_pool()[0];
        assert_eq!(a_profile.agent_member_id.as_ref(), Some(&a_id));
        assert_eq!(b_profile.agent_member_id.as_ref(), Some(&b_id));
        assert_eq!(a_profile.model.as_deref(), Some("model-a"));
        assert_eq!(b_profile.model.as_deref(), Some("model-b"));
        let imports = crate::agent_registry_import::load().unwrap().unwrap();
        for (key, original) in originals {
            assert_eq!(imports.sources[&key].preferences_json, original);
        }
        let committed = fs::read(super::path()).unwrap();
        ensure_active_for_project(&b_root).unwrap();
        assert_eq!(resolve_member_id(&a_root, old_id).unwrap(), a_id);
        assert_eq!(resolve_member_id(&b_root, old_id).unwrap(), b_id);
        assert_eq!(fs::read(super::path()).unwrap(), committed);
    }

    #[test]
    fn running_version_reads_a_migrated_monitor_generation_once() {
        use std::{cell::Cell, rc::Rc};

        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, path, _) = source();
        ensure_active_for_project(&root).unwrap();
        crate::machine_agent_settings::ensure_migrated().unwrap();
        let expected = crate::load_scheduler_prefs(&path).unwrap();
        let count = Rc::new(Cell::new(0));
        let observed = Rc::clone(&count);
        set_unlocked_read_observer_for_test(Some(Rc::new(move || {
            observed.set(observed.get() + 1)
        })));
        let result = crate::scheduler::load_scheduler_prefs_for_running_version(&path);
        set_unlocked_read_observer_for_test(None);
        assert_eq!(result.unwrap(), expected);
        assert_eq!(count.get(), 1);
    }

    /// Time used up before the read is not a change during it.
    #[test]
    fn a_read_out_of_time_does_not_blame_a_change() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, path, _) = source();
        ensure_active_for_project(&root).unwrap();
        let _expired = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
            gwt_core::operation_deadline::now(),
        );
        let error = read_project_with_cache(&path, &Mutex::default()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert_eq!(
            error.to_string(),
            "Reading the Agent registry ran out of time; retry the same operation"
        );
    }

    #[test]
    fn unchanged_project_read_reuses_proof_but_detects_changed_mirror_bytes() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, path, _) = source();
        ensure_active_for_project(&root).unwrap();
        let cache = Mutex::default();
        let before = read_project_with_cache(&path, &cache).unwrap().unwrap();
        take_registry_io_for_test();
        assert_eq!(
            read_project_with_cache(&path, &cache).unwrap(),
            Some(before)
        );
        assert_eq!(take_registry_io_for_test().mirror_decodes, 0);

        let floor = path.with_extension("committed.json");
        let mut bytes = fs::read(&floor).unwrap();
        bytes[0] = b'!';
        fs::write(floor, bytes).unwrap();
        assert!(read_project_with_cache(&path, &cache)
            .unwrap_err()
            .to_string()
            .contains("floor conflict"));
    }

    /// Issue #8121: a host that reads its open projects in turn proves each
    /// generation once, and a change to one is read without losing the others.
    #[test]
    fn projects_read_in_turn_each_keep_their_proof() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (first_root, first_path, raw) = source();
        let paths = [None, Some("second"), Some("third")].map(|name| {
            let Some(name) = name else {
                ensure_active_for_project(&first_root).unwrap();
                return first_path.clone();
            };
            let root = gwt_core::paths::gwt_home().join(name);
            fs::create_dir_all(&root).unwrap();
            let path = crate::scheduler_prefs_path_for_repo_path(&root);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, &raw).unwrap();
            fs::write(path.with_extension("committed.json"), &raw).unwrap();
            ensure_active_for_project(&root).unwrap();
            path
        });
        let cache = Mutex::default();
        let read = |path: &PathBuf| read_project_with_cache(path, &cache).unwrap().unwrap();
        let first = paths.each_ref().map(read);
        take_registry_io_for_test();
        let second = paths.each_ref().map(read);
        assert_eq!(second, first);
        assert_eq!(take_registry_io_for_test().mirror_decodes, 0);

        let changed = &paths[1];
        crate::try_mutate_scheduler_prefs(changed, |prefs| {
            prefs.merged_issues.push(8121);
            Ok(())
        })
        .unwrap();
        assert!(read(changed).merged_issues.contains(&8121));
        assert_eq!(read(&paths[0]), first[0]);
        assert_eq!(read(&paths[2]), first[2]);
    }

    /// Issue #8631: the host and each daemon read them whole every few seconds
    /// to find that they are the same.
    #[test]
    fn an_unchanged_generation_is_not_read_again() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, path, _) = source();
        ensure_active_for_project(&root).unwrap();
        let key = source_key(&path).unwrap();
        let floor = path.with_extension("committed.json");
        let files = [super::path(), record_path(&key), path.clone(), floor];
        let age = |file: &PathBuf| {
            let hour_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
            if let Ok(file) = fs::File::options().write(true).open(file) {
                file.set_modified(hour_ago).unwrap();
            }
        };
        let cache = Mutex::default();
        let read = || {
            RAW_READS.with(|reads| reads.set(0));
            let prefs = read_project_with_cache(&path, &cache);
            (prefs, RAW_READS.with(std::cell::Cell::get))
        };
        files.iter().for_each(age);
        let (first, reads) = read();
        assert!(reads > 0);
        let (second, reads) = read();
        assert_eq!((second.unwrap(), reads), (first.unwrap(), 0));

        // The same length and, once aged, the same times: another file.
        for file in files.iter().filter(|file| file.exists()) {
            let text = fs::read(file).unwrap();
            let written = file.with_extension("new");
            fs::write(&written, text).unwrap();
            fs::rename(&written, file).unwrap();
            age(file);
            assert!(read().1 > 0, "{file:?}");
            assert_eq!(read().1, 0, "{file:?}");
        }
        crate::try_mutate_scheduler_prefs(&path, |prefs| {
            prefs.merged_issues.push(8631);
            Ok(())
        })
        .unwrap();
        let (changed, _) = read();
        assert!(changed.unwrap().unwrap().merged_issues.contains(&8631));
        fs::write(&path, "{").unwrap();
        assert!(read().0.is_err());
    }

    #[test]
    fn proven_reads_drop_the_project_read_longest_ago() {
        let mut reads = ProvenReads::default();
        let path = |index: usize| PathBuf::from(format!("/project-{index}"));
        let insert = |reads: &mut ProvenReads, index: usize| {
            reads.insert(ProvenProjectRead {
                path: path(index),
                generation: (String::new(), None),
                mirror: String::new(),
                prefs: SchedulerPrefs::default(),
                files: None,
            });
        };
        for index in 0..PROVEN_PROJECT_READS {
            insert(&mut reads, index);
        }
        assert!(reads.get(&path(0)).is_some());
        insert(&mut reads, PROVEN_PROJECT_READS);
        assert!(reads.get(&path(0)).is_some());
        assert!(reads.get(&path(1)).is_none());
        assert_eq!(reads.0.len(), PROVEN_PROJECT_READS);
    }

    #[test]
    fn lock_free_reader_retries_when_two_commits_follow_its_source_read() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, path, _) = source();
        ensure_active_for_project(&root).unwrap();
        let before = crate::load_scheduler_prefs(&path).unwrap();
        let before_revision = status(None).unwrap().registry_revision;
        let committed = std::rc::Rc::new(std::cell::Cell::new(0));
        let committed_by_observer = committed.clone();
        let writer_path = path.clone();
        READ_PROJECT_AFTER_SOURCE.with(|slot| {
            assert!(slot.borrow().is_none());
            *slot.borrow_mut() = Some(Box::new(move || {
                for (index, name) in ["Cedar after one commit", "Cedar after two commits"]
                    .into_iter()
                    .enumerate()
                {
                    crate::try_mutate_scheduler_prefs(&writer_path, |prefs| {
                        prefs.agent_roster.as_mut().unwrap().members[0].name = name.into();
                        prefs.merged_issues.push(index as u64 + 100);
                        Ok(())
                    })
                    .unwrap();
                    committed_by_observer.set(committed_by_observer.get() + 1);
                }
            }));
        });
        let after = crate::load_scheduler_prefs(&path).unwrap();
        assert_eq!(committed.get(), 2);
        assert_eq!(status(None).unwrap().registry_revision, before_revision + 2);
        assert_eq!(
            after.agent_roster.as_ref().unwrap().members[0].name,
            "Cedar after two commits",
            "a reader retries its whole snapshot after crossing multiple commit generations",
        );
        assert_ne!(after.config_token(), before.config_token());
        READ_PROJECT_AFTER_SOURCE.with(|slot| assert!(slot.borrow().is_none()));
    }
    #[test]
    fn schema2_cutover_preserves_the_unmigrated_machine_manual_policy() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, source_path, _) = source();
        let mut old: serde_json::Value =
            serde_json::from_slice(&fs::read(&source_path).unwrap()).unwrap();
        old.as_object_mut().unwrap().remove("agent_roster");
        old["max_active_agents"] = serde_json::json!(5);
        old["enabled"] = serde_json::json!(true);
        old["max_active_agents_mode"] = serde_json::json!("manual");
        old["max_active_last_change"] = serde_json::json!({
            "changed_at":"2026-10-01T00:00:00Z", "source":"json_operation", "max_active_agents_override":5
        });
        fs::write(&source_path, serde_json::to_vec_pretty(&old).unwrap()).unwrap();
        assert!(crate::machine_agent_settings::load().unwrap().is_none());
        ensure_active_for_project(&root).unwrap();
        let policy = crate::machine_agent_settings::ensure_migrated().unwrap();
        assert_eq!(policy.mode, crate::scheduler::SchedulerMaxActiveMode::Manual,
            "the shared ownership fence must preserve legacy machine policy before schema2 excludes legacy discovery");
        assert_eq!(policy.manual_limit, Some(5));
        assert_eq!(
            policy
                .last_change
                .as_ref()
                .unwrap()
                .max_active_agents_override,
            Some(5)
        );
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&fs::read(&source_path).unwrap()).unwrap()
                ["schema_version"],
            2
        );
        let before = crate::load_scheduler_prefs(&source_path).unwrap();
        let disabled = crate::scheduler::disable_scheduler_during_recovery(
            &source_path,
            Some(&before.config_token()),
            || true,
        )
        .expect("OFF recovery must commit through the active registry");
        assert!(!disabled.enabled);
        assert_eq!(crate::load_scheduler_prefs(&source_path).unwrap(), disabled);
    }
    #[test]
    fn sparse_selection_fences_the_saved_core_outside_its_project_pool() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, a_path, _) = source();
        let mut a: serde_json::Value = serde_json::from_slice(&fs::read(&a_path).unwrap()).unwrap();
        a["launch_profiles"] = serde_json::json!([{
            "agent_id":"codex", "agent_member_id":"a4263a32-14e9-4bb0-ab78-ec3d4816e811", "model":"observed-core"
        }]);
        fs::write(&a_path, serde_json::to_vec(&a).unwrap()).unwrap();
        let b_root = home.path().join("project-b");
        fs::create_dir_all(&b_root).unwrap();
        let b_path = crate::scheduler_prefs_path_for_repo_path(&b_root);
        fs::create_dir_all(b_path.parent().unwrap()).unwrap();
        fs::write(
            &b_path,
            serde_json::to_vec(&SchedulerPrefs::default()).unwrap(),
        )
        .unwrap();
        ensure_active_for_project(&root).unwrap();
        let observed = crate::load_scheduler_prefs(&b_path).unwrap();
        assert!(observed.launch_profile_pool().is_empty());
        let id = &observed.agent_roster.as_ref().unwrap().members[0].agent_member_id;
        let patch =
            serde_json::from_value(serde_json::json!({"agent_id":"codex","agent_member_id":id}))
                .unwrap();
        let request =
            crate::scheduler::SchedulerProfilesSetRequest::capture(&observed, vec![patch]).unwrap();
        crate::try_mutate_scheduler_prefs(&b_path, |prefs| {
            prefs.merged_issues.push(77);
            Ok(())
        })
        .unwrap();
        assert!(
            request
                .resolve(&crate::load_scheduler_prefs(&b_path).unwrap())
                .is_ok(),
            "project runtime changes do not invalidate a saved-core observation"
        );
        crate::try_mutate_scheduler_prefs(&a_path, |prefs| {
            let mut profiles = prefs.launch_profile_pool();
            profiles[0].model = Some("new-global-core".into());
            profiles[0].codex_speed = gwt_agent::CodexSpeed::Ultrafast;
            prefs.set_launch_profile_pool(profiles);
            Ok(())
        })
        .unwrap();
        let latest = crate::load_scheduler_prefs(&b_path).unwrap();
        assert_eq!(latest.launch_profile_pool(), observed.launch_profile_pool());
        let core = SessionMemberSnapshot::load()
            .unwrap()
            .implementation_core(id)
            .unwrap()
            .0;
        assert_eq!(
            serde_json::to_value(core).unwrap()["codex_speed"],
            "ultrafast",
            "Codex speed belongs to the common saved core"
        );
        assert!(request.resolve(&latest).is_err(),
            "a daemon cannot ACK a new inherited core while the CLI reconstructs its response from the old core");
    }
    #[test]
    fn formal_provider_only_write_binds_before_committing_its_requested_core() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, a_path, _) = source();
        let mut a: serde_json::Value = serde_json::from_slice(&fs::read(&a_path).unwrap()).unwrap();
        a["launch_profiles"] = serde_json::json!([{
            "agent_id":"codex", "agent_member_id":"a4263a32-14e9-4bb0-ab78-ec3d4816e811",
            "model":"old-global-core", "skip_permissions":false
        }]);
        fs::write(&a_path, serde_json::to_vec(&a).unwrap()).unwrap();
        let b_root = home.path().join("project-b");
        fs::create_dir_all(&b_root).unwrap();
        let b_path = crate::scheduler_prefs_path_for_repo_path(&b_root);
        fs::create_dir_all(b_path.parent().unwrap()).unwrap();
        fs::write(
            &b_path,
            serde_json::to_vec(&SchedulerPrefs::default()).unwrap(),
        )
        .unwrap();
        ensure_active_for_project(&root).unwrap();
        let before_a = crate::load_scheduler_prefs(&a_path).unwrap();
        let a_bytes = fs::read(&a_path).unwrap();
        let person = before_a.launch_profile_pool()[0]
            .agent_member_id
            .clone()
            .unwrap();
        assert!(crate::load_scheduler_prefs(&b_path)
            .unwrap()
            .launch_profile_pool()
            .is_empty());
        let (saved, ()) = crate::try_mutate_scheduler_prefs(&b_path, |prefs| {
            let profile = serde_json::from_value(serde_json::json!({
                "agent_id":"codex", "model":"new-global-core", "skip_permissions":true
            }))
            .unwrap();
            prefs.set_launch_profile_pool(vec![profile]);
            Ok(())
        })
        .unwrap();
        let profile = &saved.launch_profile_pool()[0];
        assert_eq!(profile.model.as_deref(), Some("new-global-core"),
            "a successful canonical writer must not discard its requested model while binding the person");
        assert_eq!(profile.agent_member_id.as_ref(), Some(&person));
        assert!(profile.skip_permissions);
        let b = crate::load_scheduler_prefs(&b_path).unwrap();
        assert_eq!(b.launch_profile_pool(), saved.launch_profile_pool());
        let after_a = crate::load_scheduler_prefs(&a_path).unwrap();
        assert_eq!(
            after_a.launch_profile_pool()[0].model.as_deref(),
            Some("new-global-core")
        );
        assert!(
            !after_a.launch_profile_pool()[0].skip_permissions,
            "another project's execution permission is never part of the common saved core"
        );
        assert_eq!(fs::read(&a_path).unwrap(), a_bytes);
    }

    fn rewrite_pm_assignment(
        root: &Path,
        member_id: &str,
        rewrite: impl FnOnce(&mut crate::agent_names::AgentMemberAssignment),
    ) {
        let key = gwt_core::paths::project_scope_hash(root);
        let mut registry = load().unwrap().unwrap();
        let mut assignment = project_assignment(&registry, key.as_str(), member_id)
            .cloned()
            .expect("PM assignment");
        rewrite(&mut assignment);
        set_project_assignment(&mut registry, key.as_str(), member_id, Some(assignment));
        save(&registry).unwrap();
    }

    /// A project that has never had a PM: no registration, no selection.
    fn fresh_pm_project(name: &str) -> (PathBuf, PathBuf) {
        let root = gwt_core::paths::gwt_home().join(name);
        fs::create_dir_all(&root).unwrap();
        let worktree = crate::pm_registry::pm_worktree_path_for_repo_path(&root);
        fs::create_dir_all(&worktree).unwrap();
        (root, worktree)
    }

    /// Issue #7731 AC-2/AC-3: the agent designated in the first-run setup
    /// becomes the PM of a project that has not chosen one. A new agent
    /// joins the ledger under the given name, and the next project gets the
    /// same member even after a rename.
    #[test]
    fn first_pm_reservation_uses_the_designated_new_agent() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let sessions = gwt_core::paths::gwt_sessions_dir();
        crate::first_run_setup::save_designation(&crate::first_run_setup::PmDesignation {
            member_id: None,
            name: "Aoi".into(),
        })
        .unwrap();

        // Two projects hold a PM at once below.
        measured_machine_budget(4);
        let (root, worktree) = fresh_pm_project("designated-one");
        let first = reserve_new_pm_member(&root, &sessions, &worktree, "one").unwrap();
        assert_eq!(first.member.name, "Aoi");
        assert!(first.member.pm_eligible);
        let member_id = first.member.agent_member_id.clone();
        assert_eq!(
            crate::first_run_setup::load_designation().unwrap(),
            Some(crate::first_run_setup::PmDesignation {
                member_id: Some(member_id.clone()),
                name: "Aoi".into(),
            })
        );

        let mut registry = load().unwrap().unwrap();
        registry
            .roster
            .as_mut()
            .unwrap()
            .members
            .iter_mut()
            .find(|member| member.agent_member_id == member_id)
            .unwrap()
            .name = "Aoi Renamed".into();
        save(&registry).unwrap();
        let designation = crate::first_run_setup::load_designation().unwrap().unwrap();
        let snapshot = SessionMemberSnapshot::load().unwrap();
        assert_eq!(
            snapshot
                .designated_pm(&designation)
                .map(|member| member.name.as_str()),
            Some("Aoi Renamed")
        );
        let (root, worktree) = fresh_pm_project("designated-two");
        let second = reserve_new_pm_member(&root, &sessions, &worktree, "two").unwrap();
        assert_eq!(second.member.agent_member_id, member_id);
        assert_eq!(load().unwrap().unwrap().roster.unwrap().members.len(), 1);
    }

    /// Issue #8086 AC-3: without a first-run designation, Home names the
    /// ledger PM of an open project instead of leaving the PM unnamed.
    #[test]
    fn home_pm_falls_back_to_the_open_project_ledger_pm_without_a_designation() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let sessions = gwt_core::paths::gwt_sessions_dir();
        measured_machine_budget(4);
        let (root, worktree) = fresh_pm_project("home-pm-fallback");
        let reserved = reserve_new_pm_member(&root, &sessions, &worktree, "one").unwrap();
        let key = gwt_core::paths::project_scope_hash(&root);
        let unopened =
            gwt_core::paths::project_scope_hash(&gwt_core::paths::gwt_home().join("closed"));
        let snapshot = SessionMemberSnapshot::load().unwrap();

        assert_eq!(
            snapshot
                .home_pm(None, &[unopened.clone(), key.clone()])
                .map(|(name, _)| name),
            Some(reserved.member.name.clone())
        );
        assert_eq!(snapshot.home_pm(None, &[unopened]), None);
        let designated = snapshot.home_pm(
            Some(crate::first_run_setup::PmDesignation {
                member_id: None,
                name: "Aoi".into(),
            }),
            &[key],
        );
        assert_eq!(designated.map(|(name, _)| name), Some("Aoi".to_owned()));
    }

    /// Issue #7731: a designation that names nobody usable — the member left
    /// the ledger — leaves the earlier behaviour in place.
    #[test]
    fn first_pm_reservation_ignores_a_designation_nobody_can_fill() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let sessions = gwt_core::paths::gwt_sessions_dir();
        crate::first_run_setup::save_designation(&crate::first_run_setup::PmDesignation {
            member_id: Some("gone".into()),
            name: "Aoi".into(),
        })
        .unwrap();
        let (root, worktree) = fresh_pm_project("designated-gone");
        let prepared = reserve_new_pm_member(&root, &sessions, &worktree, "one").unwrap();
        assert_ne!(prepared.member.name, "Aoi");
        assert!(prepared.member.pm_eligible);
    }

    /// Issue #7472: a PM reservation left behind by a gwtd incarnation that
    /// no longer exists must not wedge every later PM launch. The reserving
    /// host can never cancel or reap it (every cleanup path requires the
    /// exact reserving host), so a fresh NEW launch reconciles it.
    #[test]
    fn reserve_new_pm_member_reconciles_reservation_from_a_dead_host_incarnation() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, session, _) = pm_only_fixture();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let worktree = session.worktree_path.clone();
        let prefs_path = crate::pm_registry::pm_prefs_path_for_repo_path(&root);
        crate::pm_registry::mutate_pm_prefs(&prefs_path, |prefs| prefs.registration = None)
            .unwrap();

        let first = reserve_new_pm_member(&root, &sessions, &worktree, "wedged-attempt").unwrap();
        let member_id = first.member.agent_member_id.clone();

        // Rewrite the durable assignment to the dead incarnation that
        // reserved it: a pid that cannot exist on any supported host.
        rewrite_pm_assignment(&root, &member_id, |assignment| {
            assignment.host_pid = 4_000_000_000;
            assignment.host_started_at = Some(1);
        });

        let prepared =
            reserve_new_pm_member(&root, &sessions, &worktree, "recovery-attempt").unwrap();
        assert_eq!(prepared.member.agent_member_id, member_id);
        let assignment = prepared.member.assignment.expect("new PM assignment");
        assert_eq!(assignment.reservation_id, "recovery-attempt");
        assert_eq!(assignment.host_pid, std::process::id());
        assert_eq!(assignment.session_id, None);

        // The cancelled-unspawned cleanup path still owns this process's own
        // reservation exactly as before.
        assert!(cancel_unspawned_pm_member(
            &root,
            &sessions,
            &member_id,
            "recovery-attempt",
            None,
            None
        )
        .unwrap());
        assert!(reserve_new_pm_member(&root, &sessions, &worktree, "after-cancel").is_ok());
    }

    /// Issue #7472: the reconciliation above must never weaken the guard. A
    /// reservation whose process runs keeps blocking a new PM launch, even
    /// after the machine got another name.
    #[test]
    fn reserve_new_pm_member_retains_live_reservations() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, session, _) = pm_only_fixture();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let worktree = session.worktree_path.clone();
        let prefs_path = crate::pm_registry::pm_prefs_path_for_repo_path(&root);
        crate::pm_registry::mutate_pm_prefs(&prefs_path, |prefs| prefs.registration = None)
            .unwrap();

        let first = reserve_new_pm_member(&root, &sessions, &worktree, "live-attempt").unwrap();
        let member_id = first.member.agent_member_id.clone();
        for host in [crate::process::current_hostname(), "old-name".to_string()] {
            rewrite_pm_assignment(&root, &member_id, |assignment| assignment.host_id = host);
            let error = reserve_new_pm_member(&root, &sessions, &worktree, "second-attempt")
                .err()
                .expect("a live PM reservation must block a new launch");
            assert!(
                error
                    .to_string()
                    .contains("retains a live or unknown reservation"),
                "{error}"
            );
        }
    }

    /// Issue #7543 (FR-001 to FR-003, AC-001): whatever left the assignment
    /// behind, a new PM starts when nothing of the old one runs. A
    /// conversation that is not provably finished stays restorable.
    #[test]
    fn a_new_pm_starts_after_every_way_an_old_one_can_be_left_behind() {
        use gwt_agent::AgentStatus;
        type Left = fn(&mut crate::agent_names::AgentMemberAssignment);
        let gone: Left = |assignment| {
            assignment.host_pid = 4_000_000_000;
            assignment.host_started_at = Some(1);
        };
        let cases: [(&str, AgentStatus, Left, Option<&str>, bool); 9] = [
            // Killed or updated while it ran, and its file never said so.
            ("killed", AgentStatus::Running, gone, None, false),
            ("stopped", AgentStatus::Stopped, gone, None, false),
            (
                "the machine got another name",
                AgentStatus::Stopped,
                |assignment| {
                    assignment.host_id = "old-name".into();
                    assignment.host_pid = 4_000_000_000;
                    assignment.host_started_at = Some(1);
                },
                None,
                true,
            ),
            (
                "no start time was recorded",
                AgentStatus::Running,
                |assignment| {
                    assignment.host_pid = 4_000_000_000;
                    assignment.host_started_at = None;
                },
                None,
                true,
            ),
            (
                "imported without a host",
                AgentStatus::Running,
                |assignment| {
                    assignment.host_id = String::new();
                    assignment.host_pid = 0;
                    assignment.host_started_at = None;
                },
                None,
                true,
            ),
            (
                "the conversation was never bound",
                AgentStatus::Stopped,
                |assignment| {
                    assignment.host_id = "old-name".into();
                    assignment.host_pid = 4_000_000_000;
                    assignment.host_started_at = Some(1);
                    assignment.session_id = None;
                },
                None,
                false,
            ),
            (
                "the Session file is no Session",
                AgentStatus::Stopped,
                gone,
                Some("not a session"),
                true,
            ),
            (
                "this process outlived the PM",
                AgentStatus::Stopped,
                |assignment| {
                    assignment.host_pid = std::process::id();
                    assignment.host_started_at =
                        crate::process::host_process_start_time(std::process::id());
                },
                None,
                true,
            ),
            (
                "this process outlived a lost PM",
                AgentStatus::Running,
                |assignment| {
                    assignment.host_pid = std::process::id();
                    assignment.host_started_at =
                        crate::process::host_process_start_time(std::process::id());
                },
                Some("not a session"),
                true,
            ),
        ];
        let mut wrong = Vec::new();
        for (case, status, left, file, kept) in cases {
            let home = tempfile::tempdir().unwrap();
            let _home = ScopedGwtHome::set(home.path());
            let (root, session, member_id, worktree) = wedged_modern_pm_fixture(status);
            let sessions = gwt_core::paths::gwt_sessions_dir();
            rewrite_pm_assignment(&root, &member_id, left);
            let left = assignment_of(&root, &member_id);
            let session_path = sessions.join(format!("{}.toml", session.id));
            if let Some(file) = file {
                fs::write(&session_path, file).unwrap();
            }
            let bytes = fs::read(&session_path).unwrap();

            let prepared = reserve_new_pm_member(&root, &sessions, &worktree, "recovery-attempt")
                .unwrap_or_else(|error| panic!("{case}: {error}"));
            let assignment = prepared.member.assignment.expect("new PM assignment");
            assert_eq!(assignment.reservation_id, "recovery-attempt", "{case}");
            assert_eq!(assignment.host_pid, std::process::id(), "{case}");
            let record = quarantined_assignment(&root, &member_id).map(|record| record.assignment);
            if record != kept.then_some(left) {
                wrong.push((case, record));
            }
            assert_eq!(fs::read(&session_path).unwrap(), bytes, "{case}");
        }
        assert!(wrong.is_empty(), "{wrong:?}");
    }

    /// Issue #7543: the agent can outlive the gwt process that started it. A
    /// conversation that still runs is never doubled.
    #[test]
    fn a_pm_that_outlived_its_host_keeps_its_place() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, session, member_id, worktree) =
            wedged_modern_pm_fixture(gwt_agent::AgentStatus::Running);
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let mut runtime = gwt_agent::SessionRuntimeState::new(gwt_agent::AgentStatus::Running);
        runtime.child_pid = Some(std::process::id());
        runtime.child_started_at = crate::process::host_process_start_time(std::process::id());
        runtime
            .save(&gwt_agent::runtime_state_path_for_pid(
                &sessions,
                4_000_000_000,
                &session.id,
            ))
            .unwrap();
        // Even its Session file does not matter.
        fs::write(sessions.join(format!("{}.toml", session.id)), "").unwrap();
        let error = reserve_new_pm_member(&root, &sessions, &worktree, "blocked-attempt")
            .err()
            .expect("a running PM must block a new launch");
        assert!(
            error
                .to_string()
                .contains("retains a live or unknown reservation"),
            "{error}"
        );
        assert!(quarantined_assignment(&root, &member_id).is_none());
    }

    fn assignment_of(root: &Path, member_id: &str) -> crate::agent_names::AgentMemberAssignment {
        let key = gwt_core::paths::project_scope_hash(root);
        project_assignment(&load().unwrap().unwrap(), key.as_str(), member_id)
            .cloned()
            .expect("assignment")
    }

    /// Issue #7475 fixture: import the pm-only fixture's stopped PM Session
    /// through the registry migration path so the member holds exactly the
    /// legacy reservation the migration creates (bound Session, no reserving
    /// host), then drop the prefs registration — the state a later launch
    /// observes once the PM pane has been closed.
    fn legacy_pm_fixture() -> (PathBuf, gwt_agent::Session, String) {
        let (root, mut session, _) = pm_only_fixture();
        session.update_status(gwt_agent::AgentStatus::Stopped);
        let sessions = gwt_core::paths::gwt_sessions_dir();
        session.save(&sessions).unwrap();
        crate::agent_names::read_project_roster(&root, &sessions).unwrap();
        let key = gwt_core::paths::project_scope_hash(&root);
        let registry = load().unwrap().unwrap();
        let member = selected_pm_member(&registry, key.as_str()).expect("imported PM member");
        let assignment = member.assignment.clone().expect("legacy assignment");
        assert!(
            assignment.reservation_id.starts_with("pm-legacy:"),
            "{assignment:?}"
        );
        assert_eq!(assignment.session_id.as_deref(), Some(session.id.as_str()));
        assert_eq!(assignment.host_pid, 0);
        let member_id = member.agent_member_id.clone();
        let prefs_path = crate::pm_registry::pm_prefs_path_for_repo_path(&root);
        crate::pm_registry::mutate_pm_prefs(&prefs_path, |prefs| prefs.registration = None)
            .unwrap();
        (root, session, member_id)
    }

    /// Issue #7475: a legacy reservation imported by the registry migration
    /// records no reserving host, so no cancel, reap, or adoption path can
    /// ever release it. When its bound Session is provably finished, a fresh
    /// NEW launch reconciles it instead of wedging every later PM launch.
    #[test]
    fn reserve_new_pm_member_reconciles_dead_legacy_reservation() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, session, member_id) = legacy_pm_fixture();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let worktree = session.worktree_path.clone();

        let prepared =
            reserve_new_pm_member(&root, &sessions, &worktree, "recovery-attempt").unwrap();
        assert_eq!(prepared.member.agent_member_id, member_id);
        let assignment = prepared.member.assignment.expect("new PM assignment");
        assert_eq!(assignment.reservation_id, "recovery-attempt");
        assert_eq!(assignment.session_id, None);
        assert_eq!(assignment.host_pid, std::process::id());
    }

    /// Issue #7542 fixture: reserve a fresh PM assignment, then rewrite it
    /// into the wedged modern shape — bound to the fixture's Session (saved
    /// with `session_status`) and reserved by a host incarnation that no
    /// longer exists (a pid that cannot exist on any supported host). The
    /// prefs registration is cleared, matching the state after the PM pane
    /// of the dead generation was closed.
    fn wedged_modern_pm_fixture(
        session_status: gwt_agent::AgentStatus,
    ) -> (PathBuf, gwt_agent::Session, String, PathBuf) {
        let (root, mut session, _) = pm_only_fixture();
        session.update_status(session_status);
        let sessions = gwt_core::paths::gwt_sessions_dir();
        session.save(&sessions).unwrap();
        let prefs_path = crate::pm_registry::pm_prefs_path_for_repo_path(&root);
        crate::pm_registry::mutate_pm_prefs(&prefs_path, |prefs| prefs.registration = None)
            .unwrap();
        let worktree = session.worktree_path.clone();
        let first = reserve_new_pm_member(&root, &sessions, &worktree, "wedged-attempt").unwrap();
        let member_id = first.member.agent_member_id.clone();
        let session_id = session.id.clone();
        rewrite_pm_assignment(&root, &member_id, |assignment| {
            assignment.host_pid = 4_000_000_000;
            assignment.host_started_at = Some(1);
            assignment.session_id = Some(session_id);
        });
        (root, session, member_id, worktree)
    }

    fn quarantined_assignment(root: &Path, member_id: &str) -> Option<PmQuarantinedAssignment> {
        let key = gwt_core::paths::project_scope_hash(root);
        let registry = load().unwrap().unwrap();
        registry
            .pm_projects
            .get(key.as_str())
            .and_then(|project| project.quarantined_assignments.get(member_id))
            .cloned()
    }

    /// Issue #7542 (R1): a modern Session-bound reservation whose bound
    /// Session is provably finished and whose reserving incarnation is gone
    /// is reconciled by a fresh NEW launch — the class that wedged PM
    /// startup after the 2026-11-17 daemon generation change. The Session
    /// file is never rewritten and nothing is quarantined: the assignment
    /// was provably dead, not merely unknown.
    #[test]
    fn reserve_new_pm_member_reconciles_modern_bound_assignment_for_a_stopped_session() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, session, member_id, worktree) =
            wedged_modern_pm_fixture(gwt_agent::AgentStatus::Stopped);
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let session_path = sessions.join(format!("{}.toml", session.id));
        let session_bytes = fs::read(&session_path).unwrap();

        let prepared =
            reserve_new_pm_member(&root, &sessions, &worktree, "recovery-attempt").unwrap();
        assert_eq!(prepared.member.agent_member_id, member_id);
        let assignment = prepared.member.assignment.expect("new PM assignment");
        assert_eq!(assignment.reservation_id, "recovery-attempt");
        assert_eq!(assignment.session_id, None);
        assert!(quarantined_assignment(&root, &member_id).is_none());
        assert_eq!(fs::read(&session_path).unwrap(), session_bytes);
    }

    /// Issue #7542 (R2): a Session still marked Running is reconciled when
    /// its runtime sidecar carries the exact proof — execution identity,
    /// runtime incarnation, the reserving host's start time, and a child
    /// tree that has exited — and the reserving incarnation is gone.
    #[test]
    fn reserve_new_pm_member_reconciles_running_session_with_exact_runtime_proof() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, session, member_id, worktree) =
            wedged_modern_pm_fixture(gwt_agent::AgentStatus::Running);
        let sessions = gwt_core::paths::gwt_sessions_dir();
        // The fixture Session carries no execution binding, so its exact
        // identity is the absent one; the runtime sidecar proves the rest:
        // the reserving host's start time, a runtime incarnation, and a
        // child tree that has exited.
        let mut stored =
            gwt_agent::Session::load(&sessions.join(format!("{}.toml", session.id))).unwrap();
        stored.execution_binding = None;
        stored.save(&sessions).unwrap();
        let mut runtime = gwt_agent::SessionRuntimeState::new(gwt_agent::AgentStatus::Running);
        runtime.host_started_at = Some(1);
        runtime.runtime_incarnation = Some(1);
        runtime.child_pid = Some(4_000_000_001);
        runtime.child_started_at = Some(1);
        runtime
            .save(&gwt_agent::runtime_state_path_for_pid(
                &sessions,
                4_000_000_000,
                &session.id,
            ))
            .unwrap();

        let prepared =
            reserve_new_pm_member(&root, &sessions, &worktree, "recovery-attempt").unwrap();
        let assignment = prepared.member.assignment.expect("new PM assignment");
        assert_eq!(assignment.reservation_id, "recovery-attempt");
        assert_eq!(assignment.session_id, None);
        assert!(quarantined_assignment(&root, &member_id).is_none());
    }

    /// Issue #7542 (R3): when the Session inventory reports uncertainty and
    /// the reserving incarnation is this live process, nothing is
    /// reconciled or quarantined — the launch keeps blocking.
    #[test]
    fn reserve_new_pm_member_retains_assignment_when_inventory_is_uncertain_and_host_is_live() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, session, member_id, worktree) =
            wedged_modern_pm_fixture(gwt_agent::AgentStatus::Stopped);
        let sessions = gwt_core::paths::gwt_sessions_dir();
        // An unreadable runtime sidecar makes the inventory uncertain.
        let runtime_path =
            gwt_agent::runtime_state_path_for_pid(&sessions, std::process::id(), &session.id);
        fs::create_dir_all(runtime_path.parent().unwrap()).unwrap();
        fs::write(&runtime_path, b"not a runtime state").unwrap();
        let started = crate::process::host_process_start_time(std::process::id()).unwrap();
        rewrite_pm_assignment(&root, &member_id, |assignment| {
            assignment.host_pid = std::process::id();
            assignment.host_started_at = Some(started);
        });
        let error = reserve_new_pm_member(&root, &sessions, &worktree, "blocked-attempt")
            .err()
            .expect("an uncertain inventory with a live incarnation must block");
        assert!(
            error
                .to_string()
                .contains("retains a live or unknown reservation"),
            "{error}"
        );
        assert!(quarantined_assignment(&root, &member_id).is_none());
    }

    /// Issue #7542 (R7): when the recorded pid now belongs to a different
    /// live process (its start time differs), the recorded incarnation is
    /// provably gone and the finished Session's assignment is reconciled.
    #[test]
    fn reserve_new_pm_member_reconciles_when_the_recorded_pid_was_reused() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, _session, member_id, worktree) =
            wedged_modern_pm_fixture(gwt_agent::AgentStatus::Stopped);
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let mut sleeper = gwt_core::process::resolved_command(
            gwt_core::process::ProcessPlanRequest::new("sleep"),
        )
        .expect("sleep resolves")
        .arg("30")
        .spawn()
        .unwrap();
        let sleeper_started = crate::process::host_process_start_time(sleeper.id()).unwrap();
        rewrite_pm_assignment(&root, &member_id, |assignment| {
            assignment.host_pid = sleeper.id();
            assignment.host_started_at = Some(sleeper_started + 999);
        });
        let prepared =
            reserve_new_pm_member(&root, &sessions, &worktree, "recovery-attempt").unwrap();
        let assignment = prepared.member.assignment.expect("new PM assignment");
        assert_eq!(assignment.reservation_id, "recovery-attempt");
        assert!(quarantined_assignment(&root, &member_id).is_none());
        let _ = sleeper.kill();
        let _ = sleeper.wait();
    }

    /// Issue #7542 (R8): a Session that is not provably finished (still
    /// Running, and its unreadable runtime sidecar makes the inventory
    /// uncertain) is not deleted — it is quarantined. The NEW launch
    /// proceeds, the quarantine record preserves the displaced assignment
    /// verbatim, and the Session file stays untouched.
    #[test]
    fn reserve_new_pm_member_quarantines_unprovable_assignment_from_a_dead_incarnation() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, session, member_id, worktree) =
            wedged_modern_pm_fixture(gwt_agent::AgentStatus::Running);
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let runtime_path =
            gwt_agent::runtime_state_path_for_pid(&sessions, 4_000_000_000, &session.id);
        fs::create_dir_all(runtime_path.parent().unwrap()).unwrap();
        fs::write(&runtime_path, b"not a runtime state").unwrap();
        let session_path = sessions.join(format!("{}.toml", session.id));
        let session_bytes = fs::read(&session_path).unwrap();

        let prepared =
            reserve_new_pm_member(&root, &sessions, &worktree, "recovery-attempt").unwrap();
        let assignment = prepared.member.assignment.expect("new PM assignment");
        assert_eq!(assignment.reservation_id, "recovery-attempt");
        assert_eq!(assignment.session_id, None);

        let record = quarantined_assignment(&root, &member_id)
            .expect("the displaced assignment is quarantined, not deleted");
        assert_eq!(record.assignment.reservation_id, "wedged-attempt");
        assert_eq!(
            record.assignment.session_id.as_deref(),
            Some(session.id.as_str())
        );
        assert!(!record.reason.is_empty());
        assert_eq!(fs::read(&session_path).unwrap(), session_bytes);
    }

    /// Issue #7542 (R9): when the prefs registration names the same wedged
    /// Session, the NEW launch clears exactly that registration as part of
    /// reconciling; a registration naming any other Session keeps fencing.
    #[test]
    fn reserve_new_pm_member_clears_registration_for_the_same_wedged_session() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, session, member_id, worktree) =
            wedged_modern_pm_fixture(gwt_agent::AgentStatus::Stopped);
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let prefs_path = crate::pm_registry::pm_prefs_path_for_repo_path(&root);
        let registration = crate::pm_registry::PmRegistration {
            session_id: session.id.clone(),
            agent_id: "claude".into(),
            worktree_path: worktree.to_string_lossy().into_owned(),
            created_at: None,
            consecutive_crashes: 0,
            next_not_before: None,
        };
        crate::pm_registry::mutate_pm_prefs(&prefs_path, |prefs| {
            prefs.registration = Some(registration.clone())
        })
        .unwrap();
        let prepared =
            reserve_new_pm_member(&root, &sessions, &worktree, "recovery-attempt").unwrap();
        assert_eq!(
            prepared
                .member
                .assignment
                .expect("new PM assignment")
                .reservation_id,
            "recovery-attempt"
        );
        assert!(
            crate::pm_registry::load_pm_prefs(&prefs_path)
                .unwrap()
                .registration
                .is_none(),
            "the registration naming the wedged Session is cleared"
        );

        // A registration whose conversation is lost does not fence either.
        crate::pm_registry::mutate_pm_prefs(&prefs_path, |prefs| {
            prefs.registration = Some(crate::pm_registry::PmRegistration {
                session_id: "another-session".into(),
                ..registration.clone()
            })
        })
        .unwrap();
        assert!(cancel_unspawned_pm_member(
            &root,
            &sessions,
            &member_id,
            "recovery-attempt",
            None,
            None
        )
        .unwrap());
        reserve_new_pm_member(&root, &sessions, &worktree, "after-a-lost-one").unwrap();
        assert!(crate::pm_registry::load_pm_prefs(&prefs_path)
            .unwrap()
            .registration
            .is_none());

        // One that can still be resumed does, and is never cleared.
        let mut other = session.clone();
        other.id = "another-session".into();
        other.save(&sessions).unwrap();
        crate::pm_registry::mutate_pm_prefs(&prefs_path, |prefs| {
            prefs.registration = Some(crate::pm_registry::PmRegistration {
                session_id: other.id.clone(),
                ..registration.clone()
            })
        })
        .unwrap();
        assert!(reserve_new_pm_member(&root, &sessions, &worktree, "blocked-attempt").is_err());
        assert_eq!(
            crate::pm_registry::load_pm_prefs(&prefs_path)
                .unwrap()
                .registration
                .map(|registration| registration.session_id),
            Some(other.id)
        );
    }

    /// Issue #7542 (R10): a quarantined assignment can be restored verbatim
    /// while the current assignment is still this incarnation's unspawned
    /// reservation; once the current assignment is bound to a conversation,
    /// restoration is an explicit error instead of a silent overwrite.
    #[test]
    fn restore_quarantined_pm_assignment_round_trips_and_fences_live_assignments() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, session, member_id, worktree) =
            wedged_modern_pm_fixture(gwt_agent::AgentStatus::Running);
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let runtime_path =
            gwt_agent::runtime_state_path_for_pid(&sessions, 4_000_000_000, &session.id);
        fs::create_dir_all(runtime_path.parent().unwrap()).unwrap();
        fs::write(&runtime_path, b"not a runtime state").unwrap();
        reserve_new_pm_member(&root, &sessions, &worktree, "recovery-attempt").unwrap();
        assert!(quarantined_assignment(&root, &member_id).is_some());

        let restored = restore_quarantined_pm_assignment(&root, &member_id).unwrap();
        assert_eq!(restored.reservation_id, "wedged-attempt");
        assert_eq!(restored.session_id.as_deref(), Some(session.id.as_str()));
        assert!(quarantined_assignment(&root, &member_id).is_none());
        let key = gwt_core::paths::project_scope_hash(&root);
        let registry = load().unwrap().unwrap();
        assert_eq!(
            project_assignment(&registry, key.as_str(), &member_id),
            Some(&restored)
        );
        // Nothing left to restore.
        assert!(restore_quarantined_pm_assignment(&root, &member_id).is_err());

        // Quarantine again, then bind the current assignment to a Session:
        // restoration must now refuse rather than displace it.
        rewrite_pm_assignment(&root, &member_id, |assignment| {
            assignment.host_pid = 4_000_000_000;
            assignment.host_started_at = Some(1);
            assignment.reservation_id = "wedged-again".into();
        });
        reserve_new_pm_member(&root, &sessions, &worktree, "second-recovery").unwrap();
        assert!(quarantined_assignment(&root, &member_id).is_some());
        rewrite_pm_assignment(&root, &member_id, |assignment| {
            assignment.session_id = Some("live-session".into());
        });
        let error = restore_quarantined_pm_assignment(&root, &member_id)
            .expect_err("restoration must not displace a bound assignment");
        assert!(
            error.to_string().contains("belongs to a live or unknown"),
            "{error}"
        );
        assert!(quarantined_assignment(&root, &member_id).is_some());
    }

    /// Issue #7542 (R11): registry files written before the quarantine
    /// record existed still decode — the field is an additive default in
    /// both the schema 3 registry and the schema 4 split core, which share
    /// this type.
    #[test]
    fn pm_project_identity_without_quarantine_field_still_decodes() {
        let legacy: PmProjectIdentity =
            serde_json::from_str(r#"{"member_id":"m1","legacy_sessions":{}}"#).unwrap();
        assert_eq!(legacy.member_id.as_deref(), Some("m1"));
        assert!(legacy.quarantined_assignments.is_empty());
    }

    /// Issue #7542 fixture: a current-format PM Session (it names its member)
    /// that is registered while its member holds no assignment — the state a
    /// new gwtd generation finds after the previous one died with the PM.
    /// Returns the root, the stopped Session, and its member id.
    fn orphaned_current_pm_fixture() -> (PathBuf, gwt_agent::Session, String) {
        let (root, mut session, prefs) = pm_only_fixture();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let worktree = session.worktree_path.clone();
        let key = gwt_core::paths::project_scope_hash(&root);
        let prefs_path = crate::pm_registry::pm_prefs_path_for_repo_path(&root);
        crate::pm_registry::mutate_pm_prefs(&prefs_path, |prefs| prefs.registration = None)
            .unwrap();
        let member_id = reserve_new_pm_member(&root, &sessions, &worktree, "first-attempt")
            .unwrap()
            .member
            .agent_member_id;
        let mut registry = load().unwrap().unwrap();
        set_project_assignment(&mut registry, key.as_str(), &member_id, None);
        save(&registry).unwrap();
        session.agent_member_id = Some(member_id.clone());
        session.update_status(gwt_agent::AgentStatus::Stopped);
        session.save(&sessions).unwrap();
        crate::pm_registry::mutate_pm_prefs(&prefs_path, |current| {
            current.registration = prefs.registration.clone()
        })
        .unwrap();
        (root, session, member_id)
    }

    /// Issue #7542: after a gwtd generation change the registered PM is
    /// re-imported with a hostless reservation that records no legacy proof,
    /// so no cancel, reap, adoption, or #7475 reconciliation can release it.
    /// Once that PM is deregistered, a NEW launch must reconcile it.
    #[test]
    fn reserve_new_pm_member_reconciles_hostless_import_of_a_finished_current_session() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, session, member_id) = orphaned_current_pm_fixture();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let worktree = session.worktree_path.clone();
        let key = gwt_core::paths::project_scope_hash(&root);

        assert!(ensure_current_pm_identity(&root, &sessions).unwrap());
        let registry = load().unwrap().unwrap();
        let imported = project_assignment(&registry, key.as_str(), &member_id)
            .cloned()
            .expect("imported assignment");
        assert!(imported.reservation_id.starts_with("pm-legacy:"));
        assert_eq!(imported.session_id.as_deref(), Some(session.id.as_str()));
        assert_eq!(imported.host_pid, 0);
        assert!(
            registry.pm_projects[key.as_str()]
                .legacy_sessions
                .is_empty(),
            "the import of a current-format Session records no legacy proof"
        );

        let prefs_path = crate::pm_registry::pm_prefs_path_for_repo_path(&root);
        crate::pm_registry::deregister_pm(&prefs_path, &session.id).unwrap();

        let prepared =
            reserve_new_pm_member(&root, &sessions, &worktree, "recovery-attempt").unwrap();
        assert_eq!(prepared.member.agent_member_id, member_id);
        let assignment = prepared.member.assignment.expect("new PM assignment");
        assert_eq!(assignment.reservation_id, "recovery-attempt");
        assert_eq!(assignment.session_id, None);
        assert_eq!(assignment.host_pid, std::process::id());
    }

    /// Two enrolled projects: `a` carries the roster, `b` is a plain mirror.
    fn two_active_sources() -> (PathBuf, String, PathBuf, String) {
        let (root, a_path, _) = source();
        let b_root = gwt_core::paths::gwt_home().join("project-b");
        fs::create_dir_all(&b_root).unwrap();
        let b_path = crate::scheduler_prefs_path_for_repo_path(&b_root);
        fs::create_dir_all(b_path.parent().unwrap()).unwrap();
        fs::write(
            &b_path,
            serde_json::to_vec(&SchedulerPrefs::default()).unwrap(),
        )
        .unwrap();
        ensure_active_for_project(&root).unwrap();
        let a_key = source_key(&a_path).unwrap();
        let b_key = source_key(&b_path).unwrap();
        assert!(load().unwrap().unwrap().sources.contains_key(&b_key));
        // Tests below exercise upgrades starting at the single-file format.
        restore_schema3().unwrap();
        for key in [&a_key, &b_key] {
            clear_marker(&record_path(key)).unwrap();
            clear_marker(&snapshots_path(key)).unwrap();
        }
        fs::remove_dir(records_dir()).unwrap();
        (a_path, a_key, b_path, b_key)
    }

    fn tamper_committed_mirror(key: &str) {
        let mut registry: serde_json::Value =
            serde_json::from_slice(&fs::read(super::path()).unwrap()).unwrap();
        registry["sources"][key]["after_json"] = serde_json::json!("{\"tampered\":true}");
        fs::write(super::path(), serde_json::to_vec(&registry).unwrap()).unwrap();
    }

    #[test]
    fn unchanged_prefs_transaction_syncs_nothing_and_checks_only_its_own_mirror() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (a_path, a_key, _, b_key) = two_active_sources();
        let registry = fs::read(super::path()).unwrap();
        take_registry_io_for_test();
        crate::try_mutate_scheduler_prefs(&a_path, |_| Ok(())).unwrap();
        let io = take_registry_io_for_test();
        assert_eq!(
            (
                io.durability_confirmations,
                io.registry_writes,
                io.mirror_publishes
            ),
            (0, 0, 0),
            "a transaction that changes nothing confirms and writes nothing: {io:?}"
        );
        assert!(io.validated_payloads.contains(&a_key), "{io:?}");
        assert!(
            !io.validated_payloads.contains(&b_key),
            "another project's mirror is not decoded for this project: {io:?}"
        );
        assert_eq!(fs::read(super::path()).unwrap(), registry);
    }

    #[test]
    fn prefs_commit_writes_the_registry_and_its_mirror_once_without_other_mirrors() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (a_path, _, b_path, b_key) = two_active_sources();
        let b_mirror = fs::read(&b_path).unwrap();
        take_registry_io_for_test();
        crate::try_mutate_scheduler_prefs(&a_path, |prefs| {
            prefs.merged_issues.push(7486);
            Ok(())
        })
        .unwrap();
        let io = take_registry_io_for_test();
        assert_eq!(
            (
                io.durability_confirmations,
                io.registry_writes,
                io.mirror_publishes
            ),
            (0, 1, 1),
            "one commit is one registry write and one mirror publish: {io:?}"
        );
        assert!(!io.validated_payloads.contains(&b_key), "{io:?}");
        assert_eq!(fs::read(&b_path).unwrap(), b_mirror);
        assert_eq!(
            crate::load_scheduler_prefs(&a_path).unwrap().merged_issues,
            [7486]
        );
        // The untouched project still passes the complete validation.
        assert!(load().unwrap().unwrap().sources.contains_key(&b_key));
    }

    #[test]
    fn interrupted_publish_replays_the_committed_generation_for_readers_and_writers() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (a_path, _, _, _) = two_active_sources();
        let floor_path = a_path.with_extension("committed.json");
        let (mirror_before, floor_before) =
            (fs::read(&a_path).unwrap(), fs::read(&floor_path).unwrap());
        crate::try_mutate_scheduler_prefs(&a_path, |prefs| {
            prefs.merged_issues.push(7486);
            Ok(())
        })
        .unwrap();
        let committed = fs::read(&a_path).unwrap();
        assert_ne!(committed, mirror_before);
        // A crash after the registry commit leaves both mirrors one generation behind.
        fs::write(&a_path, &mirror_before).unwrap();
        fs::write(&floor_path, &floor_before).unwrap();
        assert_eq!(
            crate::load_scheduler_prefs(&a_path).unwrap().merged_issues,
            [7486],
            "a reader observes the committed generation, not the stale mirror"
        );
        take_registry_io_for_test();
        let (replayed, ()) = crate::try_mutate_scheduler_prefs(&a_path, |_| Ok(())).unwrap();
        let io = take_registry_io_for_test();
        assert_eq!(replayed.merged_issues, [7486]);
        assert_eq!((io.registry_writes, io.mirror_publishes), (0, 1), "{io:?}");
        assert_eq!(fs::read(&a_path).unwrap(), committed);
        assert_eq!(fs::read(&floor_path).unwrap(), committed);
        // A half-published mirror (canonical current, floor stale) is completed too.
        fs::write(&floor_path, &floor_before).unwrap();
        crate::try_mutate_scheduler_prefs(&a_path, |_| Ok(())).unwrap();
        assert_eq!(fs::read(&floor_path).unwrap(), committed);
    }

    /// The record was saved and its copy ran out of time. The writer heard that
    /// nothing was saved, went on from the state before it, and joined the two:
    /// a task that waited for a sign-in and also had an agent at work, which
    /// neither the sign-in nor "Put back" could move again.
    #[test]
    fn a_save_whose_copy_could_not_follow_is_still_a_save() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (path, ..) = two_active_sources();
        let floor_path = path.with_extension("committed.json");
        for (late, number) in [(&path, 7486), (&floor_path, 7487)] {
            fs::write(late.with_extension("parent-sync-fail-once"), b"").unwrap();
            let failure =
                ScopedEnvOverride::set("GWT_TEST_FAIL_ISSUE_MONITOR_PREFS_PARENT_SYNC_ONCE", late);
            let floor_before = fs::read(&floor_path).unwrap();
            let (saved, ()) = crate::try_mutate_scheduler_prefs(&path, |prefs| {
                prefs.merged_issues.push(number);
                Ok(())
            })
            .unwrap();
            drop(failure);
            assert!(saved.merged_issues.contains(&number));
            assert_eq!(crate::load_scheduler_prefs(&path).unwrap(), saved);
            if late == &path {
                assert_eq!(fs::read(&floor_path).unwrap(), floor_before);
            }
            crate::try_mutate_scheduler_prefs(&path, |_| Ok(())).unwrap();
            assert_eq!(fs::read(&floor_path).unwrap(), fs::read(&path).unwrap());
            assert_eq!(crate::load_scheduler_prefs(&path).unwrap(), saved);
        }
    }

    /// Two saves can stand in one transaction, as when a new host takes over.
    /// While the first one's copy is still behind, the second must not commit:
    /// the copy would then be a generation nobody knows, and no save after it
    /// would be accepted.
    #[test]
    fn a_second_save_waits_for_the_copy_the_first_one_left_behind() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (path, ..) = two_active_sources();
        let aside = path.with_extension("aside");
        let result = crate::scheduler::with_scheduler_prefs_lock(&path, |registry| {
            let mut prefs = registry.load(&path)?.unwrap();
            // Nothing can replace the copy, as while another program holds it.
            fs::rename(&path, &aside)?;
            fs::create_dir(&path)?;
            prefs.merged_issues.push(7486);
            let mut prefs = registry.commit(&path, &prefs, true)?.unwrap();
            prefs.merged_issues.push(7487);
            let second = registry.commit(&path, &prefs, true);
            fs::remove_dir(&path)?;
            fs::rename(&aside, &path)?;
            Ok(second.is_err())
        });
        let (saved, ()) = crate::try_mutate_scheduler_prefs(&path, |prefs| {
            prefs.merged_issues.push(7488);
            Ok(())
        })
        .unwrap();
        assert!(saved.merged_issues.contains(&7486) && saved.merged_issues.contains(&7488));
        assert_eq!(crate::load_scheduler_prefs(&path).unwrap(), saved);
        assert_eq!(
            fs::read(path.with_extension("committed.json")).unwrap(),
            fs::read(&path).unwrap()
        );
        assert!(result.unwrap(), "the second save is not half made either");
    }

    #[test]
    fn damaged_committed_mirror_fails_closed_for_its_own_project_only() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (a_path, _, b_path, b_key) = two_active_sources();
        tamper_committed_mirror(&b_key);
        let b_mirror = fs::read(&b_path).unwrap();
        assert!(crate::load_scheduler_prefs(&b_path).is_err());
        assert!(crate::try_mutate_scheduler_prefs(&b_path, |prefs| {
            prefs.merged_issues.push(1);
            Ok(())
        })
        .is_err());
        assert_eq!(fs::read(&b_path).unwrap(), b_mirror);
        assert!(load().is_err(), "the complete registry read stays closed");
        // The damage is carried byte-for-byte, never repaired, by another project's commit.
        crate::try_mutate_scheduler_prefs(&a_path, |prefs| {
            prefs.merged_issues.push(7486);
            Ok(())
        })
        .unwrap();
        assert!(crate::load_scheduler_prefs(&b_path).is_err());
        assert!(load().is_err());
        assert_eq!(fs::read(&b_path).unwrap(), b_mirror);
    }

    /// Two enrolled projects after the desktop app moved them to split storage.
    fn two_split_sources() -> (PathBuf, String, PathBuf, String) {
        let sources = two_active_sources();
        assert!(migrate_to_split_storage().unwrap());
        sources
    }

    #[test]
    fn project_read_refuses_a_pending_cutover_without_a_roster() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (_, prefs, _) = source();
        assert!(read_project(&prefs).unwrap().is_none());
        fs::create_dir_all(path().parent().unwrap()).unwrap();
        fs::write(path().with_extension("migration.pending"), b"{}").unwrap();
        assert!(read_project(&prefs).is_err());
    }

    #[test]
    fn scoped_commit_preserves_an_unavailable_standalone_generation() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (prefs, ..) = two_split_sources();
        migrate_to_project_records().unwrap();
        let other = "1234567890abcdef";
        let mut registry = load().unwrap().unwrap();
        registry.pm_projects.entry(other.into()).or_default();
        save(&registry).unwrap();
        let record = record_path(other);
        let before = fs::read(&record).unwrap();
        fs::remove_file(&record).unwrap();
        assert!(load().is_err());
        // A lock-free reader may still hold a complete sample even after the
        // named generation is no longer available on disk.
        let core = fs::read_to_string(path()).unwrap();
        let sampled = decode_registry(&core, Mirrors::Only(other), &|key| {
            assert_eq!(key, other);
            Ok(Some(String::from_utf8(before.clone()).unwrap()))
        })
        .unwrap();
        assert!(sampled.pm_projects.contains_key(other));
        assert!(read_project(&prefs).unwrap().is_some());
        crate::try_mutate_scheduler_prefs(&prefs, |prefs| {
            prefs.agent_roster.as_mut().unwrap().members[0].name = "Renamed Cedar".into();
            Ok(())
        })
        .unwrap();
        assert!(load().is_err());
        fs::write(&record, before).unwrap();
        assert!(load().unwrap().unwrap().pm_projects.contains_key(other));
    }

    #[test]
    fn scoped_roster_edit_preserves_imported_pm_names_without_loading_their_records() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (prefs, ..) = two_split_sources();
        migrate_to_project_records().unwrap();
        let mut registry = load().unwrap().unwrap();
        let members = &mut registry.roster.as_mut().unwrap().members;
        let keys = ["1234567890abcdef", "abcdef0123456789"];
        for key in keys {
            let mut member = members[0].clone();
            member.name = "Imported PM".into();
            member.agent_member_id = uuid::Uuid::new_v4().to_string();
            member.origin_session_id = Some(key.into());
            member.pm_eligible = true;
            let project = registry.pm_projects.entry(key.into()).or_default();
            project.legacy_sessions.insert(
                key.into(),
                PmLegacyMemberProof {
                    member_id: member.agent_member_id.clone(),
                    session_identity_sha256: fingerprint(key),
                    registration_identity_sha256: fingerprint(key),
                    imported_at: member.created_at.clone(),
                },
            );
            members.push(member);
        }
        commit_pm_identity(&mut registry).unwrap();
        load().unwrap().unwrap();
        for key in keys {
            fs::remove_file(record_path(key)).unwrap();
        }
        crate::try_mutate_scheduler_prefs(&prefs, |prefs| {
            prefs.agent_roster.as_mut().unwrap().members[0].name = "Renamed Cedar".into();
            Ok(())
        })
        .unwrap();
        assert_eq!(first_member_name(&prefs), "Renamed Cedar");
        assert!(load().is_err());
    }

    #[test]
    fn a_pm_record_staged_before_the_roster_rename_is_not_yet_committed() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (_, key, ..) = two_split_sources();
        migrate_to_project_records().unwrap();
        let before = fs::read(path()).unwrap();
        let mut registry = load().unwrap().unwrap();
        assert!(!registry.pm_projects.contains_key(&key));
        registry.pm_projects.entry(key.clone()).or_default();
        commit_pm_identity(&mut registry).unwrap();
        assert!(load().unwrap().unwrap().pm_projects.contains_key(&key));
        fs::write(path(), before).unwrap();
        assert!(!load().unwrap().unwrap().pm_projects.contains_key(&key));
    }

    #[test]
    fn final_storage_only_fences_converted_projects_and_restores_absence() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let machine = gwt_core::paths::gwt_home().join("machine-state");
        let old = machine.join("agent-registry.json");
        let pm = record_path("0123456789abcdef").with_file_name("pm.json");
        let later = record_path("abcdef0123456789");
        fs::create_dir_all(pm.parent().unwrap()).unwrap();
        fs::write(&pm, b"{}").unwrap();
        assert!(migrate_to_final_storage().unwrap());
        assert!(old.exists());
        fs::create_dir_all(later.parent().unwrap()).unwrap();
        fs::write(&later, b"{}").unwrap();
        assert!(!migrate_to_final_storage().unwrap());
        assert!(!later.with_file_name("pm.json").exists());
        restore_schema5().unwrap();
        assert!(!old.exists());
        assert!(!later.exists());
        assert_eq!(
            fs::read(later.with_extension("pre-rollback.json")).unwrap(),
            b"{}"
        );
        assert_eq!(fs::read(&pm).unwrap(), b"{}");
        fs::remove_file(&pm).unwrap();
        assert!(!migrate_to_final_storage().unwrap());
        assert!(!old.exists() && !pm.exists());
    }

    #[test]
    fn final_storage_moves_committed_generations_once_and_rolls_back() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (a, key, b, other) = two_split_sources();
        migrate_to_project_records().unwrap();
        let machine = gwt_core::paths::gwt_home().join("machine-state");
        let old = machine.join("agent-registry.json");
        let sources = machine.join("agent-registry-sources");
        let original = fs::read(path()).unwrap();
        let before = load().unwrap().unwrap();
        fs::create_dir_all(&sources).unwrap();
        fs::rename(path(), &old).unwrap();
        for id in [&key, &other] {
            fs::rename(record_path(id), sources.join(format!("{id}.json"))).unwrap();
        }
        let pm = a.with_file_name("pm.json");
        let prefs = br#"{"settings":{"paused":true}}"#;
        let foreign = b.with_file_name("pm.json");
        fs::write(&foreign, br#"{"registration":{"session_id":"foreign","agent_id":"claude","worktree_path":"elsewhere","consecutive_crashes":0,"next_not_before":null}}"#).unwrap();
        assert!(load().is_err(), "CLI must not create a second store");
        assert!(migrate_to_final_storage().unwrap());
        assert!(
            pm.exists(),
            "block old PM writers even without a prior file"
        );
        restore_schema5().unwrap();
        assert!(!pm.exists());
        fs::write(&pm, prefs).unwrap();
        assert!(migrate_to_final_storage().unwrap());
        assert!(reject_newer_schema(
            serde_json::from_slice::<StorageSchema>(&fs::read(&old).unwrap())
                .unwrap()
                .schema_version
        )
        .is_err());
        let other_state = record_path(&other);
        assert_eq!(
            crate::pm_registry::load_pm_prefs(&other_state)
                .unwrap()
                .start_block
                .unwrap()
                .kind,
            crate::pm_registry::PmStartBlockKind::RegistrationReview
        );
        assert!(crate::pm_registry::load_pm_prefs(&other_state)
            .unwrap()
            .registration
            .is_none());
        assert_eq!(
            crate::pm_registry::pending_pm_review(&other_state)
                .unwrap()
                .unwrap()
                .session_id
                .as_deref(),
            Some("foreign")
        );
        let review = crate::pm_registry::pending_pm_review(&other_state)
            .unwrap()
            .unwrap();
        crate::pm_registry::set_aside_pm_review(&other_state, &review).unwrap();
        assert!(crate::pm_registry::pending_pm_review(&other_state)
            .unwrap()
            .is_none());
        assert!(crate::pm_registry::load_pm_prefs(&other_state)
            .unwrap()
            .start_block
            .is_none());
        assert!(crate::pm_registry::set_aside_pm_review(&other_state, &review).is_err());
        assert_eq!(path(), machine.join("roster.json"));
        assert_eq!(record_path(&key), a.with_file_name("agents.json"));
        assert_eq!(record_path(&other), b.with_file_name("agents.json"));
        assert_eq!(load().unwrap().unwrap(), before);
        // Simulate an interrupted migration just before publishing its marker.
        fs::rename(
            machine.join("roster.migration.json"),
            machine.join("roster.migration.pending"),
        )
        .unwrap();
        fs::write(record_path(&key), b"partial").unwrap();
        assert!(migrate_to_final_storage().unwrap());
        assert_eq!(load().unwrap().unwrap(), before);
        assert!(!migrate_to_final_storage().unwrap());
        let project = record_path(&key);
        assert!(
            crate::pm_registry::load_pm_prefs(&project)
                .unwrap()
                .settings
                .paused
        );
        crate::try_mutate_scheduler_prefs(&a, |prefs| {
            prefs.merged_issues.push(8576);
            Ok(())
        })
        .unwrap();
        assert!(
            crate::pm_registry::load_pm_prefs(&project)
                .unwrap()
                .settings
                .paused
        );
        crate::pm_registry::mutate_pm_prefs(&project, |prefs| prefs.settings.paused = false)
            .unwrap();
        assert_eq!(
            crate::load_scheduler_prefs(&a).unwrap().merged_issues,
            [8576]
        );
        let saved = pm.with_extension("schema5-backup.json");
        fs::write(&saved, b"{}").unwrap();
        assert!(restore_schema5().is_err());
        fs::remove_file(&saved).unwrap();
        assert!(restore_schema5().is_err());
        assert_eq!(
            crate::load_scheduler_prefs(&a).unwrap().merged_issues,
            [8576]
        );
        fs::write(saved, prefs).unwrap();
        restore_schema5().unwrap();
        assert_eq!(fs::read(&old).unwrap(), original);
        assert_eq!(fs::read(pm).unwrap(), prefs);
        assert!(!path().exists() && !project.exists());
        assert!(migrate_to_final_storage().unwrap());
        assert_eq!(load().unwrap().unwrap(), before);
    }

    #[test]
    fn restored_storage_keeps_only_agents_the_older_roster_knows_on_sessions() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (_, key, _, other) = two_split_sources();
        migrate_to_project_records().unwrap();
        let machine = gwt_core::paths::gwt_home().join("machine-state");
        let old = machine.join("agent-registry.json");
        fs::rename(path(), &old).unwrap();
        let sources = machine.join("agent-registry-sources");
        fs::create_dir_all(&sources).unwrap();
        for entry in [&key, &other] {
            fs::rename(record_path(entry), sources.join(format!("{entry}.json"))).unwrap();
        }
        assert!(migrate_to_final_storage().unwrap());
        // An older gwt repeats the name of a field it does not know.
        let shown = serde_json::from_slice::<Core>(&fs::read(&old).unwrap())
            .err()
            .unwrap()
            .to_string();
        assert!(
            shown.contains("A newer gwt has changed this data"),
            "{shown}"
        );

        let known = load().unwrap().unwrap().roster.unwrap().members[0]
            .agent_member_id
            .clone();
        let dir = gwt_core::paths::gwt_sessions_dir();
        let save = |member: &str| {
            let mut session =
                gwt_agent::Session::new(home.path(), "main", gwt_agent::AgentId::ClaudeCode);
            session.repo_hash = Some(key.clone());
            session.agent_member_id = Some(member.into());
            session.update_status(gwt_agent::AgentStatus::Stopped);
            session.save(&dir).unwrap();
            dir.join(format!("{}.toml", session.id))
        };
        let (kept, later) = (save(&known), save("hired-after-the-cutover"));
        let kept_bytes = fs::read(&kept).unwrap();
        restore_schema5().unwrap();
        assert_eq!(fs::read(&kept).unwrap(), kept_bytes);
        let later = gwt_agent::Session::load(&later).unwrap();
        assert_eq!(later.agent_member_id, None);
    }

    #[test]
    fn restored_storage_lets_only_a_project_manager_that_was_running_go_on() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let dir = gwt_core::paths::gwt_sessions_dir();
        let register = |key: &str, running: bool| {
            let mut session =
                gwt_agent::Session::new(home.path(), "main", gwt_agent::AgentId::ClaudeCode);
            session.update_status(gwt_agent::AgentStatus::Stopped);
            session.restore_window_on_startup = running;
            session.save(&dir).unwrap();
            let pm = record_path(key).with_file_name("pm.json");
            fs::create_dir_all(pm.parent().unwrap()).unwrap();
            let registration = serde_json::json!({"registration": {
                "session_id": session.id, "agent_id": "claude", "worktree_path": "pm/worktree"
            }});
            fs::write(&pm, registration.to_string()).unwrap();
            session.id
        };
        let running = register("0123456789abcdef", true);
        let closed = register("1234567890abcdef", false);
        let pruned = register("abcdef0123456789", true);
        assert!(migrate_to_final_storage().unwrap());
        // The newer gwt starts another conversation and retires this one.
        gwt_agent::persist_session_restore_window_on_startup(&dir, &running, false).unwrap();
        fs::remove_file(dir.join(format!("{pruned}.toml"))).unwrap();

        restore_schema5().unwrap();

        let goes_on = |id: &str| {
            gwt_agent::Session::load(&dir.join(format!("{id}.toml")))
                .unwrap()
                .restore_window_on_startup
        };
        assert!(goes_on(&running));
        assert!(!goes_on(&closed), "a person had closed this one");
        assert!(!dir.join(format!("{pruned}.toml")).exists());
    }

    #[test]
    fn final_storage_retries_standalone_conversion_with_legacy_history() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (_, key, _, other) = two_split_sources();
        migrate_to_project_records().unwrap();
        let old = path().with_file_name("agent-registry.json");
        let sources = old.with_file_name("agent-registry-sources");
        fs::create_dir_all(&sources).unwrap();
        let mut core: Core = serde_json::from_slice(&fs::read(path()).unwrap()).unwrap();
        let standalone = "1234567890abcdef";
        core.pm_projects.entry(standalone.into()).or_default();
        fs::write(&old, serde_json::to_vec(&core).unwrap()).unwrap();
        fs::remove_file(path()).unwrap();
        for id in [&key, &other] {
            fs::rename(record_path(id), sources.join(format!("{id}.json"))).unwrap();
        }
        let observation = RawSnapshot {
            sha256: raw_hash(None),
            raw: None,
        };
        fs::write(
            sources.join(format!("{key}.snapshots.json")),
            serde_json::to_vec(&[&observation]).unwrap(),
        )
        .unwrap();
        clear_marker(&snapshots_path(&key)).unwrap();
        assert!(migrate_to_final_storage().unwrap());
        fs::rename(
            path().with_extension("migration.json"),
            path().with_extension("migration.pending"),
        )
        .unwrap();
        assert!(migrate_to_final_storage().unwrap());
        let current = load().unwrap().unwrap();
        assert!(current.pm_projects.contains_key(standalone));
        assert_eq!(current.sources[&key].rosterless_snapshots, [observation]);
    }

    fn storage_schema() -> u32 {
        serde_json::from_slice::<StorageSchema>(&fs::read(super::path()).unwrap())
            .unwrap()
            .schema_version
    }

    fn rename_first_member(path: &Path, name: &str) {
        crate::try_mutate_scheduler_prefs(path, |prefs| {
            prefs.agent_roster.as_mut().unwrap().members[0].name = name.into();
            Ok(())
        })
        .unwrap();
    }

    fn first_member_name(path: &Path) -> String {
        crate::load_scheduler_prefs(path)
            .unwrap()
            .agent_roster
            .unwrap()
            .members[0]
            .name
            .clone()
    }

    #[test]
    fn split_migration_keeps_the_schema3_file_and_every_committed_generation() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (a_path, a_key, b_path, b_key) = two_active_sources();
        crate::try_mutate_scheduler_prefs(&a_path, |prefs| {
            prefs.merged_issues.push(7486);
            Ok(())
        })
        .unwrap();
        let schema3 = fs::read(super::path()).unwrap();
        let before = (
            crate::load_scheduler_prefs(&a_path).unwrap(),
            crate::load_scheduler_prefs(&b_path).unwrap(),
            status(None).unwrap(),
        );
        let mirrors = (fs::read(&a_path).unwrap(), fs::read(&b_path).unwrap());
        let legacy_snapshots = || {
            load()
                .unwrap()
                .unwrap()
                .sources
                .into_iter()
                .map(|(key, source)| (key, source.rosterless_snapshots))
                .collect::<BTreeMap<_, _>>()
        };
        let snapshots = legacy_snapshots();
        assert!(!snapshots[&b_key].is_empty());

        assert!(migrate_to_split_storage().unwrap());
        assert_eq!(storage_schema(), SPLIT_SCHEMA_VERSION);
        assert_eq!(
            legacy_snapshots(),
            snapshots,
            "every observed legacy snapshot survives the split"
        );
        assert_eq!(fs::read(schema3_backup_path()).unwrap(), schema3);
        let core = fs::read_to_string(super::path()).unwrap();
        assert!(
            !core.contains("after_json") && !core.contains("merged_issues"),
            "the shared core carries no project mirror"
        );
        for key in [&a_key, &b_key] {
            assert!(record_path(key).exists());
        }
        let after = (
            crate::load_scheduler_prefs(&a_path).unwrap(),
            crate::load_scheduler_prefs(&b_path).unwrap(),
            status(None).unwrap(),
        );
        assert_eq!(after.0, before.0);
        assert_eq!(after.1, before.1);
        assert_eq!(after.2.phase, RegistryPhase::Active);
        assert_eq!(
            after
                .2
                .projects
                .iter()
                .map(|row| (&row.transaction_id, &row.after_sha256, row.conflict))
                .collect::<Vec<_>>(),
            before
                .2
                .projects
                .iter()
                .map(|row| (&row.transaction_id, &row.after_sha256, row.conflict))
                .collect::<Vec<_>>(),
        );
        assert_eq!(
            (fs::read(&a_path).unwrap(), fs::read(&b_path).unwrap()),
            mirrors,
            "migration rewrites no project mirror"
        );
        assert!(
            !migrate_to_split_storage().unwrap(),
            "a second start has nothing to migrate"
        );
        assert_eq!(fs::read(schema3_backup_path()).unwrap(), schema3);

        // The documented way back: restore the backup and drop the records.
        fs::copy(schema3_backup_path(), super::path()).unwrap();
        fs::remove_dir_all(records_dir()).unwrap();
        assert_eq!(storage_schema(), 3);
        assert_eq!(crate::load_scheduler_prefs(&a_path).unwrap(), before.0);
        crate::try_mutate_scheduler_prefs(&a_path, |prefs| {
            prefs.merged_issues.push(1);
            Ok(())
        })
        .unwrap();
        assert_eq!(storage_schema(), 3);
    }

    #[test]
    fn restore_schema3_preserves_current_prefs_and_pending_mirrors() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (a_path, _, b_path, b_key) = two_split_sources();
        let backup = fs::read(schema3_backup_path()).unwrap();
        rename_first_member(&a_path, "Current Cedar");
        let pending_mirror = fs::read(&a_path).unwrap();
        crate::try_mutate_scheduler_prefs(&a_path, |prefs| {
            prefs.merged_issues.push(7531);
            Ok(())
        })
        .unwrap();
        crate::try_mutate_scheduler_prefs(&b_path, |prefs| {
            prefs.merged_issues.push(7486);
            Ok(())
        })
        .unwrap();
        // A committed record whose publish was interrupted must also round trip.
        fs::write(&a_path, &pending_mirror).unwrap();
        fs::write(a_path.with_extension("committed.json"), &pending_mirror).unwrap();
        let mut expected = (
            crate::load_scheduler_prefs(&a_path).unwrap(),
            crate::load_scheduler_prefs(&b_path).unwrap(),
            status(None).unwrap(),
        );
        for row in &mut expected.2.projects {
            row.before_sha256.clone_from(&row.observed_sha256);
            row.floor_before_sha256
                .clone_from(&row.floor_observed_sha256);
        }
        let snapshots = load().unwrap().unwrap().sources[&b_key]
            .rosterless_snapshots
            .clone();
        assert!(!snapshots.is_empty());
        restore_schema3().unwrap();
        assert_eq!(storage_schema(), 3);
        // This is the schema 3 decoder used before split storage existed.
        let legacy: Registry = serde_json::from_slice(&fs::read(super::path()).unwrap()).unwrap();
        validate_proving(&legacy, Mirrors::All).unwrap();
        assert!(!legacy.store.split);
        assert_eq!(legacy.sources[&b_key].rosterless_snapshots, snapshots);
        assert_eq!(fs::read(&a_path).unwrap(), pending_mirror);
        assert_eq!(fs::read(schema3_backup_path()).unwrap(), backup);
        fs::remove_dir_all(records_dir()).unwrap();
        assert_eq!(crate::load_scheduler_prefs(&a_path).unwrap(), expected.0);
        assert_eq!(crate::load_scheduler_prefs(&b_path).unwrap(), expected.1);
        assert_eq!(status(None).unwrap(), expected.2);
        let restored = fs::read(super::path()).unwrap();
        restore_schema3().unwrap();
        assert_eq!(
            fs::read(super::path()).unwrap(),
            restored,
            "retry is a no-op"
        );
        crate::try_mutate_scheduler_prefs(&a_path, |prefs| {
            prefs.merged_issues.push(1);
            Ok(())
        })
        .unwrap();
        assert_eq!(
            crate::load_scheduler_prefs(&a_path).unwrap().merged_issues,
            [7531, 1]
        );
        assert_eq!(storage_schema(), 3);
    }

    #[test]
    fn restore_schema3_interrupted_before_commit_keeps_split_storage_authoritative() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (a_path, a_key, _, _) = two_split_sources();
        let core = fs::read(super::path()).unwrap();
        let record = fs::read(record_path(&a_key)).unwrap();
        let prefs = crate::load_scheduler_prefs(&a_path).unwrap();
        let failure = ScopedEnvOverride::set(
            "GWT_TEST_FAIL_ISSUE_MONITOR_PREFS_PARENT_SYNC_ONCE",
            super::path(),
        );
        fs::write(super::path().with_extension("parent-sync-fail-once"), b"").unwrap();
        assert!(restore_schema3().is_err());
        assert_eq!(fs::read(super::path()).unwrap(), core);
        assert_eq!(fs::read(record_path(&a_key)).unwrap(), record);
        assert_eq!(storage_schema(), SPLIT_SCHEMA_VERSION);
        assert!(
            serde_json::from_slice::<Registry>(&core).is_err(),
            "old readers fail closed"
        );
        assert_eq!(crate::load_scheduler_prefs(&a_path).unwrap(), prefs);
        drop(failure);
        restore_schema3().unwrap();
        assert_eq!(storage_schema(), 3);
        // A crash after the atomic rename can leave schema 3 visible without
        // a successful directory sync. Retrying must confirm it before ACK.
        fs::write(unconfirmed_path(), b"").unwrap();
        let failure = ScopedEnvOverride::set(
            "GWT_TEST_FAIL_ISSUE_MONITOR_PREFS_PARENT_SYNC_ONCE",
            super::path(),
        );
        fs::write(super::path().with_extension("parent-sync-fail-once"), b"").unwrap();
        assert!(restore_schema3().is_err());
        assert!(unconfirmed_path().exists());
        drop(failure);
        restore_schema3().unwrap();
        assert!(!unconfirmed_path().exists());
        assert_eq!(crate::load_scheduler_prefs(&a_path).unwrap(), prefs);
    }

    #[test]
    fn restore_schema3_refuses_missing_or_damaged_records_without_writes() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (_, _, _, b_key) = two_split_sources();
        let core = fs::read(super::path()).unwrap();
        let record = fs::read(record_path(&b_key)).unwrap();
        fs::remove_file(record_path(&b_key)).unwrap();
        assert!(restore_schema3().is_err());
        assert_eq!(fs::read(super::path()).unwrap(), core);
        fs::write(record_path(&b_key), b"{ torn").unwrap();
        assert!(restore_schema3().is_err());
        assert_eq!(fs::read(super::path()).unwrap(), core);
        fs::write(record_path(&b_key), record).unwrap();
        restore_schema3().unwrap();
    }

    #[test]
    fn restore_schema3_refuses_assignments_and_live_or_uncertain_sessions() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (a_path, _, _, _) = two_split_sources();
        let root = gwt_core::paths::gwt_home().join("repo");
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let member = crate::agent_names::reserve_project_member(
            &root,
            &sessions,
            "downgrade-slot",
            Some(7531),
            None,
            None,
            None,
        )
        .unwrap();
        let core = fs::read(super::path()).unwrap();
        assert!(restore_schema3()
            .unwrap_err()
            .to_string()
            .contains("assignment"));
        assert_eq!(fs::read(super::path()).unwrap(), core);
        crate::agent_names::release_project_member(
            &root,
            &sessions,
            &member.agent_member_id,
            "downgrade-slot",
        )
        .unwrap();
        let core = fs::read(super::path()).unwrap();
        let session = gwt_agent::Session::new(&root, "unnamed", gwt_agent::AgentId::Codex);
        session.save(&sessions).unwrap();
        let runtime_path =
            gwt_agent::runtime_state_path_for_pid(&sessions, 2_000_000_000, &session.id);
        let mut runtime = gwt_agent::SessionRuntimeState::new(gwt_agent::AgentStatus::Running);
        runtime.child_pid = Some(std::process::id());
        runtime.child_started_at = crate::process::host_process_start_time(std::process::id());
        assert!(runtime.child_started_at.is_some());
        runtime.save(&runtime_path).unwrap();
        assert!(restore_schema3()
            .unwrap_err()
            .to_string()
            .contains("Session"));
        assert_eq!(fs::read(super::path()).unwrap(), core);
        runtime.child_started_at = None;
        runtime.save(&runtime_path).unwrap();
        assert!(restore_schema3()
            .unwrap_err()
            .to_string()
            .contains("child_identity_missing"));
        assert_eq!(fs::read(super::path()).unwrap(), core);
        fs::remove_file(runtime_path).unwrap();
        restore_schema3().unwrap();
        assert!(crate::load_scheduler_prefs(&a_path).is_ok());
    }

    #[test]
    fn interrupted_split_migration_leaves_the_schema3_registry_authoritative() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (a_path, a_key, _, _) = two_active_sources();
        let schema3 = fs::read(super::path()).unwrap();
        // Records and the backup were written; the core write never happened.
        assert!(migrate_to_split_storage().unwrap());
        fs::write(super::path(), &schema3).unwrap();
        assert_eq!(storage_schema(), 3);
        let stale_record = fs::read(record_path(&a_key)).unwrap();
        crate::try_mutate_scheduler_prefs(&a_path, |prefs| {
            prefs.merged_issues.push(7486);
            Ok(())
        })
        .unwrap();
        assert_eq!(storage_schema(), 3, "the schema 3 writer keeps working");
        assert_eq!(fs::read(record_path(&a_key)).unwrap(), stale_record);

        assert!(
            migrate_to_split_storage().unwrap(),
            "the next start migrates again"
        );
        assert_eq!(
            crate::load_scheduler_prefs(&a_path).unwrap().merged_issues,
            [7486],
            "a record left by the interrupted attempt never replaces a later commit"
        );
        assert!(load().is_ok());
    }

    #[test]
    fn project_records_commit_a_reservation_without_the_shared_core() {
        // Issue #8551 AC-1: a project's Agent assignments live in its own
        // record, so reserving one writes that record only and never makes
        // another project's launch see a changed registry.
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (a_path, a_key, b_path, _) = two_split_sources();
        assert!(migrate_to_project_records().unwrap());
        assert_eq!(storage_schema(), 5);
        assert!(!migrate_to_project_records().unwrap(), "the move runs once");
        let root = gwt_core::paths::gwt_home().join("repo");
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let core = fs::read(super::path()).unwrap();
        let a_revision = active_settings_revision(&a_path).unwrap();
        let b_revision = active_settings_revision(&b_path).unwrap();

        take_registry_io_for_test();
        let member = crate::agent_names::reserve_project_member(
            &root,
            &sessions,
            "record-only",
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let io = take_registry_io_for_test();
        assert_eq!(io.registry_writes, 0, "{io:?}");
        assert_eq!(io.record_writes, std::slice::from_ref(&a_key));
        assert_eq!(fs::read(super::path()).unwrap(), core);
        assert_ne!(active_settings_revision(&a_path).unwrap(), a_revision);
        assert_eq!(active_settings_revision(&b_path).unwrap(), b_revision);

        let reserved = crate::agent_names::read_project_roster(&root, &sessions)
            .unwrap()
            .members
            .into_iter()
            .find(|candidate| candidate.agent_member_id == member.agent_member_id)
            .unwrap();
        assert_eq!(
            reserved.assignment.unwrap().reservation_id,
            "record-only",
            "the record is read back as the project's assignment"
        );
        assert_eq!(
            SessionMemberSnapshot::load()
                .unwrap()
                .assignments_for_member(&member.agent_member_id)
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn project_records_keep_thirteen_projects_inside_the_issues_deadline() {
        // Issue #8551 AC-1: thirteen projects reserving Agents and committing
        // Issues settings at once. Each project's Agent state goes to its own
        // record, so no commit writes or fsyncs the shared core, and every
        // commit lands inside its operation deadline.
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (root, ..) = source();
        let mut roots = vec![root.clone()];
        for index in 1..13 {
            let other = gwt_core::paths::gwt_home().join(format!("project-{index}"));
            fs::create_dir_all(&other).unwrap();
            let path = crate::scheduler_prefs_path_for_repo_path(&other);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(
                &path,
                serde_json::to_vec(&SchedulerPrefs::default()).unwrap(),
            )
            .unwrap();
            roots.push(other);
        }
        ensure_active_for_project(&root).unwrap();
        assert_eq!(storage_schema(), 5);
        let core = fs::read(super::path()).unwrap();
        let home_path = home.path().to_path_buf();

        let outcomes: Vec<io::Result<()>> = std::thread::scope(|scope| {
            let workers: Vec<_> = roots
                .iter()
                .enumerate()
                .map(|(index, root)| {
                    let home_path = &home_path;
                    scope.spawn(move || {
                        let _home = ScopedGwtHome::set(home_path);
                        // test-hygiene: allow-wall-clock-deadline The deadline is the acceptance boundary under test; it is far above one commit, so only a commit that queues behind the other projects' writes can miss it.
                        let _deadline =
                            gwt_core::operation_deadline::ScopedOperationDeadline::enter(
                                gwt_core::operation_deadline::now()
                                    + std::time::Duration::from_secs(30),
                            );
                        let path = crate::scheduler_prefs_path_for_repo_path(root);
                        crate::agent_names::reserve_project_member(
                            root,
                            &gwt_core::paths::gwt_sessions_dir(),
                            &format!("load-{index}"),
                            None,
                            None,
                            None,
                            None,
                        )
                        .map_err(io::Error::other)?;
                        for round in 0..5 {
                            crate::try_mutate_scheduler_prefs(&path, |prefs| {
                                prefs.merged_issues.push(round);
                                Ok(())
                            })?;
                        }
                        Ok(())
                    })
                })
                .collect();
            workers
                .into_iter()
                .map(|worker| worker.join().unwrap())
                .collect()
        });
        for (root, outcome) in roots.iter().zip(outcomes) {
            if let Err(error) = outcome {
                panic!(
                    "{}: deadline expired={} {error}",
                    root.display(),
                    gwt_core::operation_deadline::is_deadline_expired(&error)
                );
            }
        }
        assert!(
            fs::read(super::path()).unwrap() == core,
            "no project's commit rewrote the shared core"
        );
        for root in &roots {
            let roster =
                crate::agent_names::read_project_roster(root, &gwt_core::paths::gwt_sessions_dir())
                    .unwrap();
            assert_eq!(
                roster
                    .members
                    .iter()
                    .filter(|member| member.assignment.is_some())
                    .count(),
                1,
                "{}",
                root.display()
            );
        }
    }

    #[test]
    fn project_records_roll_back_to_the_shared_core_for_older_gwt() {
        // Issue #8551 AC-3 / AC-4: an older gwt cannot read the moved
        // registry; rolling back puts every assignment back in the core.
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (a_path, a_key, _, _) = two_split_sources();
        let root = gwt_core::paths::gwt_home().join("repo");
        let sessions = gwt_core::paths::gwt_sessions_dir();
        assert!(migrate_to_project_records().unwrap());
        let member = crate::agent_names::reserve_project_member(
            &root, &sessions, "kept", None, None, None, None,
        )
        .unwrap();
        let moved: serde_json::Value =
            serde_json::from_slice(&fs::read(super::path()).unwrap()).unwrap();
        assert!(
            moved["project_assignments"].get(&a_key).is_none(),
            "the moved core holds no enrolled project's assignment"
        );

        restore_schema4().unwrap();
        assert_eq!(storage_schema(), 4);
        let core: serde_json::Value =
            serde_json::from_slice(&fs::read(super::path()).unwrap()).unwrap();
        assert_eq!(
            core["project_assignments"][&a_key][&member.agent_member_id]["reservation_id"],
            "kept"
        );
        let record: serde_json::Value =
            serde_json::from_slice(&fs::read(record_path(&a_key)).unwrap()).unwrap();
        assert_eq!(record["schema_version"], 1);
        assert!(record["pending"].is_null());
        assert!(record["record"].get("agents").is_none());
        assert!(crate::load_scheduler_prefs(&a_path).is_ok());
        assert!(
            migrate_to_project_records().unwrap(),
            "the next start moves it again"
        );
    }

    #[test]
    fn split_prefs_transaction_reads_and_writes_only_its_own_record() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (a_path, a_key, b_path, b_key) = two_split_sources();
        let core = fs::read(super::path()).unwrap();
        let revision = status(None).unwrap().registry_revision;
        // Nothing of another project is needed: not even its record file.
        let b_record = fs::read(record_path(&b_key)).unwrap();
        fs::remove_file(record_path(&b_key)).unwrap();

        take_registry_io_for_test();
        crate::try_mutate_scheduler_prefs(&a_path, |_| Ok(())).unwrap();
        let io = take_registry_io_for_test();
        assert_eq!(
            (
                io.durability_confirmations,
                io.registry_writes,
                io.record_writes.len(),
                io.mirror_publishes
            ),
            (0, 0, 0, 0),
            "{io:?}"
        );

        crate::try_mutate_scheduler_prefs(&a_path, |prefs| {
            prefs.merged_issues.push(7486);
            Ok(())
        })
        .unwrap();
        let io = take_registry_io_for_test();
        assert_eq!(
            (
                io.durability_confirmations,
                io.registry_writes,
                io.mirror_publishes
            ),
            (0, 0, 1),
            "a mirror-only commit never writes the shared core: {io:?}"
        );
        assert_eq!(io.record_writes, std::slice::from_ref(&a_key));
        assert!(!io.validated_payloads.contains(&b_key), "{io:?}");
        assert_eq!(fs::read(super::path()).unwrap(), core);
        assert_eq!(
            crate::load_scheduler_prefs(&a_path).unwrap().merged_issues,
            [7486]
        );

        // The project whose record is missing is closed; so is every complete read.
        assert!(crate::load_scheduler_prefs(&b_path).is_err());
        assert!(crate::try_mutate_scheduler_prefs(&b_path, |_| Ok(())).is_err());
        assert!(load().is_err());
        fs::write(record_path(&b_key), b_record).unwrap();
        assert!(crate::load_scheduler_prefs(&b_path).is_ok());
        assert_eq!(status(None).unwrap().registry_revision, revision);
    }

    #[test]
    fn split_core_change_commits_its_record_with_the_core_or_not_at_all() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (a_path, a_key, _, _) = two_split_sources();
        let floor_path = a_path.with_extension("committed.json");
        let before = (
            fs::read(super::path()).unwrap(),
            fs::read(&a_path).unwrap(),
            fs::read(&floor_path).unwrap(),
        );
        let revision = status(None).unwrap().registry_revision;

        take_registry_io_for_test();
        crate::try_mutate_scheduler_prefs(&a_path, |prefs| {
            prefs.agent_roster.as_mut().unwrap().members[0].name = "Committed Cedar".into();
            prefs.merged_issues.push(7486);
            Ok(())
        })
        .unwrap();
        let io = take_registry_io_for_test();
        assert_eq!(
            (io.registry_writes, io.record_writes.clone()),
            (1, vec![a_key.clone()]),
            "{io:?}"
        );
        assert_eq!(status(None).unwrap().registry_revision, revision + 1);
        let committed = (
            fs::read(super::path()).unwrap(),
            fs::read(&a_path).unwrap(),
            fs::read(record_path(&a_key)).unwrap(),
        );

        // A crash before the core write: the pending record is on disk, the
        // core and both mirrors are one generation behind.
        fs::write(super::path(), &before.0).unwrap();
        fs::write(&a_path, &before.1).unwrap();
        fs::write(&floor_path, &before.2).unwrap();
        assert_eq!(first_member_name(&a_path), "Cedar");
        assert!(crate::load_scheduler_prefs(&a_path)
            .unwrap()
            .merged_issues
            .is_empty());
        take_registry_io_for_test();
        let (prefs, ()) = crate::try_mutate_scheduler_prefs(&a_path, |_| Ok(())).unwrap();
        assert!(prefs.merged_issues.is_empty());
        assert_eq!(take_registry_io_for_test().mirror_publishes, 0);
        assert_eq!(fs::read(&a_path).unwrap(), before.1);
        // The abandoned pending record never surfaces through a later commit.
        crate::try_mutate_scheduler_prefs(&a_path, |prefs| {
            prefs.merged_issues.push(1);
            Ok(())
        })
        .unwrap();
        assert_eq!(first_member_name(&a_path), "Cedar");
        assert_eq!(
            crate::load_scheduler_prefs(&a_path).unwrap().merged_issues,
            [1]
        );
        assert!(load().is_ok());

        // A crash after the core write: readers and writers roll forward.
        fs::write(record_path(&a_key), &committed.2).unwrap();
        fs::write(super::path(), &committed.0).unwrap();
        fs::write(&a_path, &before.1).unwrap();
        fs::write(&floor_path, &before.2).unwrap();
        assert_eq!(first_member_name(&a_path), "Committed Cedar");
        let (prefs, ()) = crate::try_mutate_scheduler_prefs(&a_path, |_| Ok(())).unwrap();
        assert_eq!(prefs.merged_issues, [7486]);
        assert_eq!(fs::read(&a_path).unwrap(), committed.1);
        assert_eq!(fs::read(&floor_path).unwrap(), committed.1);
    }

    #[test]
    fn split_core_write_of_unknown_durability_is_confirmed_before_any_ack() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (a_path, _, _, _) = two_split_sources();
        let registry_path = super::path();
        let marker = registry_path.with_extension("parent-sync-fail-once");
        let mut failure = None;
        assert!(crate::try_mutate_scheduler_prefs(&a_path, |prefs| {
            fs::write(&marker, b"fail once")?;
            failure = Some(ScopedEnvOverride::set(
                "GWT_TEST_FAIL_ISSUE_MONITOR_PREFS_PARENT_SYNC_ONCE",
                &registry_path,
            ));
            prefs.agent_roster.as_mut().unwrap().members[0].name = "Committed Cedar".into();
            Ok(())
        })
        .is_err());
        fs::write(&marker, b"fail confirmation once").unwrap();
        assert!(crate::try_mutate_scheduler_prefs(&a_path, |_| Ok(())).is_err());
        take_registry_io_for_test();
        let (replayed, ()) = crate::try_mutate_scheduler_prefs(&a_path, |_| Ok(())).unwrap();
        assert_eq!(take_registry_io_for_test().durability_confirmations, 1);
        assert_eq!(
            replayed.agent_roster.unwrap().members[0].name,
            "Committed Cedar"
        );
        crate::try_mutate_scheduler_prefs(&a_path, |_| Ok(())).unwrap();
        assert_eq!(take_registry_io_for_test().durability_confirmations, 0);
        drop(failure);
    }

    #[test]
    fn split_records_fail_closed_when_damaged_or_swapped_between_projects() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (a_path, a_key, b_path, b_key) = two_split_sources();
        let a_record = fs::read(record_path(&a_key)).unwrap();
        let a_mirror = fs::read(&a_path).unwrap();
        let closed = |reason: &str| {
            assert!(
                crate::load_scheduler_prefs(&a_path).is_err(),
                "{reason}: read"
            );
            assert!(
                crate::try_mutate_scheduler_prefs(&a_path, |prefs| {
                    prefs.merged_issues.push(1);
                    Ok(())
                })
                .is_err(),
                "{reason}: write"
            );
            assert!(load().is_err(), "{reason}: complete read");
            assert_eq!(fs::read(&a_path).unwrap(), a_mirror, "{reason}: mirror");
            assert!(
                crate::load_scheduler_prefs(&b_path).is_ok(),
                "{reason}: the other project stays open"
            );
        };

        fs::copy(record_path(&b_key), record_path(&a_key)).unwrap();
        closed("another project's record");

        let mut damaged: serde_json::Value = serde_json::from_slice(&a_record).unwrap();
        let slot = if damaged["pending"].is_null() {
            "record"
        } else {
            "pending"
        };
        damaged[slot]["after_json"] = serde_json::json!("{\"tampered\":true}");
        fs::write(record_path(&a_key), serde_json::to_vec(&damaged).unwrap()).unwrap();
        closed("mirror bytes that do not match their fingerprint");

        fs::write(record_path(&a_key), b"{ torn").unwrap();
        closed("torn record");

        fs::write(record_path(&a_key), &a_record).unwrap();
        crate::try_mutate_scheduler_prefs(&a_path, |prefs| {
            prefs.merged_issues.push(7486);
            Ok(())
        })
        .unwrap();
        assert!(load().is_ok());
    }

    #[test]
    fn only_the_desktop_app_start_changes_the_storage_an_older_binary_reads() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (a_path, _, b_path, _) = two_active_sources();
        // Exactly how a binary older than the split decodes the registry.
        let older_binary_reads = || {
            serde_json::from_slice::<serde_json::Value>(&fs::read(super::path()).unwrap())
                .ok()
                .filter(|registry| registry["schema_version"].as_u64() <= Some(3))
                .is_some_and(|registry| {
                    registry["sources"]
                        .as_object()
                        .unwrap()
                        .values()
                        .all(|source| source["after_json"].is_string())
                })
        };
        // A helper CLI of this version works on the schema 3 file in place:
        // commits, core changes and a late enrollment all leave it readable.
        rename_first_member(&a_path, "Renamed Cedar");
        crate::try_mutate_scheduler_prefs(&b_path, |prefs| {
            prefs.merged_issues.push(7486);
            Ok(())
        })
        .unwrap();
        let late = gwt_core::paths::gwt_home().join("late-project");
        fs::create_dir_all(&late).unwrap();
        crate::try_mutate_scheduler_prefs(
            &crate::scheduler_prefs_path_for_repo_path(&late),
            |prefs| {
                prefs.merged_issues.push(1);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(storage_schema(), 3);
        assert!(!records_dir().exists());
        assert!(!schema3_backup_path().exists());
        assert!(older_binary_reads());

        assert!(migrate_to_split_storage().unwrap());
        assert!(
            !older_binary_reads(),
            "an older binary fails closed instead of reading a partial registry"
        );
        assert!(
            serde_json::from_slice::<Registry>(&fs::read(super::path()).unwrap()).is_err(),
            "the schema 3 decoder rejects the split core"
        );
        // The same helper CLI keeps working on the storage it now finds.
        rename_first_member(&a_path, "Split Cedar");
        assert_eq!(first_member_name(&a_path), "Split Cedar");
        assert_eq!(storage_schema(), SPLIT_SCHEMA_VERSION);
    }

    #[test]
    fn split_storage_enrolls_projects_and_serves_them_concurrently() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (a_path, _, b_path, _) = two_split_sources();
        let late = gwt_core::paths::gwt_home().join("late-project");
        fs::create_dir_all(&late).unwrap();
        let late_path = crate::scheduler_prefs_path_for_repo_path(&late);
        crate::try_mutate_scheduler_prefs(&late_path, |prefs| {
            prefs.merged_issues.push(0);
            Ok(())
        })
        .unwrap();
        assert_eq!(storage_schema(), SPLIT_SCHEMA_VERSION);
        assert!(record_path(&source_key(&late_path).unwrap()).exists());

        // One writer per project, as one daemon per project, plus a shared-core writer.
        let paths = [a_path.clone(), b_path, late_path];
        let home = home.path();
        std::thread::scope(|scope| {
            for path in &paths {
                scope.spawn(move || {
                    let _home = ScopedGwtHome::set(home);
                    for issue in 1..=20 {
                        crate::try_mutate_scheduler_prefs(path, |prefs| {
                            prefs.merged_issues.push(issue);
                            Ok(())
                        })
                        .unwrap();
                        crate::load_scheduler_prefs(path).unwrap();
                    }
                });
            }
            scope.spawn(|| {
                let _home = ScopedGwtHome::set(home);
                for index in 0..10 {
                    rename_first_member(&a_path, &format!("Cedar {index}"));
                }
            });
        });
        for path in &paths {
            let prefs = crate::load_scheduler_prefs(path).unwrap();
            assert_eq!(
                prefs
                    .merged_issues
                    .iter()
                    .filter(|issue| **issue > 0)
                    .count(),
                20,
                "{}",
                path.display()
            );
            assert_eq!(
                fs::read(path).unwrap(),
                fs::read(path.with_extension("committed.json")).unwrap()
            );
        }
        assert_eq!(first_member_name(&a_path), "Cedar 9");
        let status = status(None).unwrap();
        assert_eq!(status.phase, RegistryPhase::Active);
        assert!(status
            .projects
            .iter()
            .all(|row| !row.conflict && !row.pending && !row.floor_conflict));
    }

    /// Prints the same `held_ms` the "Issues prefs lock released" record reports.
    /// `cargo test -p gwt --lib --release measure_prefs_lock_held_ms -- --ignored --nocapture`
    #[test]
    #[ignore = "measurement, not an assertion"]
    fn measure_prefs_lock_held_ms() {
        measure_prefs_lock_held(false);
    }

    /// The same measurement after the desktop app moved to split storage.
    #[test]
    #[ignore = "measurement, not an assertion"]
    fn measure_split_prefs_lock_held_ms() {
        measure_prefs_lock_held(true);
    }

    /// Issue #7486 AC-4: the daemons one GUI start launches together must not
    /// queue behind each other's durable writes.
    #[test]
    fn a_record_write_excludes_shared_writers_but_not_another_projects_transaction() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (a_path, _, b_path, _) = two_split_sources();
        let home = home.path().to_path_buf();
        let other = b_path.clone();
        BEFORE_RECORD_WRITE.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(move || {
                let within = |budget: u64| {
                    gwt_core::operation_deadline::ScopedOperationDeadline::enter(
                        gwt_core::operation_deadline::now()
                            + std::time::Duration::from_millis(budget),
                    )
                };
                std::thread::scope(|scope| {
                    let transaction = scope.spawn(|| {
                        let _home = ScopedGwtHome::set(&home);
                        // Ample: a transaction that still queued would spend all of it.
                        let _deadline = within(5_000);
                        crate::try_mutate_scheduler_prefs(&other, |prefs| {
                            prefs.merged_issues.push(7);
                            Ok(())
                        })
                    });
                    transaction
                        .join()
                        .unwrap()
                        .expect("another project commits during this durable write");
                    // A roster change through another project's transaction
                    // commits its pending record and the core meanwhile.
                    scope
                        .spawn(|| {
                            let _home = ScopedGwtHome::set(&home);
                            let _deadline = within(5_000);
                            rename_first_member(&other, "Interleaved Cedar");
                        })
                        .join()
                        .unwrap();
                    let shared_writer = scope.spawn(|| {
                        let _home = ScopedGwtHome::set(&home);
                        let _deadline = within(100);
                        lock().map(drop)
                    });
                    assert!(
                        shared_writer.join().unwrap().is_err(),
                        "a writer of shared state waits for the open record write"
                    );
                    let older_binary = scope.spawn(|| {
                        let _home = ScopedGwtHome::set(&home);
                        let _deadline = within(100);
                        NamedFileLock::acquire(&lock_path().unwrap(), "shared Agent registry")
                            .map(drop)
                    });
                    assert!(
                        older_binary.join().unwrap().is_err(),
                        "a binary that knows only the registry lock waits as well"
                    );
                });
            }));
        });
        crate::try_mutate_scheduler_prefs(&a_path, |prefs| {
            prefs.merged_issues.push(1);
            Ok(())
        })
        .unwrap();
        assert!(BEFORE_RECORD_WRITE.with(|slot| slot.borrow().is_none()));
        for path in [&a_path, &b_path] {
            assert_eq!(first_member_name(path), "Interleaved Cedar");
        }
        for (path, issue) in [(&a_path, 1), (&b_path, 7)] {
            assert!(crate::load_scheduler_prefs(path)
                .unwrap()
                .merged_issues
                .contains(&issue));
            assert_eq!(
                fs::read(path).unwrap(),
                fs::read(path.with_extension("committed.json")).unwrap()
            );
        }
        let status = status(None).unwrap();
        assert!(status
            .projects
            .iter()
            .all(|row| !row.conflict && !row.pending && !row.floor_conflict));
    }

    /// Every path takes the core lock before the registry lock, and a binary
    /// that knows only the registry lock still excludes a project transaction.
    #[test]
    fn registry_locks_are_taken_core_first_and_exclude_an_older_binary() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (a_path, ..) = two_split_sources();
        let home = home.path();
        let blocked = |attempt: &(dyn Fn() -> io::Result<()> + Sync)| {
            std::thread::scope(|scope| {
                scope
                    .spawn(|| {
                        let _home = ScopedGwtHome::set(home);
                        let _deadline =
                            gwt_core::operation_deadline::ScopedOperationDeadline::enter(
                                gwt_core::operation_deadline::now()
                                    + std::time::Duration::from_millis(100),
                            );
                        attempt().unwrap_err().to_string()
                    })
                    .join()
                    .unwrap()
            })
        };
        let transaction = || crate::try_mutate_scheduler_prefs(&a_path, |_| Ok(())).map(drop);
        let shared_writer = || lock().map(drop);
        {
            let _both = lock().unwrap();
            for error in [blocked(&transaction), blocked(&shared_writer)] {
                assert!(
                    error.contains("operation=shared Agent registry core;"),
                    "{error}"
                );
            }
        }
        {
            let _older_binary =
                NamedFileLock::acquire(&lock_path().unwrap(), "shared Agent registry").unwrap();
            for error in [blocked(&transaction), blocked(&shared_writer)] {
                assert!(
                    error.contains("operation=shared Agent registry;"),
                    "{error}"
                );
            }
        }
        transaction().unwrap();
    }

    /// The record write after the core lock is released is interrupted once
    /// the new record is visible but before its durability is confirmed.
    #[test]
    fn interrupted_record_write_stays_committed_and_leaves_other_projects_open() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (a_path, _, b_path, _) = two_split_sources();
        let record = record_path(&source_key(&a_path).unwrap());
        let marker = record_unconfirmed_path(&source_key(&a_path).unwrap());
        let mirror_before = fs::read(&a_path).unwrap();
        fs::write(record.with_extension("parent-sync-fail-once"), b"").unwrap();
        {
            let _fail = ScopedEnvOverride::set(
                "GWT_TEST_FAIL_ISSUE_MONITOR_PREFS_PARENT_SYNC_ONCE",
                &record,
            );
            assert!(crate::try_mutate_scheduler_prefs(&a_path, |prefs| {
                prefs.merged_issues.push(7486);
                Ok(())
            })
            .is_err());
        }
        assert!(marker.exists());
        assert_eq!(fs::read(&a_path).unwrap(), mirror_before);
        crate::try_mutate_scheduler_prefs(&b_path, |prefs| {
            prefs.merged_issues.push(7);
            Ok(())
        })
        .unwrap();
        assert_eq!(
            crate::load_scheduler_prefs(&a_path).unwrap().merged_issues,
            [7486],
            "the visible record is the committed generation"
        );
        take_registry_io_for_test();
        let (replayed, ()) = crate::try_mutate_scheduler_prefs(&a_path, |_| Ok(())).unwrap();
        let io = take_registry_io_for_test();
        assert_eq!(replayed.merged_issues, [7486]);
        assert_eq!(
            (io.durability_confirmations, io.mirror_publishes),
            (1, 1),
            "{io:?}"
        );
        assert!(!marker.exists());
        assert_eq!(
            fs::read(&a_path).unwrap(),
            fs::read(a_path.with_extension("committed.json")).unwrap()
        );
        let status = status(None).unwrap();
        assert!(status
            .projects
            .iter()
            .all(|row| !row.conflict && !row.pending && !row.floor_conflict));
    }

    /// A record write that could not confirm its durability left its marker.
    #[test]
    fn an_unconfirmed_record_write_is_confirmed_by_the_next_transaction() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (a_path, ..) = two_split_sources();
        let marker = record_unconfirmed_path(&source_key(&a_path).unwrap());
        assert_eq!(marker, a_path.with_file_name("agents.unconfirmed"));
        fs::write(&marker, b"").unwrap();
        let record = record_path(&source_key(&a_path).unwrap());
        fs::write(record.with_extension("parent-sync-fail-once"), b"").unwrap();
        {
            let _fail = ScopedEnvOverride::set(
                "GWT_TEST_FAIL_ISSUE_MONITOR_PREFS_PARENT_SYNC_ONCE",
                &record,
            );
            assert!(crate::try_mutate_scheduler_prefs(&a_path, |_| Ok(())).is_err());
            assert!(marker.exists());
        }
        take_registry_io_for_test();
        crate::try_mutate_scheduler_prefs(&a_path, |_| Ok(())).unwrap();
        assert_eq!(take_registry_io_for_test().durability_confirmations, 1);
        assert!(!marker.exists());
        crate::try_mutate_scheduler_prefs(&a_path, |prefs| {
            prefs.merged_issues.push(1);
            Ok(())
        })
        .unwrap();
        assert_eq!(take_registry_io_for_test().durability_confirmations, 0);
        assert!(!marker.exists());
    }

    /// Issue #8551 AC-3: a registry written by a newer gwt stops this build
    /// with a message that asks for an update, and is never overwritten.
    #[test]
    fn a_newer_registry_schema_asks_for_an_update_and_is_left_untouched() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (a_path, ..) = two_split_sources();
        let mut core: serde_json::Value =
            serde_json::from_slice(&fs::read(super::path()).unwrap()).unwrap();
        core["schema_version"] = serde_json::json!(PROJECT_RECORDS_SCHEMA_VERSION + 1);
        core["field_from_a_newer_gwt"] = serde_json::json!(true);
        let newer = serde_json::to_vec(&core).unwrap();
        fs::write(super::path(), &newer).unwrap();

        let error = load().unwrap_err().to_string();
        assert!(error.contains("Update gwt"), "{error}");
        let error = crate::try_mutate_scheduler_prefs(&a_path, |prefs| {
            prefs.merged_issues.push(1);
            Ok(())
        })
        .unwrap_err()
        .to_string();
        assert!(error.contains("Update gwt"), "{error}");
        assert_eq!(fs::read(super::path()).unwrap(), newer);
    }

    /// Issue #8551 AC-2: reading PM status takes neither a lock nor an fsync,
    /// so client reconnects and PM screen refreshes never queue behind writers.
    #[test]
    fn pm_status_read_takes_no_lock_and_no_fsync() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        two_split_sources();
        let root = home.path().join("repo");
        fs::create_dir_all(&root).unwrap();
        let pm_path = crate::pm_registry::pm_prefs_path_for_repo_path(&root);

        let (held_tx, held_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let holder_home = home.path().to_path_buf();
        let holder_pm = pm_path.clone();
        let holder = std::thread::spawn(move || {
            let _home = ScopedGwtHome::set(&holder_home);
            crate::pm_registry::with_pm_prefs_snapshot(&holder_pm, |_| {
                let _registry = lock()?;
                held_tx.send(()).unwrap();
                release_rx.recv().ok();
                Ok(())
            })
            .unwrap();
        });
        held_rx.recv().unwrap();

        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let reader_home = home.path().to_path_buf();
        std::thread::spawn(move || {
            let _home = ScopedGwtHome::set(&reader_home);
            take_registry_io_for_test();
            let read = pm_profile_status_snapshot(&root).map(|_| ());
            done_tx
                .send((read, take_registry_io_for_test().durability_confirmations))
                .ok();
        });
        // test-hygiene: allow-wall-clock-deadline The held locks are proven by the holder's channel; a read that waits for them never returns, so the timeout only turns that hang into a failure.
        let outcome = done_rx.recv_timeout(std::time::Duration::from_secs(20));
        release_tx.send(()).unwrap();
        holder.join().unwrap();
        let (read, confirmations) = outcome.expect("PM status read waited for a writer's locks");
        read.unwrap();
        assert_eq!(confirmations, 0);
    }

    /// One saving writer per project, all started together, as the daemons of
    /// one GUI start. Prints each transaction's whole elapsed time, which is
    /// what `SCHEDULER_PREFS_BUDGET` (250 ms) bounds.
    /// `cargo test -p gwt --lib --release measure_concurrent_projects_prefs_transaction_ms -- --ignored --nocapture`
    #[test]
    #[ignore = "measurement, not an assertion"]
    fn measure_concurrent_projects_prefs_transaction_ms() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (a_path, _, b_path, _) = two_split_sources();
        let mut paths = vec![a_path, b_path];
        for index in 0..6 {
            let root = gwt_core::paths::gwt_home().join(format!("project-{index}"));
            fs::create_dir_all(&root).unwrap();
            paths.push(crate::scheduler_prefs_path_for_repo_path(&root));
        }
        let padding: Vec<u64> = (0..46_000).map(|index| 1_000_000 + index).collect();
        for path in &paths {
            crate::try_mutate_scheduler_prefs(path, |prefs| {
                prefs.merged_issues = padding.clone().into();
                Ok(())
            })
            .unwrap();
        }
        let home = home.path();
        let start = std::sync::Barrier::new(paths.len());
        let mut samples: Vec<f64> = std::thread::scope(|scope| {
            let writers: Vec<_> = paths
                .iter()
                .map(|path| {
                    let start = &start;
                    scope.spawn(move || {
                        let _home = ScopedGwtHome::set(home);
                        start.wait();
                        (0..20)
                            .map(|issue| {
                                let began = std::time::Instant::now();
                                crate::try_mutate_scheduler_prefs(path, |prefs| {
                                    prefs.merged_issues.push(issue);
                                    Ok(())
                                })
                                .unwrap();
                                began.elapsed().as_secs_f64() * 1000.0
                            })
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            writers
                .into_iter()
                .flat_map(|writer| writer.join().unwrap())
                .collect()
        });
        samples.sort_by(f64::total_cmp);
        println!(
            "projects={} mirror={}B transaction(median,p90,max)=({:.1},{:.1},{:.1})ms",
            paths.len(),
            fs::metadata(&paths[0]).unwrap().len(),
            samples[samples.len() / 2],
            samples[samples.len() * 9 / 10],
            samples[samples.len() - 1],
        );
    }

    fn measure_prefs_lock_held(split: bool) {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (a_path, _, b_path, _) = two_active_sources();
        if split {
            assert!(migrate_to_split_storage().unwrap());
        }
        let padding: Vec<u64> = (0..46_000).map(|index| 1_000_000 + index).collect();
        for path in [&a_path, &b_path] {
            crate::try_mutate_scheduler_prefs(path, |prefs| {
                prefs.merged_issues = padding.clone().into();
                Ok(())
            })
            .unwrap();
        }
        let median = |mut samples: Vec<f64>| {
            samples.sort_by(f64::total_cmp);
            (samples[samples.len() / 2], samples[samples.len() * 9 / 10])
        };
        let mut unchanged = Vec::new();
        let mut committed = Vec::new();
        for index in 0..40 {
            crate::try_mutate_scheduler_prefs(&a_path, |_| Ok(())).unwrap();
            unchanged.push(crate::scheduler::prefs_lock_held_ms_for_test());
            crate::try_mutate_scheduler_prefs(&a_path, |prefs| {
                prefs.merged_issues.push(index);
                Ok(())
            })
            .unwrap();
            committed.push(crate::scheduler::prefs_lock_held_ms_for_test());
        }
        println!(
            "registry={}B mirror={}B unchanged(median,p90)={:?}ms commit(median,p90)={:?}ms",
            fs::metadata(super::path()).unwrap().len(),
            fs::metadata(&a_path).unwrap().len(),
            median(unchanged),
            median(committed),
        );
    }

    /// Issue #8121: a record is read far more often than it is rewritten, so
    /// the bytes a read already proved are not decoded again.
    #[test]
    fn an_unchanged_registry_generation_is_decoded_once() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (a_path, a_key, _, b_key) = two_split_sources();
        let first = load().unwrap().unwrap();
        take_registry_io_for_test();

        let second = load().unwrap().unwrap();
        let io = take_registry_io_for_test();
        assert_eq!(io.mirror_decodes, 0, "{io:?}");
        assert_eq!(io.validated_payloads.len(), 2, "{io:?}");
        assert!(io.validated_payloads.contains(&b_key), "{io:?}");
        assert_eq!(
            second.sources[&a_key].after_json,
            first.sources[&a_key].after_json
        );

        crate::try_mutate_scheduler_prefs(&a_path, |prefs| {
            prefs.merged_issues.push(8121);
            Ok(())
        })
        .unwrap();
        let third = load().unwrap().unwrap();
        assert_ne!(
            third.sources[&a_key].after_json,
            first.sources[&a_key].after_json
        );
        assert_eq!(
            decode(Some(&third.sources[&a_key].after_json))
                .unwrap()
                .merged_issues,
            vec![8121]
        );
    }

    /// Issue #7550: what a transaction costs grows with its project's record,
    /// so the new generation is proven once and each committed generation is
    /// decoded once, by the first read of its bytes (Issue #8121).
    #[test]
    fn a_prefs_transaction_decodes_each_mirror_generation_once() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (a_path, ..) = two_split_sources();
        take_registry_io_for_test();

        crate::try_mutate_scheduler_prefs(&a_path, |prefs| {
            prefs.merged_issues.push(7550);
            Ok(())
        })
        .unwrap();
        assert_eq!(take_registry_io_for_test().mirror_decodes, 1);

        crate::try_mutate_scheduler_prefs(&a_path, |_| Ok(())).unwrap();
        assert_eq!(take_registry_io_for_test().mirror_decodes, 1);

        let saved = crate::load_scheduler_prefs(&a_path).unwrap();
        assert_eq!(take_registry_io_for_test().mirror_decodes, 0);
        assert_eq!(saved.merged_issues, vec![7550]);
    }

    /// Issue #7550: a writer that edits the prefs directly saves them under
    /// the same retention rule, and the mirror it shrinks first is kept once.
    #[test]
    fn every_registry_writer_saves_under_the_retention_rule_and_keeps_the_first_mirror() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (a_path, ..) = two_split_sources();
        let kept = pre_retention_mirror_path(&a_path);
        let closed = |issue_number| crate::scheduler::IssueClosureRecord {
            issue_number,
            generation: 1,
            state: crate::scheduler::IssueClosureState::Closed,
            evidence: Default::default(),
            issue_updated_at: None,
            reopened_after_close: false,
        };
        let identity = |issue_number| crate::scheduler::SchedulerClaimIdentity {
            issue_number,
            claim_id: format!("gwt-queue:{issue_number}:claim"),
            owner: "host:user:1".into(),
        };
        // What a version without the rule committed.
        let mut legacy = decode(Some(&fs::read_to_string(&a_path).unwrap())).unwrap();
        legacy.closure_records = vec![closed(1)].into();
        legacy.claim_identities = vec![identity(1), identity(2)];
        let legacy_json = mirror_json(&legacy, None, None, ClosedHistoryPlace::InRecord).unwrap();
        let mut registry = load().unwrap().unwrap();
        let key = source_key(&a_path).unwrap();
        let source = registry.sources.get_mut(&key).unwrap();
        source.before_sha256 = source.after_sha256.clone();
        source.floor_before_sha256 = source.after_sha256.clone();
        source.after_sha256 = fingerprint(&legacy_json);
        source.after_json = legacy_json.clone();
        save(&registry).unwrap();
        publish_verified(&registry.sources[&key], &a_path).unwrap();
        assert_eq!(
            crate::load_scheduler_prefs(&a_path)
                .unwrap()
                .claim_identities,
            vec![identity(1), identity(2)],
            "reading never drops anything"
        );
        assert!(!kept.exists());

        let (saved, ()) = crate::try_mutate_scheduler_prefs(&a_path, |prefs| {
            prefs.merged_issues.push(7550);
            Ok(())
        })
        .unwrap();

        assert_eq!(saved.claim_identities, vec![identity(2)]);
        assert_eq!(fs::read_to_string(&kept).unwrap(), legacy_json);

        // A writer that puts a retired entry back saves without it, and the
        // kept mirror stays the first generation.
        let (saved, ()) = crate::try_mutate_scheduler_prefs(&a_path, |prefs| {
            prefs.claim_identities.insert(0, identity(1));
            Ok(())
        })
        .unwrap();
        assert_eq!(saved.claim_identities, vec![identity(2)]);
        assert_eq!(
            crate::load_scheduler_prefs(&a_path)
                .unwrap()
                .claim_identities,
            vec![identity(2)]
        );
        assert_eq!(fs::read_to_string(&kept).unwrap(), legacy_json);
    }

    /// The mirror encoder as it was before Issue #7550, kept as the oracle for
    /// the bytes a project commits.
    fn mirror_json_before_7550(
        prefs: &SchedulerPrefs,
        original: Option<&str>,
    ) -> io::Result<String> {
        let mut mirror = prefs.clone();
        mirror.schema_version = 2;
        mirror.agent_roster = None;
        let mut profiles = mirror.launch_profile_pool();
        for profile in &mut profiles {
            if profile.agent_member_id.is_none() {
                continue;
            }
            profile.model = None;
            profile.reasoning = None;
            profile.version = None;
            profile.fast_mode = false;
            profile.codex_speed = gwt_agent::CodexSpeed::Off;
        }
        mirror.set_launch_profile_pool(profiles);
        let mut value = original
            .map(serde_json::from_str::<serde_json::Value>)
            .transpose()
            .map_err(io::Error::other)?
            .unwrap_or_else(|| serde_json::json!({}));
        let object = value
            .as_object_mut()
            .ok_or_else(|| invalid("Project preferences must be an object"))?;
        let mut known =
            serde_json::to_value(SchedulerPrefs::default()).map_err(io::Error::other)?;
        if let Some(original) = original {
            let before = serde_json::to_value(decode(Some(original))?).map_err(io::Error::other)?;
            known
                .as_object_mut()
                .expect("prefs object")
                .extend(before.as_object().expect("prefs object").clone());
        }
        for key in known.as_object().expect("prefs object").keys() {
            object.remove(key);
        }
        object.remove("agent_roster");
        object.extend(
            serde_json::to_value(mirror)
                .map_err(io::Error::other)?
                .as_object()
                .expect("prefs object")
                .clone(),
        );
        serde_json::to_string_pretty(&value).map_err(io::Error::other)
    }

    /// Issue #7550: reusing the committed decode changes how the mirror is
    /// encoded, never one byte of what is committed.
    #[test]
    fn the_mirror_a_project_commits_is_byte_identical_to_the_previous_encoder() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (a_path, ..) = two_split_sources();
        let (projected, ()) = crate::try_mutate_scheduler_prefs(&a_path, |prefs| {
            fill_heavy_prefs_for_test(prefs);
            Ok(())
        })
        .unwrap();
        let committed = fs::read_to_string(&a_path).unwrap();
        // What an older or newer version wrote: fields this version does not
        // know, a known field written empty, a roster, and a legacy field.
        let mut foreign: serde_json::Value = serde_json::from_str(&committed).unwrap();
        foreign["future_field"] = serde_json::json!({"nested": [3, 1, {"z": null, "a": "é\n"}]});
        foreign["another_future_field"] = serde_json::json!("text");
        foreign["requeue_audit"] = serde_json::json!([]);
        foreign["launch_usage_threshold_percent"] = serde_json::json!(80);
        foreign["agent_roster"] =
            serde_json::json!({"schema_version": 1, "revision": 1, "members": []});
        let foreign = serde_json::to_string(&foreign).unwrap();
        let mut changed = projected.clone();
        changed.merged_issues.push(7550);
        changed.closure_records.truncate(3);
        changed.claim_diagnostics.clear();

        let mut compared = 0;
        for original in [None, Some(committed.as_str()), Some(foreign.as_str())] {
            let decoded = original.map(|original| decode(Some(original)).unwrap());
            for prefs in [&projected, &changed, &SchedulerPrefs::default()] {
                let expected = mirror_json_before_7550(prefs, original).unwrap();
                assert_eq!(
                    mirror_json(prefs, original, None, ClosedHistoryPlace::InRecord).unwrap(),
                    expected
                );
                assert_eq!(
                    mirror_json(
                        prefs,
                        original,
                        decoded.as_ref(),
                        ClosedHistoryPlace::InRecord
                    )
                    .unwrap(),
                    expected
                );
                compared += 1;
            }
        }
        assert_eq!(compared, 9);
        assert!(mirror_json_before_7550(&changed, Some(&foreign))
            .unwrap()
            .contains("\"future_field\""));
        for malformed in ["[1]", "{"] {
            assert_eq!(
                mirror_json(
                    &projected,
                    Some(malformed),
                    Some(&projected),
                    ClosedHistoryPlace::InRecord
                )
                .unwrap_err()
                .to_string(),
                mirror_json_before_7550(&projected, Some(malformed))
                    .unwrap_err()
                    .to_string()
            );
        }
    }

    /// One project's transactions on the 1.3 MB record Issue #7550 reported:
    /// the read before the lock, an unchanged transaction and a saving one.
    /// `cargo test -p gwt --lib --release measure_heavy_record_prefs_transaction_ms -- --ignored --nocapture`
    #[test]
    #[ignore = "measurement, not an assertion"]
    fn measure_heavy_record_prefs_transaction_ms() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (a_path, a_key, ..) = two_split_sources();
        crate::try_mutate_scheduler_prefs(&a_path, |prefs| {
            fill_heavy_prefs_for_test(prefs);
            Ok(())
        })
        .unwrap();
        let ms = |began: std::time::Instant| began.elapsed().as_secs_f64() * 1000.0;
        let median = |mut samples: Vec<f64>| {
            samples.sort_by(f64::total_cmp);
            samples[samples.len() / 2]
        };
        let (mut read, mut unchanged, mut saved) = (Vec::new(), Vec::new(), Vec::new());
        for index in 0..40 {
            let began = std::time::Instant::now();
            crate::load_scheduler_prefs(&a_path).unwrap();
            read.push(ms(began));
            let began = std::time::Instant::now();
            crate::try_mutate_scheduler_prefs(&a_path, |_| Ok(())).unwrap();
            unchanged.push(ms(began));
            let began = std::time::Instant::now();
            crate::try_mutate_scheduler_prefs(&a_path, |prefs| {
                prefs.merged_issues.push(index);
                Ok(())
            })
            .unwrap();
            saved.push(ms(began));
        }
        println!(
            "mirror={}B record={}B read={:.1}ms unchanged={:.1}ms saved={:.1}ms (medians)",
            fs::metadata(&a_path).unwrap().len(),
            fs::metadata(record_path(&a_key)).unwrap().len(),
            median(read),
            median(unchanged),
            median(saved),
        );
    }
}
