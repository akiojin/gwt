//! Issue #8550 (Phase 1a of #8541): convert the PM and Agent state spread over
//! `pm.json`, the shared Agent registry and the Session files into the new
//! sources of truth — one `project-state/agents.json` per project and the
//! machine-wide `machine-state/roster.json`.
//!
//! Nothing here switches a runtime read or write path (Phase 1b, #8551). The
//! conversion only reads the legacy files and only creates new files, so it
//! can run any number of times and rolling back is deleting its outputs.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::agent_names::{AgentAssignmentRole, AgentMemberAssignment};

pub const AGENTS_FILE: &str = "agents.json";
pub const MARKER_FILE: &str = "agents.migration.json";
pub const ROSTER_FILE: &str = "roster.json";
pub const QUARANTINE_DIR: &str = "migration-quarantine";

const AGENTS_SCHEMA_VERSION: u32 = 1;
const MIGRATION_VERSION: u32 = 1;
const ROSTER_SCHEMA_VERSION: u32 = 1;

/// One project's Agents: its PM and the members working on it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectAgents {
    pub schema_version: u32,
    pub project_key: String,
    /// The member chosen to be this project's PM, running or not.
    pub pm_member_id: Option<String>,
    /// The registered PM conversation, when all legacy records agreed on it.
    pub pm: Option<PmEntry>,
    /// A registration the legacy records disagreed on; kept for repair.
    pub pm_review: Option<PmReview>,
    pub assignments: Vec<AssignmentEntry>,
    /// PM-worktree Sessions that are not the registered PM conversation.
    pub legacy_pm_sessions: Vec<String>,
    pub session_accounts: BTreeMap<String, SessionAccount>,
}

impl ProjectAgents {
    /// Superseded PM conversations and one awaiting repair never come back
    /// on their own; only an explicit resume may reopen them.
    pub fn auto_restorable(&self, session_id: &str) -> bool {
        !self.legacy_pm_sessions.iter().any(|id| id == session_id)
            && self
                .pm_review
                .as_ref()
                .and_then(|review| review.session_id.as_deref())
                != Some(session_id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PmEntry {
    pub member_id: String,
    pub session_id: String,
    pub agent_id: String,
    pub agent_session_id: Option<String>,
    pub worktree_path: PathBuf,
    pub created_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PmReview {
    pub session_id: Option<String>,
    pub reason: String,
    /// Directory name under `project-state/migration-quarantine/`.
    pub quarantine: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssignmentState {
    Active,
    Ended,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssignmentEntry {
    pub member_id: String,
    pub state: AssignmentState,
    pub issue_number: Option<u64>,
    pub spec_number: Option<u64>,
    pub session_id: Option<String>,
    pub delivery_id: Option<String>,
    pub host_id: String,
    pub host_pid: u32,
    pub host_started_at: Option<u64>,
}

/// The account a conversation runs under. A conversation whose account
/// cannot be decided is `Unknown` and must not resume without confirmation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SessionAccount {
    Recorded { account_id: String },
    Inferred { account_id: String },
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectMigration {
    /// The project has no `project-state` directory.
    NotApplicable,
    AlreadyMigrated,
    Migrated {
        quarantined: bool,
    },
}

/// The registry fields the conversion reads. Lenient on purpose: schema 3
/// and split schema 4 both carry them at the top level.
#[derive(Debug, Default, Deserialize)]
struct RegistryView {
    #[serde(default)]
    revision: u64,
    #[serde(default)]
    roster: Value,
    #[serde(default)]
    profiles: Value,
    #[serde(default)]
    project_assignments: BTreeMap<String, BTreeMap<String, AgentMemberAssignment>>,
    #[serde(default)]
    pm_projects: BTreeMap<String, PmProjectView>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub(crate) struct PmProjectView {
    #[serde(default)]
    member_id: Option<String>,
    #[serde(default)]
    legacy_sessions: BTreeMap<String, LegacyProofView>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LegacyProofView {
    member_id: String,
    session_identity_sha256: String,
}

#[derive(Debug, Deserialize)]
struct PmJsonView {
    #[serde(default)]
    registration: Option<crate::pm_registry::PmRegistration>,
}

/// What every project's conversion shares: the registry, the Sessions and the
/// accounts, read once.
pub struct MachineInputs {
    registry_raw: Option<String>,
    registry: RegistryView,
    sessions: Vec<(gwt_agent::Session, PathBuf)>,
    accounts_by_tool: BTreeMap<String, Vec<String>>,
}

impl MachineInputs {
    pub fn load(home: &Path) -> io::Result<Self> {
        let registry_raw = read_optional(&home.join("machine-state/agent-registry.json"))?;
        let registry = match registry_raw.as_deref() {
            Some(raw) => serde_json::from_str(raw).map_err(io::Error::other)?,
            None => RegistryView::default(),
        };
        let mut sessions = Vec::new();
        if let Ok(entries) = fs::read_dir(home.join("sessions")) {
            for entry in entries {
                let path = entry?.path();
                if path.extension().and_then(|ext| ext.to_str()) != Some("toml") {
                    continue;
                }
                // An unreadable Session belongs to no project's conversion; it
                // stays where it is for the runtime to report.
                if let Ok(session) = gwt_agent::Session::load(&path) {
                    sessions.push((session, path));
                }
            }
        }
        sessions.sort_by(|left, right| left.0.id.cmp(&right.0.id));
        let mut accounts_by_tool: BTreeMap<String, Vec<String>> = BTreeMap::new();
        if let Some(raw) = read_optional(&home.join("machine-state/execution-environments.json"))? {
            let store: crate::execution_environments::Store =
                serde_json::from_str(&raw).map_err(io::Error::other)?;
            for account in store.accounts {
                accounts_by_tool
                    .entry(account.tool)
                    .or_default()
                    .push(account.id);
            }
        }
        Ok(Self {
            registry_raw,
            registry,
            sessions,
            accounts_by_tool,
        })
    }
}

/// Write `machine-state/roster.json` from the registry's roster and profiles,
/// unchanged. Returns whether the file was written.
pub fn migrate_machine(home: &Path, inputs: &MachineInputs) -> io::Result<bool> {
    if inputs.registry_raw.is_none() {
        return Ok(false);
    }
    let path = home.join("machine-state").join(ROSTER_FILE);
    let bytes = pretty(&json!({
        "schema_version": ROSTER_SCHEMA_VERSION,
        "registry_revision": inputs.registry.revision,
        "roster": inputs.registry.roster,
        "profiles": inputs.registry.profiles,
    }))?;
    if read_optional_bytes(&path)?.as_deref() == Some(bytes.as_slice()) {
        return Ok(false);
    }
    gwt_core::atomic_file::write_atomic(&path, &bytes)?;
    Ok(true)
}

#[derive(Debug, Serialize, Deserialize)]
struct Marker {
    version: u32,
    migrated_at: String,
    registry_revision: u64,
}

/// Convert one project, once. `host_alive` decides whether an implementation
/// assignment's host still runs: `None` when it cannot be decided.
pub fn migrate_project(
    home: &Path,
    inputs: &MachineInputs,
    key: &str,
    now: &str,
    host_alive: &dyn Fn(&AgentMemberAssignment) -> Option<bool>,
) -> io::Result<ProjectMigration> {
    let project_dir = home.join("projects").join(key);
    let state = project_dir.join("project-state");
    if !state.is_dir() {
        return Ok(ProjectMigration::NotApplicable);
    }
    if let Some(raw) = read_optional(&state.join(MARKER_FILE))? {
        let marker: Marker = serde_json::from_str(&raw).map_err(io::Error::other)?;
        if marker.version >= MIGRATION_VERSION {
            return Ok(ProjectMigration::AlreadyMigrated);
        }
    }
    let pm_raw = read_optional(&state.join("pm.json"))?;
    let registration = match pm_raw.as_deref() {
        Some(raw) => {
            serde_json::from_str::<PmJsonView>(raw)
                .map_err(io::Error::other)?
                .registration
        }
        None => None,
    };
    let sessions: Vec<&(gwt_agent::Session, PathBuf)> = inputs
        .sessions
        .iter()
        .filter(|(session, _)| {
            session.repo_hash.as_deref() == Some(key)
                || session.worktree_path.starts_with(&project_dir)
        })
        .collect();
    let pm_project = inputs
        .registry
        .pm_projects
        .get(key)
        .cloned()
        .unwrap_or_default();
    let assignments = inputs
        .registry
        .project_assignments
        .get(key)
        .cloned()
        .unwrap_or_default();

    let pm_worktree = normalized(&project_dir.join("pm/worktree"));
    let pm_result = resolve_pm(
        &project_dir,
        key,
        registration.as_ref(),
        &pm_project,
        &assignments,
        &sessions,
        |id| {
            inputs.registry.roster["members"]
                .as_array()?
                .iter()
                .any(|entry| entry["agent_member_id"] == id)
                .then(|| id.to_owned())
        },
    );
    let mut quarantined = false;
    let (pm, pm_review) = match pm_result {
        Ok(pm) => (pm, None),
        Err(reason) => {
            quarantined = true;
            let session_id = registration.as_ref().map(|reg| reg.session_id.clone());
            let name = quarantine_name(now);
            let dir = state.join(QUARANTINE_DIR).join(&name);
            fs::create_dir_all(&dir)?;
            let session_file = session_id.as_deref().and_then(|id| {
                sessions
                    .iter()
                    .find(|(session, _)| session.id == id)
                    .map(|(_, path)| path)
            });
            if let Some(raw) = pm_raw.as_deref() {
                gwt_core::atomic_file::write_atomic(&dir.join("pm.json"), raw.as_bytes())?;
            }
            if let Some(path) = session_file {
                fs::copy(path, dir.join(path.file_name().expect("session file name")))?;
            }
            gwt_core::atomic_file::write_atomic(
                &dir.join("registry.json"),
                &pretty(&json!({
                    "registry_revision": inputs.registry.revision,
                    "pm_project": pm_project,
                    "project_assignments": assignments,
                }))?,
            )?;
            gwt_core::atomic_file::write_atomic(
                &dir.join("reason.json"),
                &pretty(
                    &json!({"reason": reason, "session_id": session_id, "quarantined_at": now}),
                )?,
            )?;
            (
                None,
                Some(PmReview {
                    session_id,
                    reason,
                    quarantine: name,
                }),
            )
        }
    };

    let kept: BTreeSet<&str> = pm
        .as_ref()
        .map(|pm| pm.session_id.as_str())
        .into_iter()
        .chain(
            pm_review
                .as_ref()
                .and_then(|review| review.session_id.as_deref()),
        )
        .collect();
    let legacy_pm_sessions = sessions
        .iter()
        .filter(|(session, _)| {
            normalized(&session.worktree_path) == pm_worktree && !kept.contains(session.id.as_str())
        })
        .map(|(session, _)| session.id.clone())
        .collect();

    let session_accounts = sessions
        .iter()
        .map(|(session, _)| (session.id.clone(), account_of(session, inputs)))
        .collect();

    let assignments = assignments
        .iter()
        .filter(|(_, assignment)| assignment.role == AgentAssignmentRole::Implementation)
        .filter_map(|(member, assignment)| {
            let state = match host_alive(assignment)? {
                true => AssignmentState::Active,
                false => AssignmentState::Ended,
            };
            Some(AssignmentEntry {
                member_id: member.clone(),
                state,
                issue_number: assignment.issue_number,
                spec_number: assignment.spec_number,
                session_id: assignment.session_id.clone(),
                delivery_id: assignment.delivery_id.clone(),
                host_id: assignment.host_id.clone(),
                host_pid: assignment.host_pid,
                host_started_at: assignment.host_started_at,
            })
        })
        .collect();

    let agents = ProjectAgents {
        schema_version: AGENTS_SCHEMA_VERSION,
        project_key: key.into(),
        pm_member_id: pm_project.member_id.clone(),
        pm,
        pm_review,
        assignments,
        legacy_pm_sessions,
        session_accounts,
    };
    gwt_core::atomic_file::write_atomic(&state.join(AGENTS_FILE), &pretty(&agents)?)?;
    // The marker is written last: an interrupted run converts again.
    gwt_core::atomic_file::write_atomic(
        &state.join(MARKER_FILE),
        &pretty(&Marker {
            version: MIGRATION_VERSION,
            migrated_at: now.into(),
            registry_revision: inputs.registry.revision,
        })?,
    )?;
    Ok(ProjectMigration::Migrated { quarantined })
}

/// A crash reap can release the assignment while keeping the registration.
/// Resume follows the saved Session even if a successor is selected for NEW.
pub(crate) fn resolve_pm(
    project_dir: &Path,
    key: &str,
    registration: Option<&crate::pm_registry::PmRegistration>,
    pm_project: &PmProjectView,
    assignments: &BTreeMap<String, AgentMemberAssignment>,
    sessions: &[&(gwt_agent::Session, PathBuf)],
    resolve_member: impl FnOnce(&str) -> Option<String>,
) -> Result<Option<PmEntry>, String> {
    let mut pm_assignments = assignments
        .iter()
        .filter(|(_, assignment)| assignment.role == AgentAssignmentRole::Pm);
    let assigned = pm_assignments.next();
    let Some(registration) = registration else {
        if assigned.is_none() {
            return Ok(None);
        }
        return Err("registry has a PM assignment but pm.json has no registration".into());
    };
    if pm_assignments.next().is_some() {
        return Err("registry has multiple PM assignments".into());
    }
    let session = sessions
        .iter()
        .map(|(session, _)| session)
        .find(|session| session.id == registration.session_id)
        .ok_or("registered PM Session file is missing")?;
    if session.agent_id.command() != registration.agent_id {
        return Err("registered PM Session runs another agent than pm.json".into());
    }
    if normalized(&session.worktree_path) != normalized(Path::new(&registration.worktree_path)) {
        return Err("registered PM Session runs in another worktree than pm.json".into());
    }
    let identity = crate::agent_registry::pm_session_identity_in(project_dir, key, session)
        .map_err(|error| error.to_string())?;
    let observed = match session
        .agent_member_id
        .as_deref()
        .filter(|id| !id.is_empty())
    {
        Some(id) => id,
        None => {
            let proof = pm_project
                .legacy_sessions
                .get(&session.id)
                .ok_or("registered PM Session has no member and no legacy proof")?;
            if proof.session_identity_sha256 != identity
                || assigned.is_some_and(|(_, assignment)| {
                    assignment.reservation_id
                        != crate::agent_registry::legacy_pm_reservation(key, &session.id, &identity)
                })
            {
                return Err("legacy proof does not match the registered PM Session".into());
            }
            proof.member_id.as_str()
        }
    };
    let member = resolve_member(observed).ok_or("registered PM member is unavailable")?;
    if let Some((assigned_member, assignment)) = assigned {
        if assigned_member != &member || pm_project.member_id.as_ref() != Some(&member) {
            return Err("PM assignment disagrees with the selected or registered member".into());
        }
        if assignment.session_id.as_deref() != Some(registration.session_id.as_str()) {
            return Err("PM assignment names another Session than pm.json".into());
        }
        if assignment
            .project_key
            .as_deref()
            .is_some_and(|project| project != key)
        {
            return Err("PM assignment belongs to another project".into());
        }
    } else if assignments.contains_key(&member) {
        return Err("registered PM member has a conflicting assignment".into());
    }
    Ok(Some(PmEntry {
        member_id: member,
        session_id: session.id.clone(),
        agent_id: registration.agent_id.clone(),
        agent_session_id: session.agent_session_id.clone(),
        worktree_path: session.worktree_path.clone(),
        created_at: registration.created_at.clone(),
    }))
}

fn account_of(session: &gwt_agent::Session, inputs: &MachineInputs) -> SessionAccount {
    if let Some(account) = session
        .execution_account
        .as_ref()
        .filter(|account| !account.account_id.is_empty())
    {
        return SessionAccount::Recorded {
            account_id: account.account_id.clone(),
        };
    }
    match inputs
        .accounts_by_tool
        .get(session.agent_id.command())
        .map(Vec::as_slice)
    {
        Some([only]) => SessionAccount::Inferred {
            account_id: only.clone(),
        },
        _ => SessionAccount::Unknown,
    }
}

fn quarantine_name(now: &str) -> String {
    now.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

fn normalized(path: &Path) -> PathBuf {
    dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn pretty(value: &impl Serialize) -> io::Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec_pretty(value).map_err(io::Error::other)?;
    bytes.push(b'\n');
    Ok(bytes)
}

fn read_optional(path: &Path) -> io::Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(raw) => Ok(Some(raw)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn read_optional_bytes(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
#[path = "agents_migration_tests.rs"]
mod tests;
