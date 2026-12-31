//! Persistence and history maintenance for the workspace projection family:
//! load/save of `current.json` / `journal.jsonl` / `work_items.json` /
//! `events.jsonl`, legacy-path migration, work-event recording and backfill
//! reconciliation, rebuild-from-events, legacy synthesis, and the
//! stale-detection / classify / prune pipeline.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs,
    io::{ErrorKind, Read, Seek, SeekFrom, Write},
    ops::Range,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{
    coordination::{BoardEntry, BoardEntryKind},
    error::{GwtError, JsonDecodeKind, Result, WorkspaceStateLoadError},
    paths::{
        gwt_project_dir_for_repo_path, gwt_repo_local_work_events_dir,
        gwt_repo_local_work_events_path, gwt_work_event_shard_path,
        gwt_workspace_journal_path_for_repo_path, gwt_workspace_projection_path_for_repo_path,
        gwt_workspace_work_events_closed_path_for_repo_path,
        gwt_workspace_work_events_path_for_repo_path, gwt_workspace_work_items_path_for_repo_path,
        resolve_current_worktree_root,
    },
    timestamp::UtcTimestamp,
};

use super::identity::{canonical_work_branch_identity, canonical_worktree_identity};
use super::io_profile::ProjectionIoPhase;
use super::work_items::non_empty_clone;
use super::*;

/// SPEC-2359 US-41 (FR-151): why a saved Workspace projection is treated as
/// stale by [`workspace_projection_stale_reason`]. `WorktreeMissing` and
/// `PrClosed` come from inspecting `git_details` / `linked_prs`;
/// `TimeThreshold` comes from `updated_at` exceeding
/// [`WorkspaceRetentionConfig::archive_after_days`]; `Compound` is returned
/// when two or more of those conditions hold simultaneously, so callers can
/// surface the strongest evidence without losing information.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StaleReason {
    WorktreeMissing,
    PrClosed,
    TimeThreshold,
    Compound,
    EmptyProjection,
}

impl StaleReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::WorktreeMissing => "worktree_missing",
            Self::PrClosed => "pr_closed",
            Self::TimeThreshold => "time_threshold",
            Self::Compound => "compound",
            Self::EmptyProjection => "empty_projection",
        }
    }
}

/// SPEC-2359 US-41 (FR-152): retention thresholds for the Workspace
/// projection pruner. `archive_after_days` triggers the `Active → Archived`
/// transition; `delete_after_archive_days` triggers the
/// `Archived → physical delete` transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceRetentionConfig {
    pub archive_after_days: u32,
    pub delete_after_archive_days: u32,
}

impl Default for WorkspaceRetentionConfig {
    fn default() -> Self {
        Self {
            archive_after_days: 30,
            delete_after_archive_days: 60,
        }
    }
}

/// Refuse retired HOME state before any default, publish, or receipt replay.
fn ensure_supported_workspace_layout(path: &Path) -> Result<()> {
    let Some(directory) = path.parent() else {
        return Ok(());
    };
    let Some(project) = directory.parent() else {
        return Ok(());
    };
    let name = path.file_name().and_then(|value| value.to_str());
    let retired = match directory.file_name().and_then(|value| value.to_str()) {
        Some("workspace")
            if matches!(
                name,
                Some("current.json" | "work_items.json" | "journal.jsonl")
            ) =>
        {
            Some(path.to_path_buf())
        }
        Some("project-state")
            if matches!(name, Some("current.json" | "works.json" | "journal.jsonl")) =>
        {
            let mut retired = None;
            for (canonical, legacy) in [
                ("current.json", "current.json"),
                ("works.json", "work_items.json"),
                ("journal.jsonl", "journal.jsonl"),
            ] {
                let canonical = directory.join(canonical);
                let legacy = project.join("workspace").join(legacy);
                if !canonical
                    .try_exists()
                    .map_err(|error| WorkspaceStateLoadError::io(&canonical, error))?
                    && legacy
                        .try_exists()
                        .map_err(|error| WorkspaceStateLoadError::io(&legacy, error))?
                {
                    retired = Some(legacy);
                    break;
                }
            }
            retired
        }
        _ => None,
    };
    if let Some(path) = retired {
        return Err(WorkspaceStateLoadError {
            path,
            kind: crate::WorkspaceStateLoadErrorKind::LegacyLayout,
            message: "This legacy HOME layout is no longer imported (upgrade floor: v9.72.1). Install v9.106.0 and open each project to migrate its state before upgrading again.".to_string(),
        }.into());
    }
    Ok(())
}

fn legacy_workspace_projection_path_for_repo_path(repo_path: &Path) -> PathBuf {
    gwt_project_dir_for_repo_path(repo_path).join("workspace/current.json")
}

#[cfg(test)]
fn legacy_workspace_work_items_path_for_repo_path(repo_path: &Path) -> PathBuf {
    gwt_project_dir_for_repo_path(repo_path).join("workspace/work_items.json")
}

fn legacy_workspace_work_events_path_for_repo_path(repo_path: &Path) -> PathBuf {
    gwt_project_dir_for_repo_path(repo_path).join("workspace/work_events.jsonl")
}

fn copy_legacy_workspace_file_if_needed(legacy_path: &Path, canonical_path: &Path) -> Result<()> {
    if canonical_path.exists() || legacy_path == canonical_path || !legacy_path.is_file() {
        return Ok(());
    }
    let bytes = fs::read(legacy_path)?;
    write_workspace_file_if_absent(canonical_path, &bytes)
}

fn write_workspace_file_if_absent(canonical_path: &Path, bytes: &[u8]) -> Result<()> {
    ensure_supported_workspace_layout(canonical_path)?;
    if canonical_path.exists() {
        return Ok(());
    }
    if let Some(parent) = canonical_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let file_name = canonical_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("legacy-workspace-file");
    let temp_path = canonical_path.with_file_name(format!(
        ".{file_name}.migration-{}-{}",
        std::process::id(),
        Uuid::new_v4()
    ));
    {
        let mut file = fs::File::create(&temp_path)?;
        file.write_all(bytes)?;
        sync_file(&file, canonical_path)?;
    }
    match fs::hard_link(&temp_path, canonical_path) {
        Ok(()) => {
            fs::remove_file(&temp_path)?;
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            fs::remove_file(&temp_path)?;
            Ok(())
        }
        Err(error) => {
            let _ = fs::remove_file(&temp_path);
            Err(error.into())
        }
    }
}

fn copy_validated_workspace_work_items_if_needed(
    legacy_path: &Path,
    canonical_path: &Path,
) -> Result<()> {
    if canonical_path.exists() || legacy_path == canonical_path || !legacy_path.is_file() {
        return Ok(());
    }
    let Some(projection) = load_workspace_work_items_from_path(legacy_path)? else {
        return Ok(());
    };
    let bytes = serde_json::to_vec_pretty(&projection)
        .map_err(|error| GwtError::Other(format!("workspace work items json: {error}")))?;
    write_workspace_file_if_absent(canonical_path, &bytes)
}

/// SPEC-2359 Phase W-12 Slice 5b (FR-355): the gitattributes line that joins
/// the append-only Work event log across branch divergence via git's union
/// merge driver. The glob matches the repo-local event log regardless of the
/// directory it is checked out under.
const WORK_EVENTS_GITATTRIBUTES_LINE: &str = "**/.gwt/work/events.jsonl merge=union";

/// SPEC-2359 Phase W-12 Slice 5b (FR-353/FR-358): resolve the repo-local Work
/// event log path (`<repo_root>/.gwt/work/events.jsonl`), running the one-time
/// migration from the home (untracked) sources and ensuring the union-merge
/// gitattribute exists. Returns the repo-local path so every record/read entry
/// point shares one resolution + migration.
///
/// Migration (FR-358) is guarded by existence: when the repo-local event log
/// is absent, the home Project State event log (and its older Workspace path)
/// are copied into it exactly once. Once the repo-local file exists, the home
/// sources are never read again. The copy is idempotent across restarts and
/// across linked worktrees because they all resolve to the same main worktree
/// root.
fn repo_local_work_events_path_with_migration(repo_path: &Path) -> Result<PathBuf> {
    let work_items_path = gwt_workspace_work_items_path_for_repo_path(repo_path);
    with_workspace_work_items_lock(&work_items_path, || {
        repo_local_work_events_path_with_migration_locked(repo_path)
    })
}

fn repo_local_work_events_path_with_migration_locked(repo_path: &Path) -> Result<PathBuf> {
    let events_path = migrate_repo_local_legacy_work_events(repo_path)?;
    ensure_work_events_gitattributes(repo_path)?;
    Ok(events_path)
}

fn migrate_repo_local_legacy_work_events(repo_path: &Path) -> Result<PathBuf> {
    let events_path = gwt_repo_local_work_events_path(repo_path);
    if !events_path.exists() {
        // Primary migration source: the home Project State event log.
        copy_legacy_workspace_file_if_needed(
            &gwt_workspace_work_events_path_for_repo_path(repo_path),
            &events_path,
        )?;
        // Fallback migration source: the older home Workspace event log. Only
        // consulted when neither the repo-local nor the Project State file
        // exists, so the most recent home log always wins.
        copy_legacy_workspace_file_if_needed(
            &legacy_workspace_work_events_path_for_repo_path(repo_path),
            &events_path,
        )?;
    }
    Ok(events_path)
}

/// Resolve the writable immutable event store after preserving any historical
/// home event log in the frozen repo-local compatibility monolith.
fn repo_local_work_event_store_dir_with_migration(repo_path: &Path) -> Result<PathBuf> {
    let work_items_path = gwt_workspace_work_items_path_for_repo_path(repo_path);
    with_workspace_work_items_lock(&work_items_path, || {
        repo_local_work_event_store_dir_with_migration_locked(repo_path)
    })
}

fn repo_local_work_event_store_dir_with_migration_locked(repo_path: &Path) -> Result<PathBuf> {
    let events_dir = gwt_repo_local_work_events_dir(repo_path);
    validate_workspace_work_event_store_path(&events_dir)?;
    let _ = migrate_repo_local_legacy_work_events(repo_path)?;
    Ok(events_dir)
}

/// SPEC-2359 Phase W-12 Slice 5b (FR-355): ensure the repo's `.gitattributes`
/// carries the union-merge line for the repo-local Work event log. The entry
/// is appended at most once (idempotent): an existing line — regardless of
/// surrounding whitespace — is left untouched. The file is created when
/// absent. Failures to write are swallowed for non-repository / read-only
/// roots so recording a Work event never fails on the gitattributes side.
fn ensure_work_events_gitattributes(repo_path: &Path) -> Result<()> {
    let root = resolve_current_worktree_root(repo_path);
    // Defensive: a bare repository has no checked-out `.gitattributes`, so it
    // cannot drive the merge driver. `resolve_current_worktree_root` returns
    // the working tree, so this guard is normally inert, but stays as a guard.
    if root.join("HEAD").is_file() && root.join("objects").is_dir() && !root.join(".git").exists() {
        return Ok(());
    }
    let attributes_path = root.join(".gitattributes");
    let existing = fs::read_to_string(&attributes_path).unwrap_or_default();
    if existing
        .lines()
        .any(|line| line.trim() == WORK_EVENTS_GITATTRIBUTES_LINE)
    {
        return Ok(());
    }
    let mut next = existing;
    if !next.is_empty() && !next.ends_with('\n') {
        next.push('\n');
    }
    next.push_str(WORK_EVENTS_GITATTRIBUTES_LINE);
    next.push('\n');
    // Best-effort: a read-only or non-repo root must not fail event recording.
    let _ = fs::write(&attributes_path, next);
    Ok(())
}

pub fn load_workspace_projection(repo_path: &Path) -> Result<Option<WorkspaceProjection>> {
    let path = gwt_workspace_projection_path_for_repo_path(repo_path);
    if let Some(projection) = load_workspace_projection_from_path(&path)? {
        return Ok(Some(projection));
    }
    load_workspace_projection_from_path(&path)
}

/// SPEC-2359 FR-094 / FR-097 / FR-098 / FR-099: resolve the currently
/// assigned Workspace id for a given session. Returns `Some(id)` when
/// the agent is assigned to a Workspace and `None` otherwise (Unassigned
/// agent, missing agent, or load failure). Callers use this for Board
/// audience auto-attach, reminder injection scoping, and the
/// duplicate-work coordination gate corpus.
pub fn resolve_workspace_id_for_session(repo_path: &Path, session_id: &str) -> Option<String> {
    try_resolve_workspace_id_for_session(repo_path, session_id)
        .ok()
        .flatten()
}

pub fn try_resolve_workspace_id_for_session(
    repo_path: &Path,
    session_id: &str,
) -> Result<Option<String>> {
    Ok(
        match try_resolve_workspace_assignment_for_session(repo_path, session_id)? {
            WorkspaceSessionAssignment::Assigned(workspace_id) => Some(workspace_id),
            WorkspaceSessionAssignment::Unassigned | WorkspaceSessionAssignment::Missing => None,
        },
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceSessionAssignment {
    Missing,
    Unassigned,
    Assigned(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceTerminalEventOutcome {
    Emitted,
    AlreadyMatching,
    WrongTerminal,
    AmbiguousTerminal,
    AssignedWorkMissing(String),
    NoTarget,
}

pub fn try_resolve_workspace_assignment_for_session(
    repo_path: &Path,
    session_id: &str,
) -> Result<WorkspaceSessionAssignment> {
    let Some(projection) = load_workspace_projection(repo_path)? else {
        return Ok(WorkspaceSessionAssignment::Missing);
    };
    Ok(workspace_assignment_for_session(&projection, session_id))
}

fn workspace_assignment_for_session(
    projection: &WorkspaceProjection,
    session_id: &str,
) -> WorkspaceSessionAssignment {
    let latest = latest_workspace_agent_for_session(projection, session_id);
    let Some(agent) = latest else {
        return WorkspaceSessionAssignment::Missing;
    };
    if agent.is_unassigned() {
        return WorkspaceSessionAssignment::Unassigned;
    }
    agent
        .workspace_id
        .clone()
        .map(WorkspaceSessionAssignment::Assigned)
        .unwrap_or(WorkspaceSessionAssignment::Unassigned)
}

fn latest_workspace_agent_for_session<'a>(
    projection: &'a WorkspaceProjection,
    session_id: &str,
) -> Option<&'a WorkspaceAgentSummary> {
    projection.latest_agent_for_session(session_id)
}

/// SPEC-2359 FR-097: resolve the currently assigned Workspace id for a
/// mention target. `target_kind` is `BoardMentionTargetKind::Agent` or
/// `BoardMentionTargetKind::Session`; the target value is matched
/// against agent display_name / agent_id (agent) or session_id (session).
/// Returns `Some(id)` when the matched agent is assigned, `None`
/// otherwise.
pub fn resolve_workspace_id_for_mention(
    repo_path: &Path,
    target_kind: &str,
    target_value: &str,
) -> Option<String> {
    let projection = load_workspace_projection(repo_path).ok().flatten()?;
    let agent = match target_kind {
        "session" => projection.latest_agent_for_session(target_value),
        "agent" => projection
            .latest_agents()
            .filter(|agent| {
                agent.agent_id == target_value
                    || agent.display_name == target_value
                    || agent.display_name.eq_ignore_ascii_case(target_value)
            })
            .max_by(|left, right| left.updated_at.cmp(&right.updated_at)),
        _ => None,
    };
    agent
        .filter(|agent| !agent.is_unassigned())
        .and_then(|agent| agent.workspace_id.clone())
}

pub fn load_or_default_workspace_projection(repo_path: &Path) -> Result<WorkspaceProjection> {
    Ok(load_workspace_projection(repo_path)?
        .unwrap_or_else(|| WorkspaceProjection::default_for_project(repo_path)))
}

pub fn save_workspace_projection(repo_path: &Path, projection: &WorkspaceProjection) -> Result<()> {
    save_workspace_projection_to_path(
        &gwt_workspace_projection_path_for_repo_path(repo_path),
        projection,
    )
}

/// Mutate the current Workspace projection while holding the project lock from
/// before load through the atomic save. This is the canonical RMW path for
/// writers that do not also emit a Work event.
pub fn mutate_workspace_projection<T>(
    repo_path: &Path,
    update: impl FnOnce(&mut WorkspaceProjection) -> Result<T>,
) -> Result<T> {
    let current_path = gwt_workspace_projection_path_for_repo_path(repo_path);
    mutate_workspace_projection_at(&current_path, repo_path, update)
}

pub fn mutate_existing_workspace_projection<T>(
    repo_path: &Path,
    update: impl FnOnce(&mut WorkspaceProjection) -> Result<T>,
) -> Result<Option<T>> {
    let current_path = gwt_workspace_projection_path_for_repo_path(repo_path);
    mutate_existing_workspace_projection_at(repo_path, &current_path, false, update)
}

pub fn mutate_existing_workspace_projection_for_cleanup<T>(
    repo_path: &Path,
    update: impl FnOnce(&mut WorkspaceProjection) -> Result<T>,
) -> Result<Option<T>> {
    let current_path = gwt_workspace_projection_path_for_repo_path(repo_path);
    mutate_existing_workspace_projection_at(repo_path, &current_path, true, update)
}

fn mutate_existing_workspace_projection_at<T>(
    repo_path: &Path,
    current_path: &Path,
    invalidate_legacy: bool,
    update: impl FnOnce(&mut WorkspaceProjection) -> Result<T>,
) -> Result<Option<T>> {
    let work_items_path = current_path.with_file_name("works.json");
    with_workspace_work_items_lock(&work_items_path, || {
        let Some(mut projection) = load_workspace_projection_from_path(current_path)? else {
            if invalidate_legacy {
                remove_legacy_workspace_projection(repo_path, current_path)?;
            }
            return Ok(None);
        };
        projection.project_root = repo_path.to_path_buf();
        let result = update(&mut projection)?;
        if invalidate_legacy {
            remove_legacy_workspace_projection(repo_path, current_path)?;
        }
        save_workspace_projection_to_path_unlocked(current_path, &projection)?;
        Ok(Some(result))
    })
}

fn remove_legacy_workspace_projection(repo_path: &Path, canonical_path: &Path) -> Result<()> {
    let legacy_path = legacy_workspace_projection_path_for_repo_path(repo_path);
    if legacy_path == canonical_path {
        return Ok(());
    }
    match fs::remove_file(legacy_path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

pub fn mutate_workspace_projection_at<T>(
    current_path: &Path,
    project_root: &Path,
    update: impl FnOnce(&mut WorkspaceProjection) -> Result<T>,
) -> Result<T> {
    let work_items_path = current_path.with_file_name("works.json");
    with_workspace_work_items_lock(&work_items_path, || {
        let mut projection =
            load_or_default_workspace_projection_from_path(current_path, project_root)?;
        projection.project_root = project_root.to_path_buf();
        let result = update(&mut projection)?;
        save_workspace_projection_to_path_unlocked(current_path, &projection)?;
        Ok(result)
    })
}

/// Update assignment/current state and its Work events under one project lock.
/// The closure sees one consistent snapshot of both projections and returns
/// the events that belong to the same state transition.
pub fn transact_workspace_state<T>(
    repo_path: &Path,
    update: impl FnOnce(
        &mut WorkspaceProjection,
        &WorkItemsProjection,
        bool,
    ) -> Result<(T, Vec<WorkEvent>)>,
) -> Result<T> {
    let current_path = gwt_workspace_projection_path_for_repo_path(repo_path);
    let work_items_path = gwt_workspace_work_items_path_for_repo_path(repo_path);
    let events_path = repo_local_work_event_store_dir_with_migration(repo_path)?;
    transact_workspace_state_at(
        &current_path,
        &work_items_path,
        &events_path,
        repo_path,
        update,
    )
}

/// Single-root transaction with a read-only authority check under the state
/// lock and before legacy migration writes. This is reserved for callers whose
/// refusal contract requires byte-for-byte preservation of legacy sources.
pub fn transact_workspace_state_with_preflight<T>(
    repo_path: &Path,
    preflight: impl FnOnce(&WorkspaceProjection, &WorkItemsProjection, bool) -> Result<()>,
    update: impl FnOnce(
        &mut WorkspaceProjection,
        &WorkItemsProjection,
        bool,
    ) -> Result<(T, Vec<WorkEvent>)>,
) -> Result<T> {
    let current_path = gwt_workspace_projection_path_for_repo_path(repo_path);
    let work_items_path = gwt_workspace_work_items_path_for_repo_path(repo_path);
    with_workspace_current_and_work_items_lock(&current_path, &work_items_path, || {
        let (projection, work_items, persisted) =
            load_split_root_workspace_state_for_preflight_locked(
                repo_path,
                repo_path,
                &current_path,
                &work_items_path,
            )?;
        preflight(&projection, &work_items, persisted)?;
        let events_path = materialize_split_root_workspace_state_paths_locked(
            repo_path,
            repo_path,
            &work_items_path,
        )?;
        let (result, transaction) = build_workspace_state_transaction_locked(
            &current_path,
            &work_items_path,
            &events_path,
            repo_path,
            false,
            update,
        )?;
        persist_workspace_state_transaction_locked(&current_path, &transaction)?;
        Ok(result)
    })
}

/// Split-root variant of [`transact_workspace_state`]. The canonical current
/// projection and repo-global WorkItems follow `project_state_root`, while the
/// tracked event alone follows the exact linked worktree. Every legacy
/// migration runs before the path-injected transaction so recovery cannot
/// strand historical state.
pub fn transact_workspace_state_for_work_event_root<T>(
    project_state_root: &Path,
    work_event_root: &Path,
    update: impl FnOnce(
        &mut WorkspaceProjection,
        &WorkItemsProjection,
        bool,
    ) -> Result<(T, Vec<WorkEvent>)>,
) -> Result<T> {
    transact_workspace_state_for_work_event_root_with_preflight(
        project_state_root,
        work_event_root,
        |_, _, _| Ok(()),
        update,
    )
}

/// Split-root transaction with a read-only authority check that runs under
/// the complete old/current/destination lock set before any migration writes.
/// The preflight view follows the same source precedence as materialization,
/// allowing security-sensitive callers to reject stale legacy state without
/// changing either source or destination bytes.
pub fn transact_workspace_state_for_work_event_root_with_preflight<T>(
    project_state_root: &Path,
    work_event_root: &Path,
    preflight: impl FnOnce(&WorkspaceProjection, &WorkItemsProjection, bool) -> Result<()>,
    update: impl FnOnce(
        &mut WorkspaceProjection,
        &WorkItemsProjection,
        bool,
    ) -> Result<(T, Vec<WorkEvent>)>,
) -> Result<T> {
    transact_workspace_state_for_work_event_root_with_event_log(
        project_state_root,
        work_event_root,
        false,
        false,
        preflight,
        update,
    )
}

/// Split-root transaction for machine-local close events (FR-384).
/// Keeps the same migration, locking and pending-transaction recovery as
/// shared Work events, but preserves close state across shared-source rebuilds.
pub fn transact_workspace_close_state_for_work_event_root<T>(
    project_state_root: &Path,
    work_event_root: &Path,
    update: impl FnOnce(
        &mut WorkspaceProjection,
        &WorkItemsProjection,
        bool,
    ) -> Result<(T, Vec<WorkEvent>)>,
) -> Result<T> {
    transact_workspace_state_for_work_event_root_with_event_log(
        project_state_root,
        work_event_root,
        true,
        false,
        |_, _, _| Ok(()),
        update,
    )
}

/// The registered PM may explicitly retire an exact invalid successor after
/// validating owner/container and current member liveness under this lock.
/// Only reserved supersession audits receive cross-Work authority; ordinary
/// event and Session-assignment checks remain unchanged.
pub fn transact_workspace_successor_supersession_for_work_event_root<T>(
    project_state_root: &Path,
    work_event_root: &Path,
    update: impl FnOnce(
        &mut WorkspaceProjection,
        &WorkItemsProjection,
        bool,
    ) -> Result<(T, Vec<WorkEvent>)>,
) -> Result<T> {
    transact_workspace_state_for_work_event_root_with_event_log(
        project_state_root,
        work_event_root,
        false,
        true,
        |_, _, _| Ok(()),
        update,
    )
}

fn transact_workspace_state_for_work_event_root_with_event_log<T>(
    project_state_root: &Path,
    work_event_root: &Path,
    machine_local_close_events: bool,
    allow_successor_supersession: bool,
    preflight: impl FnOnce(&WorkspaceProjection, &WorkItemsProjection, bool) -> Result<()>,
    update: impl FnOnce(
        &mut WorkspaceProjection,
        &WorkItemsProjection,
        bool,
    ) -> Result<(T, Vec<WorkEvent>)>,
) -> Result<T> {
    let (current_path, work_items_path) =
        split_root_workspace_state_paths(project_state_root, work_event_root);
    with_split_root_workspace_state_lock(
        project_state_root,
        work_event_root,
        &current_path,
        &work_items_path,
        |_| {
            let (projection, work_items, persisted) =
                load_split_root_workspace_state_for_preflight_locked(
                    project_state_root,
                    work_event_root,
                    &current_path,
                    &work_items_path,
                )?;
            preflight(&projection, &work_items, persisted)?;
            let events_path = materialize_split_root_workspace_state_paths_locked(
                project_state_root,
                work_event_root,
                &work_items_path,
            )?;
            let events_path = if machine_local_close_events {
                work_items_path.with_file_name("work-events-closed.jsonl")
            } else {
                events_path
            };
            let (result, transaction) = build_workspace_state_transaction_locked(
                &current_path,
                &work_items_path,
                &events_path,
                project_state_root,
                allow_successor_supersession,
                update,
            )?;
            persist_workspace_state_transaction_locked(&current_path, &transaction)?;
            Ok(result)
        },
    )
}

/// Issue #3684 AC-2: physically detach this session's claim-provenance refs
/// from same-container duplicates of its canonical Work, under the split-root
/// state lock. Pure projection repair — no events are appended. A later full
/// rebuild folds the same healed shape because the duplicate claim is now
/// rejected at fold time (`would_reject_session_attach`). Returns the healed
/// Work ids.
pub fn heal_same_container_duplicate_claim_attachments_for_work_event_root(
    project_state_root: &Path,
    work_event_root: &Path,
    session_id: &str,
    canonical_id: &str,
) -> Result<Vec<String>> {
    let (current_path, work_items_path) =
        split_root_workspace_state_paths(project_state_root, work_event_root);
    with_split_root_workspace_state_lock(
        project_state_root,
        work_event_root,
        &current_path,
        &work_items_path,
        |_| {
            let Some(mut work_items) = load_workspace_work_items_from_path(&work_items_path)?
            else {
                return Ok(Vec::new());
            };
            let healed =
                work_items.detach_same_container_duplicate_claims(session_id, canonical_id);
            if !healed.is_empty() {
                save_workspace_work_items_projection_to_path(&work_items_path, &work_items)?;
            }
            Ok(healed)
        },
    )
}

/// Issue #4465: physically detach refs to `container` from every Work other
/// than `canonical_id`, under the split-root state lock. Pure projection
/// repair — no events are appended, and no Work is terminalized. A local
/// detachment receipt keeps replay from restoring the removed refs. Idempotent,
/// so `workspace.ensure` can run it before every transaction. Returns the
/// healed Work ids.
pub fn detach_foreign_container_refs_for_work_event_root<F>(
    project_state_root: &Path,
    work_event_root: &Path,
    canonical_id: &str,
    restrict_to: &[String],
    matches_container: F,
) -> Result<Vec<String>>
where
    F: Fn(&WorkspaceExecutionContainerRef) -> bool,
{
    let (current_path, work_items_path) =
        split_root_workspace_state_paths(project_state_root, work_event_root);
    with_split_root_workspace_state_lock(
        project_state_root,
        work_event_root,
        &current_path,
        &work_items_path,
        |_| {
            persist_container_detachments_locked(
                &work_items_path,
                canonical_id,
                restrict_to,
                &matches_container,
            )
        },
    )
}

/// Repo-path variant of
/// [`detach_foreign_container_refs_for_work_event_root`] for callers that
/// operate on the project-global WorkItems projection (Issue #4465).
pub fn detach_foreign_container_refs<F>(
    repo_path: &Path,
    canonical_id: &str,
    restrict_to: &[String],
    matches_container: F,
) -> Result<Vec<String>>
where
    F: Fn(&WorkspaceExecutionContainerRef) -> bool,
{
    let current_path = gwt_workspace_projection_path_for_repo_path(repo_path);
    let work_items_path = gwt_workspace_work_items_path_for_repo_path(repo_path);
    with_workspace_current_and_work_items_lock(&current_path, &work_items_path, || {
        persist_container_detachments_locked(
            &work_items_path,
            canonical_id,
            restrict_to,
            &matches_container,
        )
    })
}

// Issue #4703: repair decisions are machine-local durable state, not inferred
// from the event-derived projection. Keep them outside WorkEvent/WorkItem:
// older Hosts strictly decode those schemas and must still read works.json.
type ContainerDetachments = BTreeMap<String, Vec<WorkspaceExecutionContainerRef>>;

pub(super) fn container_detachments_path(works_path: &Path) -> PathBuf {
    works_path.with_extension("detachments.json")
}

pub(super) fn load_container_detachments(works_path: &Path) -> Result<ContainerDetachments> {
    let path = container_detachments_path(works_path);
    match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| {
            // This is authoritative repair state. Never let rebuild treat its
            // corruption as a disposable malformed projection.
            GwtError::Other(format!("container detachments {}: {error}", path.display()))
        }),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(error) => Err(error.into()),
    }
}

/// Called under the existing source/destination store locks during migration.
pub(super) fn merge_container_detachments(destination: &Path, source: &Path) -> Result<()> {
    let incoming = load_container_detachments(source)?;
    if incoming.is_empty() {
        return Ok(());
    }
    let mut detachments = load_container_detachments(destination)?;
    for (id, containers) in incoming {
        let removed = detachments.entry(id).or_default();
        for container in containers {
            if !removed.contains(&container) {
                removed.push(container);
            }
        }
    }
    write_atomic(
        &container_detachments_path(destination),
        &serde_json::to_vec_pretty(&detachments)
            .map_err(|error| GwtError::Other(format!("container detachments json: {error}")))?,
    )
}

fn remove_detached_containers(
    projection: &mut WorkItemsProjection,
    detachments: &ContainerDetachments,
) {
    for item in &mut projection.work_items {
        if let Some(removed) = detachments.get(&item.id) {
            item.execution_containers.retain(|container| {
                !removed
                    .iter()
                    .any(|old| workspace_execution_container_same(old, container))
            });
        }
    }
}

pub(crate) fn apply_workspace_container_detachments(
    works_path: &Path,
    projection: &mut WorkItemsProjection,
) -> Result<()> {
    remove_detached_containers(projection, &load_container_detachments(works_path)?);
    Ok(())
}

fn persist_container_detachments_locked(
    works_path: &Path,
    canonical_id: &str,
    restrict_to: &[String],
    matches_container: &impl Fn(&WorkspaceExecutionContainerRef) -> bool,
) -> Result<Vec<String>> {
    let Some(mut projection) = load_workspace_work_items_from_path(works_path)? else {
        return Ok(Vec::new());
    };
    let candidates: ContainerDetachments = projection
        .work_items
        .iter()
        .map(|item| {
            (
                item.id.clone(),
                item.execution_containers
                    .iter()
                    .filter(|container| matches_container(container))
                    .cloned()
                    .collect(),
            )
        })
        .collect();
    let healed =
        projection.detach_foreign_container_refs(canonical_id, restrict_to, matches_container);
    if healed.is_empty() {
        return Ok(healed);
    }
    let removed = candidates
        .into_iter()
        .filter(|(id, _)| healed.contains(id))
        .collect();
    record_container_detachments_locked(works_path, &removed)?;
    save_workspace_work_items_projection_to_path(works_path, &projection)?;
    Ok(healed)
}

fn record_container_detachments_locked(
    works_path: &Path,
    removed: &ContainerDetachments,
) -> Result<()> {
    if removed.is_empty() {
        return Ok(());
    }
    let mut detachments = load_container_detachments(works_path)?;
    for (id, containers) in removed {
        let recorded = detachments.entry(id.clone()).or_default();
        for container in containers {
            if !recorded.contains(container) {
                recorded.push(container.clone());
            }
        }
    }
    // Write ahead: even if the projection save fails, subsequent reads and
    // rebuilds enforce this decision. Both writes hold the WorkItems lock.
    save_container_detachments(works_path, &detachments)
}

fn save_container_detachments(works_path: &Path, detachments: &ContainerDetachments) -> Result<()> {
    write_atomic(
        &container_detachments_path(works_path),
        &serde_json::to_vec_pretty(detachments)
            .map_err(|error| GwtError::Other(format!("container detachments json: {error}")))?,
    )
}

/// An explicit launch establishes ownership; the location of a shared event
/// never does. Record the repair before saving Works, under the same lock and
/// pending transaction as launch publication, so interrupted publication and
/// later intake both keep inactive foreign references detached (Issue #4739).
fn record_launch_container_detachments_locked(
    transaction: &PendingWorkspaceStateTransaction,
    work_items: &WorkItemsProjection,
) -> Result<()> {
    let projection = &transaction.projection;
    let mut removed = ContainerDetachments::new();
    for event in &transaction.events {
        let correction = matches!(event.kind, WorkEventKind::Claim | WorkEventKind::Update)
            && event.work_item_id.starts_with("work-successor-")
            && event.owner.is_some()
            && event.agent_id.is_some();
        if !correction && !matches!(event.kind, WorkEventKind::Start | WorkEventKind::Resume) {
            continue;
        }
        let (Some(container), Some(session_id)) = (
            event.execution_container.as_ref(),
            event.agent_session_id.as_deref(),
        ) else {
            continue;
        };
        let (Some(branch), Some(path)) = (
            container.branch.as_deref(),
            container.worktree_path.as_deref(),
        ) else {
            continue;
        };
        if current_work_id(
            work_items,
            &projection.project_root,
            Some(branch),
            Some(path),
        )
        .as_deref()
            != Some(event.work_item_id.as_str())
            || !work_items
                .work_items
                .iter()
                .any(|item| item.id == event.work_item_id && item.is_incomplete())
        {
            continue;
        }
        let Some(agent) = projection
            .latest_agent_for_session(session_id)
            .filter(|agent| {
                agent.affiliation_status == WorkspaceAgentAffiliationStatus::Assigned
                    && agent.workspace_id.as_deref() == Some(event.work_item_id.as_str())
                    && canonical_session_bound_branch(agent.branch.as_deref().unwrap_or_default())
                        == canonical_session_bound_branch(branch)
            })
        else {
            continue;
        };
        let Some(authority_path) = resolved_session_bound_path(path)? else {
            continue;
        };
        if !session_bound_candidate_path_matches(agent.worktree_path.as_deref(), &authority_path)? {
            continue;
        }
        if correction {
            // A Host ensure may reassign the very same local checkout after
            // its Work became the canonical successor. Only a fresh, bound
            // assignment at that checkout supersedes this exact receipt.
            // Shared intake and ordinary event replay never enter this path.
            if event.agent_id.as_deref() == Some(agent.agent_id.as_str())
                && transaction.events_path.as_ref() == Some(&gwt_repo_local_work_events_dir(path))
                && work_items.work_items.iter().any(|item| {
                    item.id == event.work_item_id
                        && item.owner == event.owner
                        && item
                            .events
                            .iter()
                            .any(WorkEvent::is_successor_lineage_anchor)
                        && item
                            .agents
                            .iter()
                            .any(|a| a.session_id == session_id && a.agent_id == event.agent_id)
                        && item.execution_containers.iter().any(|c| {
                            c.branch == container.branch
                                && c.worktree_path == container.worktree_path
                        })
                })
            {
                let mut records = load_container_detachments(&transaction.work_items_path)?;
                if let Some(entries) = records.get_mut(&event.work_item_id) {
                    let before = entries.len();
                    entries.retain(|entry| {
                        entry.branch != container.branch
                            || entry.worktree_path != container.worktree_path
                    });
                    if entries.len() != before {
                        if entries.is_empty() {
                            records.remove(&event.work_item_id);
                        }
                        save_container_detachments(&transaction.work_items_path, &records)?;
                    }
                }
            }
            continue;
        }
        for item in &work_items.work_items {
            if item.id == event.work_item_id
                || item.is_terminal()
                || projection.agents.iter().any(|agent| {
                    agent.workspace_id.as_deref() == Some(item.id.as_str())
                        || item
                            .agents
                            .iter()
                            .any(|old| old.session_id == agent.session_id)
                })
            {
                continue;
            }
            for candidate in &item.execution_containers {
                if canonical_session_bound_branch(candidate.branch.as_deref().unwrap_or_default())
                    == canonical_session_bound_branch(branch)
                    && session_bound_candidate_path_matches(
                        candidate.worktree_path.as_deref(),
                        &authority_path,
                    )?
                {
                    removed
                        .entry(item.id.clone())
                        .or_default()
                        .push(candidate.clone());
                }
            }
        }
    }
    record_container_detachments_locked(&transaction.work_items_path, &removed)
}

/// Recover an interrupted Workspace state transaction without synthesizing or
/// mutating Workspace state when no transaction is pending.
pub fn recover_pending_workspace_state_transaction(repo_path: &Path) -> Result<()> {
    let current_path = gwt_workspace_projection_path_for_repo_path(repo_path);
    let work_items_path = gwt_workspace_work_items_path_for_repo_path(repo_path);
    with_workspace_current_and_work_items_lock(&current_path, &work_items_path, || Ok(()))
}

/// Split-root variant of [`recover_pending_workspace_state_transaction`].
pub fn recover_pending_workspace_state_transaction_for_work_event_root(
    project_state_root: &Path,
    work_event_root: &Path,
) -> Result<()> {
    let (current_path, work_items_path) =
        split_root_workspace_state_paths(project_state_root, work_event_root);
    with_split_root_workspace_state_lock(
        project_state_root,
        work_event_root,
        &current_path,
        &work_items_path,
        |recovered| {
            if recovered {
                materialize_split_root_workspace_state_paths_locked(
                    project_state_root,
                    work_event_root,
                    &work_items_path,
                )?;
            }
            Ok(())
        },
    )
}

/// Resolve and fold a pre-split external Workspace transaction while holding
/// the current, repo-global WorkItems, and exact-worktree WorkItems locks as
/// one atomic authority boundary.
///
/// The committed receipt is durable before the fold. A retry therefore runs
/// the idempotent fold again even when the legacy pending marker was already
/// published and removed by an interrupted prior attempt.
pub fn resolve_legacy_workspace_state_external_commit_for_work_event_root(
    project_state_root: &Path,
    work_event_root: &Path,
    operation_id: &str,
    decision: ExternalWorkspaceCommitDecision,
) -> Result<ExternalWorkspaceCommitResolution> {
    resolve_legacy_external_workspace_commit(
        project_state_root,
        work_event_root,
        operation_id,
        decision,
        None,
    )
}

fn resolve_legacy_external_workspace_commit(
    project_state_root: &Path,
    work_event_root: &Path,
    operation_id: &str,
    decision: ExternalWorkspaceCommitDecision,
    expected_recovery: Option<&ExternalWorkspaceCommitRecovery>,
) -> Result<ExternalWorkspaceCommitResolution> {
    validate_external_workspace_operation_id(operation_id)?;
    let (current_path, work_items_path) =
        split_root_workspace_state_paths(project_state_root, work_event_root);
    let legacy_work_items_path = gwt_workspace_work_items_path_for_repo_path(work_event_root);
    if let Some(expected) = expected_recovery {
        if expected.current_path != current_path
            || expected.work_items_path != legacy_work_items_path
            || expected.project_state_root.as_deref() != Some(project_state_root)
            || legacy_work_items_path == work_items_path
            || !session_bound_paths_match(Some(&expected.worktree_path), Some(work_event_root))?
        {
            return Err(GwtError::Other(
                "external workspace recovery legacy path pair changed".into(),
            ));
        }
    }
    if legacy_work_items_path == work_items_path {
        return resolve_workspace_state_external_commit_at(
            &current_path,
            &work_items_path,
            operation_id,
            decision,
        );
    }
    let Some(_operation_lock) = try_acquire_external_workspace_operation_lock(
        &current_path,
        &legacy_work_items_path,
        operation_id,
    )?
    else {
        return Ok(ExternalWorkspaceCommitResolution::Busy);
    };
    resolve_workspace_state_external_commit_at_locked_with_commit_hook_and_authority(
        &current_path,
        &legacy_work_items_path,
        operation_id,
        decision,
        std::slice::from_ref(&work_items_path),
        Some(&work_items_path),
        None,
        expected_recovery,
        |transaction| {
            merge_committed_legacy_worktree_events_locked(
                &current_path,
                &work_items_path,
                &legacy_work_items_path,
                work_event_root,
                transaction,
            )
        },
    )
}

fn merge_committed_legacy_worktree_events_locked(
    current_path: &Path,
    work_items_path: &Path,
    legacy_work_items_path: &Path,
    work_event_root: &Path,
    transaction: Option<&PendingWorkspaceStateTransaction>,
) -> Result<()> {
    let legacy = load_workspace_work_items_from_path(legacy_work_items_path)?;
    let legacy_is_precommit = match transaction {
        Some(pending)
            if workspace_state_snapshot_matches_precondition(
                legacy_work_items_path,
                pending.work_items_precondition.as_deref(),
            )? =>
        {
            true
        }
        Some(pending) if legacy.as_ref() == pending.work_items.as_ref() => false,
        Some(_) => {
            return Err(GwtError::Other(
                "legacy external Workspace migration source is neither the committed pre-state nor the exact post-state"
                    .to_string(),
            ));
        }
        None => false,
    };
    let canonical_was_missing = !work_items_path.exists();
    let mut canonical = match load_workspace_work_items_from_path(work_items_path)? {
        Some(canonical) => canonical,
        None => legacy
            .clone()
            .or_else(|| transaction.and_then(|pending| pending.work_items.clone()))
            .unwrap_or_else(|| WorkItemsProjection::empty(UtcTimestamp::now())),
    };
    let projection = match transaction {
        Some(pending) => pending.projection.clone(),
        None => load_workspace_projection_from_path(current_path)?.ok_or_else(|| {
            GwtError::Other(
                "legacy external Workspace migration is missing canonical Session authority"
                    .to_string(),
            )
        })?,
    };
    let strict_exact_transaction = transaction.is_some();
    let mut candidates = match transaction {
        Some(pending) => pending.events.clone(),
        None => legacy
            .as_ref()
            .into_iter()
            .flat_map(|projection| projection.work_items.iter())
            .flat_map(|item| item.events.iter().cloned())
            .collect(),
    };
    candidates.sort_by(|left, right| {
        left.updated_at
            .cmp(&right.updated_at)
            .then_with(|| left.id.cmp(&right.id))
    });
    if candidates.iter().any(WorkEvent::is_successor_supersession) {
        let source = transaction
            .and_then(|pending| pending.work_items.as_ref())
            .or(legacy.as_ref())
            .ok_or_else(|| GwtError::Other("legacy supersession source is missing".into()))?;
        order_legacy_supersession_candidates(&mut candidates, source, work_event_root)?;
    }

    let mut candidate_ids = HashMap::<String, WorkEvent>::new();
    let mut changed = canonical_was_missing;
    for event in candidates {
        if let Some(previous) = candidate_ids.get(&event.id) {
            if previous != &event {
                return Err(GwtError::Other(format!(
                    "legacy external Workspace migration found conflicting payloads for event {}",
                    event.id
                )));
            }
            continue;
        }
        candidate_ids.insert(event.id.clone(), event.clone());
        let canonical_target = unique_legacy_reconciliation_target(
            &canonical,
            &event.work_item_id,
            "canonical WorkItems",
        )?
        .cloned();
        let mut event_already_applied =
            unique_legacy_reconciliation_event(&canonical, &event, "canonical WorkItems")?;
        let mut target = canonical_target.clone();
        let mut seed_snapshot = None;

        if target.is_none() && transaction.is_some() && legacy_is_precommit {
            if let Some(precommit_target) = legacy
                .as_ref()
                .map(|projection| {
                    unique_legacy_reconciliation_target(
                        projection,
                        &event.work_item_id,
                        "legacy pre-state",
                    )
                })
                .transpose()?
                .flatten()
            {
                validate_legacy_reconciliation_snapshot_target(
                    legacy
                        .as_ref()
                        .expect("pre-state target requires legacy WorkItems"),
                    precommit_target,
                    "legacy pre-state",
                )?;
                if unique_legacy_reconciliation_event(
                    legacy
                        .as_ref()
                        .expect("pre-state target requires legacy WorkItems"),
                    &event,
                    "legacy pre-state",
                )? {
                    return Err(GwtError::Other(format!(
                        "legacy external Workspace migration pre-state already contains pending event {}",
                        event.id
                    )));
                }
                target = Some(precommit_target.clone());
                seed_snapshot = Some(precommit_target.clone());
            }
        }

        if target.is_none() {
            let creation_projection = match transaction {
                Some(pending) => pending.work_items.as_ref(),
                None => legacy.as_ref(),
            };
            let creation_snapshot = creation_projection
                .map(|projection| {
                    unique_legacy_reconciliation_target(
                        projection,
                        &event.work_item_id,
                        "legacy post-state",
                    )
                })
                .transpose()?
                .flatten();
            if let (Some(projection), Some(snapshot)) = (creation_projection, creation_snapshot) {
                validate_legacy_reconciliation_snapshot_target(
                    projection,
                    snapshot,
                    "legacy post-state",
                )?;
                let independently_materialized = legacy_event_materializes_work(event.kind)
                    || legacy_snapshot_proves_prior_materialization(snapshot, &event);
                if independently_materialized
                    && !unique_legacy_reconciliation_event(projection, &event, "legacy post-state")?
                {
                    return Err(GwtError::Other(format!(
                        "legacy external Workspace migration target Work {} does not prove event {}",
                        event.work_item_id, event.id
                    )));
                }
                if independently_materialized {
                    target = Some(snapshot.clone());
                }
                if independently_materialized
                    && ((transaction.is_some() && !legacy_is_precommit)
                        || (transaction.is_none() && !legacy_event_materializes_work(event.kind)))
                {
                    seed_snapshot = Some(snapshot.clone());
                    event_already_applied = true;
                }
            }
        }

        let Some(target) = target.as_ref() else {
            if strict_exact_transaction {
                return Err(GwtError::Other(format!(
                    "legacy external Workspace migration target Work {} is missing",
                    event.work_item_id
                )));
            }
            continue;
        };
        if canonical_target.is_some()
            && !event_already_applied
            && event.updated_at < target.updated_at
        {
            if strict_exact_transaction {
                return Err(GwtError::Other(format!(
                    "legacy external Workspace migration event {} is older than canonical Work {}",
                    event.id, event.work_item_id
                )));
            }
            continue;
        }
        if let Some(owner) = event.owner.as_deref() {
            if target.owner.as_deref() != Some(owner) {
                return Err(GwtError::Other(format!(
                    "legacy external Workspace migration owner conflicts with Work {}",
                    event.work_item_id
                )));
            }
        }
        if event.is_successor_supersession() {
            let source = transaction
                .and_then(|pending| pending.work_items.as_ref())
                .or(legacy.as_ref())
                .ok_or_else(|| GwtError::Other("legacy supersession source is missing".into()))?;
            validate_legacy_supersession_authority(
                &canonical,
                source,
                target,
                &event,
                work_event_root,
            )?;
            changed |= materialize_legacy_supersession_ancestors(
                &mut canonical,
                source,
                &event,
                work_event_root,
            )?;
            if let Some(snapshot) = seed_snapshot {
                validate_legacy_reconciliation_snapshot_insert(
                    &canonical,
                    &snapshot,
                    "legacy supersession target recovery",
                )?;
                canonical.work_items.push(snapshot);
                changed = true;
            }
            if !event_already_applied {
                if canonical.apply_event(event.clone())
                    == WorkEventApplyOutcome::RejectedSessionConflict
                {
                    return Err(GwtError::Other(
                        "legacy supersession could not be reconciled".into(),
                    ));
                }
                changed = true;
            }
            continue;
        }
        let Some(session_id) = event.agent_session_id.as_deref() else {
            if strict_exact_transaction {
                return Err(GwtError::Other(format!(
                    "legacy external Workspace migration event {} has no Session authority",
                    event.id
                )));
            }
            continue;
        };
        let Some(agent) = resolve_latest_session_bound_agent_authority(
            &projection,
            session_id,
            "legacy external Workspace migration",
        )?
        else {
            if strict_exact_transaction {
                return Err(GwtError::Other(format!(
                    "legacy external Workspace migration event {} has no canonical Agent authority",
                    event.id
                )));
            }
            continue;
        };
        if agent.affiliation_status != WorkspaceAgentAffiliationStatus::Assigned
            || agent.workspace_id.as_deref() != Some(event.work_item_id.as_str())
            || event.agent_id.as_deref() != Some(agent.agent_id.as_str())
        {
            if strict_exact_transaction {
                return Err(GwtError::Other(format!(
                    "legacy external Workspace migration event {} conflicts with canonical Agent authority",
                    event.id
                )));
            }
            continue;
        }
        let Some(container) = event.execution_container.as_ref() else {
            if strict_exact_transaction {
                return Err(GwtError::Other(format!(
                    "legacy external Workspace migration event {} has no execution container",
                    event.id
                )));
            }
            continue;
        };
        let Some(container_worktree) = container.worktree_path.as_deref() else {
            if strict_exact_transaction {
                return Err(GwtError::Other(format!(
                    "legacy external Workspace migration event {} has no worktree identity",
                    event.id
                )));
            }
            continue;
        };
        if canonical_session_bound_branch(container.branch.as_deref().unwrap_or_default())
            != canonical_session_bound_branch(agent.branch.as_deref().unwrap_or_default())
            || !session_bound_paths_match(Some(container_worktree), agent.worktree_path.as_deref())?
        {
            if strict_exact_transaction {
                return Err(GwtError::Other(format!(
                    "legacy external Workspace migration event {} conflicts with canonical container authority",
                    event.id
                )));
            }
            continue;
        }
        validate_legacy_reconciliation_target_local_authority(
            target,
            session_id,
            event.agent_id.as_deref().unwrap_or_default(),
            container.branch.as_deref().unwrap_or_default(),
            container_worktree,
            "legacy external Workspace migration",
            false,
        )?;
        if let Some(snapshot) = seed_snapshot {
            validate_legacy_reconciliation_snapshot_insert(
                &canonical,
                &snapshot,
                "legacy external Workspace target recovery",
            )?;
            canonical.work_items.push(snapshot);
            changed = true;
        }
        if !event_already_applied
            && canonical.apply_event(event.clone())
                == WorkEventApplyOutcome::RejectedSessionConflict
        {
            return Err(GwtError::Other(format!(
                "legacy external Workspace migration rejected Session conflict for event {}",
                event.id
            )));
        }
        if !event_already_applied {
            changed = true;
        }
        let applied_target = unique_legacy_reconciliation_target(
            &canonical,
            &event.work_item_id,
            "canonical WorkItems after reconciliation",
        )?
        .ok_or_else(|| {
            GwtError::Other(format!(
                "legacy external Workspace migration target Work {} disappeared",
                event.work_item_id
            ))
        })?;
        validate_legacy_reconciliation_target_local_authority(
            applied_target,
            session_id,
            event.agent_id.as_deref().unwrap_or_default(),
            container.branch.as_deref().unwrap_or_default(),
            container_worktree,
            "legacy external Workspace migration",
            true,
        )?;
        validate_legacy_reconciliation_authority_uniqueness(
            &canonical,
            &event.work_item_id,
            session_id,
            container.branch.as_deref().unwrap_or_default(),
            container_worktree,
            "legacy external Workspace migration",
        )?;
    }
    if transaction.is_none() {
        validate_legacy_reconciliation_assigned_targets(
            &projection,
            &canonical,
            work_event_root,
            "legacy external Workspace receipt reconciliation",
        )?;
    }
    if changed {
        save_workspace_work_items_projection_to_path(work_items_path, &canonical)?;
    }
    Ok(())
}

fn unique_legacy_reconciliation_target<'a>(
    work_items: &'a WorkItemsProjection,
    work_item_id: &str,
    source: &str,
) -> Result<Option<&'a WorkItem>> {
    let mut matches = work_items
        .work_items
        .iter()
        .filter(|item| item.id == work_item_id);
    let target = matches.next();
    if matches.next().is_some() {
        return Err(GwtError::Other(format!(
            "legacy external Workspace migration target Work {work_item_id} is ambiguous in {source}"
        )));
    }
    Ok(target)
}

fn unique_legacy_reconciliation_event(
    work_items: &WorkItemsProjection,
    expected: &WorkEvent,
    source: &str,
) -> Result<bool> {
    let mut matches = work_items.work_items.iter().flat_map(|item| {
        item.events
            .iter()
            .filter(|event| event.id == expected.id)
            .map(move |event| (item, event))
    });
    let Some((parent, existing)) = matches.next() else {
        return Ok(false);
    };
    if matches.next().is_some() {
        return Err(GwtError::Other(format!(
            "legacy external Workspace migration event {} is ambiguous in {source}",
            expected.id
        )));
    }
    if parent.id != expected.work_item_id || existing != expected {
        return Err(GwtError::Other(format!(
            "legacy external Workspace migration event {} conflicts with {source}",
            expected.id
        )));
    }
    Ok(true)
}

fn legacy_event_materializes_work(kind: WorkEventKind) -> bool {
    matches!(kind, WorkEventKind::Start | WorkEventKind::Backfill)
}

fn legacy_snapshot_proves_prior_materialization(target: &WorkItem, event: &WorkEvent) -> bool {
    target.events.iter().any(|candidate| {
        candidate.id != event.id
            && candidate.updated_at <= event.updated_at
            && legacy_event_materializes_work(candidate.kind)
    })
}

fn validate_legacy_reconciliation_snapshot_target(
    work_items: &WorkItemsProjection,
    target: &WorkItem,
    source: &str,
) -> Result<()> {
    for event in &target.events {
        if event.work_item_id != target.id
            || !unique_legacy_reconciliation_event(work_items, event, source)?
        {
            return Err(GwtError::Other(format!(
                "legacy external Workspace migration event {} conflicts with target Work {} in {source}",
                event.id, target.id
            )));
        }
    }
    Ok(())
}

/// Importing a whole snapshot also imports its historical event identities and
/// authoritative Session refs, beyond the one event being reconciled.
fn validate_legacy_reconciliation_snapshot_insert(
    canonical: &WorkItemsProjection,
    snapshot: &WorkItem,
    context: &str,
) -> Result<()> {
    for event in &snapshot.events {
        unique_legacy_reconciliation_event(canonical, event, context)?;
    }
    if snapshot.agents.iter().any(|agent| {
        canonical.work_items.iter().any(|other| {
            other.id != snapshot.id
                && other
                    .agents
                    .iter()
                    .any(|existing| existing.session_id == agent.session_id)
        })
    }) {
        return Err(GwtError::Other(format!(
            "{context} Session is attached to multiple Works"
        )));
    }
    Ok(())
}

/// Fresh activation emits parent-to-child structural audits and Start at the
/// same instant. Receipts retain no event order, so recover that order from the
/// existing canonical lineage selector rather than UUIDs or source row order.
fn order_legacy_supersession_candidates(
    candidates: &mut [WorkEvent],
    source: &WorkItemsProjection,
    work_event_root: &Path,
) -> Result<()> {
    let mut ordered_scopes = HashSet::new();
    for audit in candidates
        .iter()
        .filter(|event| event.is_successor_supersession())
        .cloned()
        .collect::<Vec<_>>()
    {
        let Some(container) = audit.execution_container.as_ref() else {
            continue;
        };
        let Some(scope) = canonical_work_id(
            work_event_root,
            container.branch.as_deref(),
            container.worktree_path.as_deref(),
        ) else {
            continue;
        };
        if !ordered_scopes.insert((audit.updated_at, scope.clone())) {
            continue;
        }
        let mut ancestry = Vec::new();
        current_canonical_work_item(source, work_event_root, &scope, None, Some(&mut ancestry))?;
        validate_legacy_successor_edges(source, &ancestry, "legacy supersession event order")?;
        let mut ordered = candidates
            .iter()
            .enumerate()
            .filter(|(_, event)| {
                event.updated_at == audit.updated_at
                    && (event.is_successor_supersession() || event.kind == WorkEventKind::Start)
                    && event.execution_container.as_ref().is_some_and(|container| {
                        canonical_work_id(
                            work_event_root,
                            container.branch.as_deref(),
                            container.worktree_path.as_deref(),
                        )
                        .as_deref()
                            == Some(scope.as_str())
                    })
            })
            .filter_map(|(index, event)| {
                ancestry
                    .iter()
                    .position(|(child, parent)| {
                        child == &event.work_item_id
                            && event.related_work_item_id.as_deref() == Some(parent.as_str())
                    })
                    .map(|rank| (index, rank, event.clone()))
            })
            .collect::<Vec<_>>();
        let indices = ordered
            .iter()
            .map(|(index, _, _)| *index)
            .collect::<Vec<_>>();
        ordered.sort_by_key(|(_, rank, _)| *rank);
        for (index, (_, _, event)) in indices.into_iter().zip(ordered) {
            candidates[index] = event;
        }
    }
    Ok(())
}

/// A committed structural audit retires historical occupancy without assigning
/// its launch Session to that history. The resolver has already validated the
/// exact operation/receipt and holds the canonical and legacy state locks.
fn validate_legacy_supersession_authority(
    canonical: &WorkItemsProjection,
    source: &WorkItemsProjection,
    target: &WorkItem,
    event: &WorkEvent,
    work_event_root: &Path,
) -> Result<()> {
    let invalid = || {
        GwtError::Other(format!(
            "legacy supersession {} has conflicting structural lineage authority",
            event.id,
        ))
    };
    if !event.is_successor_supersession() {
        return Err(invalid());
    }
    let parent_id = event.related_work_item_id.as_deref().ok_or_else(invalid)?;
    let source_target =
        unique_legacy_reconciliation_target(source, &event.work_item_id, "supersession source")?
            .ok_or_else(invalid)?;
    let source_parent =
        unique_legacy_reconciliation_target(source, parent_id, "supersession source")?
            .ok_or_else(invalid)?;
    let canonical_parent =
        unique_legacy_reconciliation_target(canonical, parent_id, "canonical WorkItems")?;
    validate_legacy_reconciliation_snapshot_target(source, source_target, "supersession source")?;
    validate_legacy_reconciliation_snapshot_target(source, source_parent, "supersession source")?;
    let owners_match = |left: &WorkItem, right: &WorkItem| {
        left.owner == right.owner
            || can_upgrade_work_owner(left.owner.as_deref(), right.owner.as_deref())
            || can_upgrade_work_owner(right.owner.as_deref(), left.owner.as_deref())
    };
    if !source_parent.is_terminal()
        || !source_target.is_terminal()
        || !unique_legacy_reconciliation_event(source, event, "supersession source")?
        || !owners_match(target, source_target)
        || canonical_parent
            .is_some_and(|parent| !parent.is_terminal() || !owners_match(parent, source_parent))
    {
        return Err(invalid());
    }
    let container = event.execution_container.as_ref().ok_or_else(invalid)?;
    if !session_bound_paths_match(container.worktree_path.as_deref(), Some(work_event_root))? {
        return Err(invalid());
    }
    let scope = canonical_work_id(
        work_event_root,
        container.branch.as_deref(),
        Some(work_event_root),
    )
    .ok_or_else(invalid)?;
    let container_matches = |container: &WorkspaceExecutionContainerRef| {
        canonical_work_id(
            work_event_root,
            container.branch.as_deref(),
            container.worktree_path.as_deref(),
        )
        .as_deref()
            == Some(scope.as_str())
    };
    if workspace_group_key_for_item(work_event_root, source_parent) != scope
        && !source_parent
            .events
            .iter()
            .filter_map(|event| event.execution_container.as_ref())
            .any(container_matches)
    {
        return Err(invalid());
    }
    for item in [
        Some(target),
        Some(source_target),
        Some(source_parent),
        canonical_parent,
    ]
    .into_iter()
    .flatten()
    {
        if item
            .execution_containers
            .iter()
            .chain(
                item.events
                    .iter()
                    .filter_map(|event| event.execution_container.as_ref()),
            )
            .chain(
                item.duplicate_event_containers
                    .values()
                    .flatten()
                    .filter_map(|provenance| provenance.container()),
            )
            .any(|container| !container_matches(container))
        {
            return Err(invalid());
        }
    }
    for item in [target, source_target] {
        if item
            .related_work_item_ids
            .iter()
            .map(String::as_str)
            .chain(
                item.events
                    .iter()
                    .filter_map(|event| event.related_work_item_id.as_deref()),
            )
            .chain(
                item.duplicate_event_containers
                    .values()
                    .flatten()
                    .filter_map(|provenance| provenance.event())
                    .filter_map(|event| event.related_work_item_id.as_deref()),
            )
            .any(|parent| parent != parent_id)
        {
            return Err(invalid());
        }
    }
    Ok(())
}

/// Recover only the independently stored terminal prefix needed by this
/// audit. Existing canonical history remains authoritative and is not replaced.
fn materialize_legacy_supersession_ancestors(
    canonical: &mut WorkItemsProjection,
    source: &WorkItemsProjection,
    event: &WorkEvent,
    work_event_root: &Path,
) -> Result<bool> {
    let context = "legacy supersession predecessor recovery";
    let invalid = || {
        GwtError::Other(format!(
            "{context} has conflicting source/canonical lineage"
        ))
    };
    let parent = event.related_work_item_id.as_deref().ok_or_else(invalid)?;
    let container = event.execution_container.as_ref().ok_or_else(invalid)?;
    let scope = canonical_work_id(
        work_event_root,
        container.branch.as_deref(),
        Some(work_event_root),
    )
    .ok_or_else(invalid)?;
    // Removing the audit's child bounds this existing selector to the prefix;
    // it does not remove anything from either durable projection.
    let mut source_prefix = source.clone();
    source_prefix
        .work_items
        .retain(|item| item.id != event.work_item_id);
    let mut source_edges = Vec::new();
    let selected = current_canonical_work_item(
        &source_prefix,
        work_event_root,
        &scope,
        None,
        Some(&mut source_edges),
    )?;
    if !selected.is_some_and(|item| item.id == parent)
        && !source_edges.iter().any(|(child, _)| child == parent)
    {
        return Err(invalid());
    }
    validate_legacy_successor_edges(&source_prefix, &source_edges, context)?;
    let ids = source_edges
        .iter()
        .flat_map(|(child, parent)| [child.as_str(), parent.as_str()])
        .chain(std::iter::once(parent))
        .collect::<std::collections::BTreeSet<_>>();
    let mut merged = canonical.clone();
    let mut changed = false;
    for id in ids {
        let snapshot = unique_legacy_reconciliation_target(&source_prefix, id, context)?
            .ok_or_else(invalid)?;
        validate_legacy_reconciliation_snapshot_target(&source_prefix, snapshot, context)?;
        let existing = unique_legacy_reconciliation_target(canonical, id, context)?;
        if !snapshot.is_terminal()
            || existing.is_some_and(|item| {
                !item.is_terminal()
                    || !(item.owner == snapshot.owner
                        || can_upgrade_work_owner(item.owner.as_deref(), snapshot.owner.as_deref())
                        || can_upgrade_work_owner(snapshot.owner.as_deref(), item.owner.as_deref()))
            })
        {
            return Err(invalid());
        }
        for item in [Some(snapshot), existing].into_iter().flatten() {
            if item
                .execution_containers
                .iter()
                .chain(
                    item.events
                        .iter()
                        .filter_map(|event| event.execution_container.as_ref()),
                )
                .chain(
                    item.duplicate_event_containers
                        .values()
                        .flatten()
                        .filter_map(|provenance| provenance.container()),
                )
                .any(|container| {
                    canonical_work_id(
                        work_event_root,
                        container.branch.as_deref(),
                        container.worktree_path.as_deref(),
                    )
                    .as_deref()
                        != Some(scope.as_str())
                })
            {
                return Err(invalid());
            }
        }
        if existing.is_none() {
            validate_legacy_reconciliation_snapshot_insert(&merged, snapshot, context)?;
            merged.work_items.push(snapshot.clone());
            changed = true;
        }
    }
    let mut merged_edges = Vec::new();
    let selected = current_canonical_work_item(
        &merged,
        work_event_root,
        &scope,
        None,
        Some(&mut merged_edges),
    )?;
    if !selected.is_some_and(|item| item.id == parent)
        && !merged_edges
            .iter()
            .any(|(child, ancestor)| child == parent || ancestor == parent)
    {
        return Err(invalid());
    }
    if source_edges.iter().any(|edge| !merged_edges.contains(edge)) {
        return Err(invalid());
    }
    validate_legacy_successor_edges(&merged, &source_edges, context)?;
    if changed {
        *canonical = merged;
    }
    Ok(changed)
}

fn validate_legacy_reconciliation_target_local_authority(
    target: &WorkItem,
    session_id: &str,
    agent_id: &str,
    branch_identity: &str,
    worktree_identity: &Path,
    context: &str,
    require_complete: bool,
) -> Result<()> {
    let session_refs = target
        .agents
        .iter()
        .filter(|agent| agent.session_id == session_id)
        .collect::<Vec<_>>();
    if session_refs.len() > 1
        || session_refs
            .first()
            .is_some_and(|agent| agent.agent_id.as_deref() != Some(agent_id))
        || (require_complete && session_refs.len() != 1)
    {
        return Err(GwtError::Other(format!(
            "{context} target Agent authority is missing, foreign, or ambiguous"
        )));
    }

    let mut matching_containers = 0;
    for container in &target.execution_containers {
        let branch_matches =
            canonical_session_bound_branch(container.branch.as_deref().unwrap_or_default())
                == canonical_session_bound_branch(branch_identity);
        if branch_matches
            && session_bound_paths_match(
                container.worktree_path.as_deref(),
                Some(worktree_identity),
            )?
        {
            matching_containers += 1;
        }
    }
    if matching_containers > 1 || (require_complete && matching_containers != 1) {
        return Err(GwtError::Other(format!(
            "{context} target execution container is missing or ambiguous"
        )));
    }
    Ok(())
}

fn validate_legacy_reconciliation_assigned_targets(
    projection: &WorkspaceProjection,
    work_items: &WorkItemsProjection,
    work_event_root: &Path,
    context: &str,
) -> Result<()> {
    let canonical_work_event_root = canonical_session_bound_path(work_event_root)?;
    let session_ids = projection
        .agents
        .iter()
        .map(|agent| agent.session_id.as_str())
        .collect::<HashSet<_>>();
    for session_id in session_ids {
        let Some(latest) = projection.latest_agent_for_session(session_id) else {
            continue;
        };
        let latest_targets_work_event_root = projection
            .agents
            .iter()
            .filter(|agent| {
                agent.session_id == session_id
                    && agent.updated_at == latest.updated_at
                    && agent.affiliation_status == WorkspaceAgentAffiliationStatus::Assigned
            })
            .try_fold(false, |matched, agent| {
                if matched {
                    Ok(true)
                } else {
                    session_bound_candidate_path_matches(
                        agent.worktree_path.as_deref(),
                        &canonical_work_event_root,
                    )
                }
            })?;
        if !latest_targets_work_event_root {
            continue;
        }
        let Some(agent) =
            resolve_latest_session_bound_agent_authority(projection, session_id, context)?
        else {
            continue;
        };
        if agent.affiliation_status != WorkspaceAgentAffiliationStatus::Assigned
            || !session_bound_paths_match(agent.worktree_path.as_deref(), Some(work_event_root))?
        {
            continue;
        }
        let work_id = agent
            .workspace_id
            .as_deref()
            .filter(|work_id| !work_id.trim().is_empty())
            .ok_or_else(|| {
                GwtError::Other(format!(
                    "{context} Assigned Session {session_id} has no Work identity"
                ))
            })?;
        let target = unique_legacy_reconciliation_target(work_items, work_id, context)?
            .ok_or_else(|| {
                GwtError::Other(format!(
                    "{context} Assigned Work {work_id} is missing after reconciliation"
                ))
            })?;
        let branch_identity = agent.branch.as_deref().unwrap_or_default();
        validate_legacy_reconciliation_target_local_authority(
            target,
            session_id,
            &agent.agent_id,
            branch_identity,
            work_event_root,
            context,
            true,
        )?;
        validate_legacy_reconciliation_authority_uniqueness(
            work_items,
            work_id,
            session_id,
            branch_identity,
            work_event_root,
            context,
        )?;
    }
    Ok(())
}

/// Keep the strict competing-authority check, excluding only the terminal
/// ancestry already proven by the normal canonical successor selector.
fn validate_legacy_reconciliation_authority_uniqueness(
    work_items: &WorkItemsProjection,
    target_work_id: &str,
    session_id: &str,
    branch_identity: &str,
    worktree_identity: &Path,
    context: &str,
) -> Result<()> {
    let mut ancestry = Vec::new();
    let target = unique_legacy_reconciliation_target(work_items, target_work_id, context)?;
    let current = canonical_work_id(
        worktree_identity,
        Some(branch_identity),
        Some(worktree_identity),
    )
    .and_then(|scope| {
        current_canonical_work_item(
            work_items,
            worktree_identity,
            &scope,
            target.and_then(|target| target.owner.as_deref()),
            Some(&mut ancestry),
        )
        .ok()
        .flatten()
    });
    let audited = ancestry.iter().any(|(id, _)| {
        work_items
            .work_items
            .iter()
            .find(|item| &item.id == id)
            .is_some_and(|item| item.events.iter().any(WorkEvent::is_successor_supersession))
    });
    let competing = if current.is_some_and(|current| current.id == target_work_id) && audited {
        validate_legacy_successor_edges(work_items, &ancestry, context)?;
        let mut competing = work_items.clone();
        competing.work_items.retain(|item| {
            !ancestry.iter().any(|(_, parent)| parent == &item.id)
                || item
                    .agents
                    .iter()
                    .any(|agent| agent.session_id == session_id)
        });
        Some(competing)
    } else {
        None
    };
    validate_session_bound_work_authority_uniqueness(
        competing.as_ref().unwrap_or(work_items),
        target_work_id,
        session_id,
        branch_identity,
        worktree_identity,
        context,
    )
}

fn validate_legacy_successor_edges(
    work_items: &WorkItemsProjection,
    ancestry: &[(String, String)],
    context: &str,
) -> Result<()> {
    for (child, parent) in ancestry {
        let child = unique_legacy_reconciliation_target(work_items, child, context)?
            .ok_or_else(|| GwtError::Other(format!("{context} successor is missing")))?;
        let parent_item = unique_legacy_reconciliation_target(work_items, parent, context)?
            .ok_or_else(|| GwtError::Other(format!("{context} predecessor is missing")))?;
        if !parent_item.is_terminal()
            || child.related_work_item_ids.iter().any(|id| id != parent)
            || child
                .events
                .iter()
                .filter_map(|event| event.related_work_item_id.as_deref())
                .any(|id| id != parent)
            || child
                .duplicate_event_containers
                .values()
                .flatten()
                .filter_map(|provenance| provenance.event())
                .filter_map(|event| event.related_work_item_id.as_deref())
                .any(|id| id != parent)
        {
            return Err(GwtError::Other(format!(
                "{context} successor lineage is contradictory"
            )));
        }
    }
    Ok(())
}

/// Resolve the split-root paths. Current and WorkItems share the stable project
/// identity; only the tracked event is worktree-local. Deriving WorkItems from
/// `work_event_root` would create a second SOT whenever the Project State root
/// is a Workspace Home rather than a Git worktree.
fn split_root_workspace_state_paths(
    project_state_root: &Path,
    _work_event_root: &Path,
) -> (PathBuf, PathBuf) {
    (
        gwt_workspace_projection_path_for_repo_path(project_state_root),
        gwt_workspace_work_items_path_for_repo_path(project_state_root),
    )
}

fn split_root_workspace_work_items_sources(
    _project_state_root: &Path,
    work_event_root: &Path,
    work_items_path: &Path,
) -> Vec<PathBuf> {
    let mut sources = Vec::new();
    for source in [
        work_items_path.to_path_buf(),
        gwt_workspace_work_items_path_for_repo_path(work_event_root),
    ] {
        if !sources.contains(&source) {
            sources.push(source);
        }
    }
    sources
}

fn with_split_root_workspace_state_lock<T>(
    project_state_root: &Path,
    work_event_root: &Path,
    current_path: &Path,
    work_items_path: &Path,
    operation: impl FnOnce(bool) -> Result<T>,
) -> Result<T> {
    let work_item_sources = split_root_workspace_work_items_sources(
        project_state_root,
        work_event_root,
        work_items_path,
    );
    let mut lock_targets = vec![current_path.with_file_name("works.json")];
    lock_targets.extend(work_item_sources.iter().cloned());
    let mut marker_paths = vec![pending_workspace_state_transaction_path(current_path)];
    marker_paths.extend(
        work_item_sources
            .iter()
            .map(|path| pending_workspace_state_transaction_path_for_work_items(path)),
    );
    with_workspace_transaction_recovery_observed(lock_targets, marker_paths, operation)
}

/// Materialize legacy project-scoped sources while the caller continuously
/// holds the repo-global current/WorkItems lock.
fn materialize_split_root_workspace_state_paths_locked(
    project_state_root: &Path,
    work_event_root: &Path,
    work_items_path: &Path,
) -> Result<PathBuf> {
    let events_dir = gwt_repo_local_work_events_dir(work_event_root);
    validate_workspace_work_event_store_path(&events_dir)?;
    if !work_items_path.exists() {
        for source in split_root_workspace_work_items_sources(
            project_state_root,
            work_event_root,
            work_items_path,
        )
        .into_iter()
        .skip(1)
        {
            copy_validated_workspace_work_items_if_needed(&source, work_items_path)?;
            if work_items_path.exists() {
                break;
            }
        }
    }

    // Preserve the destination root's normal migration precedence. Only if it
    // still has no tracked log do we consult the former single-root sources,
    // newest placement first.
    let legacy_events_path = migrate_repo_local_legacy_work_events(work_event_root)?;
    if !legacy_events_path.exists() {
        for source in [
            gwt_repo_local_work_events_path(project_state_root),
            gwt_workspace_work_events_path_for_repo_path(project_state_root),
            legacy_workspace_work_events_path_for_repo_path(project_state_root),
        ] {
            copy_legacy_workspace_file_if_needed(&source, &legacy_events_path)?;
            if legacy_events_path.exists() {
                break;
            }
        }
    }
    Ok(events_dir)
}

fn load_split_root_workspace_state_for_preflight_locked(
    project_state_root: &Path,
    work_event_root: &Path,
    current_path: &Path,
    work_items_path: &Path,
) -> Result<(WorkspaceProjection, Arc<WorkItemsProjection>, bool)> {
    let mut projection = match load_workspace_projection_from_path(current_path)? {
        Some(projection) => projection,
        None => WorkspaceProjection::default_for_project(project_state_root),
    };
    projection.project_root = project_state_root.to_path_buf();

    for source in split_root_workspace_work_items_sources(
        project_state_root,
        work_event_root,
        work_items_path,
    ) {
        if let Some(work_items) = load_shared_workspace_work_items_from_path(&source)? {
            return Ok((projection, work_items, true));
        }
    }
    Ok((
        projection,
        Arc::new(WorkItemsProjection {
            updated_at: UtcTimestamp::now(),
            work_items: Vec::new(),
        }),
        false,
    ))
}

/// Stage one Workspace/Work transition under a durable external operation id,
/// run an idempotent external logical commit, then publish the transition.
///
/// The complete transaction is first written as a discoverable `Prepared`
/// marker. Ordinary Workspace writers fail closed while that decision is
/// unresolved. `Ok(())` advances it to `Committed` and publishes it. Any
/// external error leaves `Prepared` intact because a caller cannot distinguish
/// a definite refusal from response loss after commit; the owner layer must
/// read back its durable operation and call
/// [`resolve_workspace_state_external_commit`] with the authoritative result.
pub fn transact_workspace_state_with_commit<T>(
    repo_path: &Path,
    external_operation_id: &str,
    update: impl FnOnce(
        &mut WorkspaceProjection,
        &WorkItemsProjection,
        bool,
    ) -> Result<(T, Vec<WorkEvent>)>,
    commit: impl FnOnce() -> Result<()>,
) -> Result<T> {
    let current_path = gwt_workspace_projection_path_for_repo_path(repo_path);
    let work_items_path = gwt_workspace_work_items_path_for_repo_path(repo_path);
    let events_path = repo_local_work_event_store_dir_with_migration(repo_path)?;
    transact_workspace_state_at_with_commit(
        &current_path,
        &work_items_path,
        &events_path,
        repo_path,
        external_operation_id,
        update,
        commit,
    )
}

/// Split-root variant of [`transact_workspace_state_with_commit`]. It shares
/// the same legacy/pending recovery and root routing as
/// [`transact_workspace_state_for_work_event_root`] before staging the
/// externally committed transition.
pub fn transact_workspace_state_for_work_event_root_with_commit<T>(
    project_state_root: &Path,
    work_event_root: &Path,
    external_operation_id: &str,
    update: impl FnOnce(
        &mut WorkspaceProjection,
        &WorkItemsProjection,
        bool,
    ) -> Result<(T, Vec<WorkEvent>)>,
    commit: impl FnOnce() -> Result<()>,
) -> Result<T> {
    transact_workspace_state_for_work_event_root_with_commit_policy(
        project_state_root,
        work_event_root,
        external_operation_id,
        false,
        update,
        commit,
    )
}

/// Authenticated fresh ECR activation may additionally publish exact
/// successor supersession audits in the same externally committed batch.
pub fn transact_workspace_state_for_work_event_root_with_supersession_commit<T>(
    project_state_root: &Path,
    work_event_root: &Path,
    external_operation_id: &str,
    update: impl FnOnce(
        &mut WorkspaceProjection,
        &WorkItemsProjection,
        bool,
    ) -> Result<(T, Vec<WorkEvent>)>,
    commit: impl FnOnce() -> Result<()>,
) -> Result<T> {
    transact_workspace_state_for_work_event_root_with_commit_policy(
        project_state_root,
        work_event_root,
        external_operation_id,
        true,
        update,
        commit,
    )
}

fn transact_workspace_state_for_work_event_root_with_commit_policy<T>(
    project_state_root: &Path,
    work_event_root: &Path,
    external_operation_id: &str,
    allow_successor_supersession: bool,
    update: impl FnOnce(
        &mut WorkspaceProjection,
        &WorkItemsProjection,
        bool,
    ) -> Result<(T, Vec<WorkEvent>)>,
    commit: impl FnOnce() -> Result<()>,
) -> Result<T> {
    validate_external_workspace_operation_id(external_operation_id)?;
    let (current_path, work_items_path) =
        split_root_workspace_state_paths(project_state_root, work_event_root);
    let Some(_operation_lock) = try_acquire_external_workspace_operation_lock(
        &current_path,
        &work_items_path,
        external_operation_id,
    )?
    else {
        return Err(GwtError::Other(format!(
            "external workspace operation {external_operation_id} is already in flight; retry"
        )));
    };
    if let Some(receipt) = load_external_workspace_commit_receipt(
        &current_path,
        &work_items_path,
        external_operation_id,
    )? {
        return Err(GwtError::Other(format!(
            "external workspace operation {external_operation_id} was already resolved as {:?}",
            receipt.resolution
        )));
    }
    let result = with_split_root_workspace_state_lock(
        project_state_root,
        work_event_root,
        &current_path,
        &work_items_path,
        |_| {
            if let Some(receipt) = load_external_workspace_commit_receipt(
                &current_path,
                &work_items_path,
                external_operation_id,
            )? {
                return Err(GwtError::Other(format!(
                    "external workspace operation {external_operation_id} was resolved as {:?} during transaction recovery",
                    receipt.resolution
                )));
            }
            let events_path = materialize_split_root_workspace_state_paths_locked(
                project_state_root,
                work_event_root,
                &work_items_path,
            )?;
            let (result, mut transaction) = build_workspace_state_transaction_locked(
                &current_path,
                &work_items_path,
                &events_path,
                project_state_root,
                allow_successor_supersession,
                update,
            )?;
            transaction.stage_external_commit(external_operation_id)?;
            write_new_workspace_state_transaction_markers(&transaction)?;
            Ok(result)
        },
    )?;
    commit()?;
    let resolution = resolve_workspace_state_external_commit_at_locked(
        &current_path,
        &work_items_path,
        external_operation_id,
        ExternalWorkspaceCommitDecision::Commit,
    )?;
    if resolution != ExternalWorkspaceCommitResolution::Committed {
        return Err(GwtError::Other(format!(
            "external workspace operation {external_operation_id} lost its staged transaction before publication: {resolution:?}"
        )));
    }
    Ok(result)
}

const WORKSPACE_STATE_TRANSACTION_VERSION: u32 = 4;
const MIN_WORKSPACE_STATE_TRANSACTION_VERSION: u32 = 1;
pub(super) const WORKSPACE_STATE_TRANSACTION_COORDINATOR_DIR: &str =
    ".gwt-pending-workspace-state-transactions";
const WORKSPACE_STATE_TRANSACTION_RECEIPT_DIR: &str = ".gwt-workspace-state-transaction-receipts";
const EXTERNAL_WORKSPACE_COMMIT_RECEIPT_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ExternalWorkspaceCommitPhase {
    Prepared,
    Committed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExternalWorkspaceCommit {
    operation_id: String,
    phase: ExternalWorkspaceCommitPhase,
    /// A committed legacy transaction must not be published until its exact
    /// events are folded into this canonical WorkItems path. Ordinary recovery
    /// keeps the marker when this obligation is present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reconciliation_work_items_path: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalWorkspaceCommitDecision {
    Commit,
    Reject,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExternalWorkspaceCommitResolution {
    Committed,
    Rejected,
    Busy,
    Missing,
}

/// Exact staged launch publication retained by an independent recovery audit.
/// An undecided snapshot does not itself authorize cancellation: its caller
/// must first commit the durable authority that supersedes this launch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalWorkspaceCommitRecovery {
    pub operation_id: String,
    pub transaction_id: String,
    pub transaction_payload_hash: String,
    pub current_path: PathBuf,
    pub work_items_path: PathBuf,
    /// Canonical fold destination for a validated pre-split path pair.
    /// Ordinary canonical snapshots retain their original serialized form.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_state_root: Option<PathBuf>,
    pub owner: String,
    pub session_id: String,
    pub worktree_path: PathBuf,
    pub work_id: String,
    pub resolution: Option<ExternalWorkspaceCommitResolution>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExternalWorkspaceCommitReceipt {
    version: u32,
    operation_id: String,
    current_path: PathBuf,
    work_items_path: PathBuf,
    transaction_id: String,
    transaction_payload_hash: String,
    resolution: ExternalWorkspaceCommitResolution,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PendingWorkspaceStateTransaction {
    version: u32,
    #[serde(default)]
    transaction_id: Option<String>,
    current_path: PathBuf,
    work_items_path: PathBuf,
    #[serde(default)]
    current_precondition: Option<String>,
    #[serde(default)]
    work_items_precondition: Option<String>,
    projection: WorkspaceProjection,
    #[serde(default)]
    work_items: Option<WorkItemsProjection>,
    /// Issue #8121: the stored form of `work_items` when the marker holds the
    /// Works this transaction changed in place of all of them. A marker keeps
    /// the form it was first written in, so its payload hash stays the same.
    #[serde(skip)]
    work_items_delta: Option<works_overlay::WorkItemsDelta>,
    #[serde(default)]
    events_path: Option<PathBuf>,
    #[serde(default)]
    events: Vec<WorkEvent>,
    #[serde(default)]
    journal_path: Option<PathBuf>,
    #[serde(default)]
    journal_entries: Vec<WorkspaceJournalEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    external_commit: Option<ExternalWorkspaceCommit>,
}

impl PendingWorkspaceStateTransaction {
    /// Stage this transaction behind `operation_id`'s external commit.
    fn stage_external_commit(&mut self, operation_id: &str) -> Result<()> {
        self.external_commit = Some(ExternalWorkspaceCommit {
            operation_id: operation_id.to_string(),
            phase: ExternalWorkspaceCommitPhase::Prepared,
            reconciliation_work_items_path: None,
        });
        self.work_items_delta = self.marker_delta()?;
        Ok(())
    }

    /// The Works this transaction changed, when its marker may store those
    /// in place of the whole history.
    fn marker_delta(&self) -> Result<Option<works_overlay::WorkItemsDelta>> {
        match self.work_items.as_ref() {
            Some(work_items) => works_overlay::delta_for_marker(
                &self.work_items_path,
                self.work_items_precondition.as_deref(),
                work_items,
            ),
            None => Ok(None),
        }
    }

    /// The stored form of a marker that holds `delta` in place of the Works.
    fn delta_marker<'a>(
        &'a self,
        delta: &'a works_overlay::WorkItemsDelta,
    ) -> PendingWorkspaceStateTransactionDeltaMarker<'a> {
        PendingWorkspaceStateTransactionDeltaMarker {
            version: self.version,
            transaction_id: &self.transaction_id,
            current_path: &self.current_path,
            work_items_path: &self.work_items_path,
            current_precondition: &self.current_precondition,
            work_items_precondition: &self.work_items_precondition,
            projection: &self.projection,
            work_items: None,
            work_items_delta: delta,
            events_path: &self.events_path,
            events: &self.events,
            journal_path: &self.journal_path,
            journal_entries: &self.journal_entries,
            external_commit: &self.external_commit,
        }
    }
}

/// Issue #8121: a marker that stores the Works its transaction changed, in
/// place of `work_items`, relative to the Works `work_items_precondition`
/// names. Field for field the stored form of
/// [`PendingWorkspaceStateTransaction`] otherwise.
#[derive(Serialize)]
struct PendingWorkspaceStateTransactionDeltaMarker<'a> {
    version: u32,
    transaction_id: &'a Option<String>,
    current_path: &'a Path,
    work_items_path: &'a Path,
    current_precondition: &'a Option<String>,
    work_items_precondition: &'a Option<String>,
    projection: &'a WorkspaceProjection,
    work_items: Option<()>,
    work_items_delta: &'a works_overlay::WorkItemsDelta,
    events_path: &'a Option<PathBuf>,
    events: &'a [WorkEvent],
    journal_path: &'a Option<PathBuf>,
    journal_entries: &'a [WorkspaceJournalEntry],
    #[serde(skip_serializing_if = "Option::is_none")]
    external_commit: &'a Option<ExternalWorkspaceCommit>,
}

/// Every stored marker form: the whole transaction, or its delta form.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredPendingWorkspaceStateTransaction {
    version: u32,
    #[serde(default)]
    transaction_id: Option<String>,
    current_path: PathBuf,
    work_items_path: PathBuf,
    #[serde(default)]
    current_precondition: Option<String>,
    #[serde(default)]
    work_items_precondition: Option<String>,
    projection: WorkspaceProjection,
    #[serde(default)]
    work_items: Option<WorkItemsProjection>,
    #[serde(default)]
    work_items_delta: Option<works_overlay::WorkItemsDelta>,
    #[serde(default)]
    events_path: Option<PathBuf>,
    #[serde(default)]
    events: Vec<WorkEvent>,
    #[serde(default)]
    journal_path: Option<PathBuf>,
    #[serde(default)]
    journal_entries: Vec<WorkspaceJournalEntry>,
    #[serde(default)]
    external_commit: Option<ExternalWorkspaceCommit>,
}

/// Decode a stored marker. A delta marker's Works are rebuilt from the Works
/// its precondition names; against any other state the transaction is already
/// published or superseded, and it carries no Works to write, exactly as a
/// whole marker whose precondition no longer holds writes none.
fn decode_pending_workspace_state_transaction(
    bytes: &[u8],
) -> Result<PendingWorkspaceStateTransaction> {
    let stored: StoredPendingWorkspaceStateTransaction = serde_json::from_slice(bytes)
        .map_err(|error| classify_json_decode_error("workspace state transaction json", error))?;
    let work_items = match (stored.work_items, stored.work_items_delta.as_ref()) {
        (Some(work_items), _) => Some(work_items),
        (None, Some(delta)) => works_overlay::materialize_delta(
            &stored.work_items_path,
            stored.work_items_precondition.as_deref(),
            delta,
        )?,
        (None, None) => None,
    };
    Ok(PendingWorkspaceStateTransaction {
        version: stored.version,
        transaction_id: stored.transaction_id,
        current_path: stored.current_path,
        work_items_path: stored.work_items_path,
        current_precondition: stored.current_precondition,
        work_items_precondition: stored.work_items_precondition,
        projection: stored.projection,
        work_items,
        work_items_delta: stored.work_items_delta,
        events_path: stored.events_path,
        events: stored.events,
        journal_path: stored.journal_path,
        journal_entries: stored.journal_entries,
        external_commit: stored.external_commit,
    })
}

#[derive(Debug, Deserialize)]
struct PendingWorkspaceStateTransactionRouting {
    current_path: PathBuf,
    work_items_path: PathBuf,
}

fn pending_workspace_state_transaction_path(current_path: &Path) -> PathBuf {
    current_path.with_file_name("pending-state-transaction.json")
}

fn pending_workspace_state_transaction_path_for_work_items(work_items_path: &Path) -> PathBuf {
    work_items_path.with_file_name("pending-state-transaction.json")
}

fn pending_workspace_state_transaction_paths(
    transaction: &PendingWorkspaceStateTransaction,
) -> Vec<PathBuf> {
    let mut paths = vec![
        pending_workspace_state_transaction_path(&transaction.current_path),
        pending_workspace_state_transaction_path_for_work_items(&transaction.work_items_path),
    ];
    if let Some(path) = pending_workspace_state_transaction_coordinator_path(transaction) {
        paths.push(path);
    }
    if let Some(path) = legacy_pending_workspace_state_transaction_coordinator_path(transaction)
        .filter(|path| path.exists())
    {
        paths.push(path);
    }
    paths.sort();
    paths.dedup();
    paths
}

fn pending_workspace_state_transaction_coordinator_path(
    transaction: &PendingWorkspaceStateTransaction,
) -> Option<PathBuf> {
    let transaction_id = transaction.transaction_id.as_deref()?;
    Some(
        crate::paths::gwt_home()
            .join(WORKSPACE_STATE_TRANSACTION_COORDINATOR_DIR)
            .join(format!("{transaction_id}.json")),
    )
}

fn legacy_pending_workspace_state_transaction_coordinator_path(
    transaction: &PendingWorkspaceStateTransaction,
) -> Option<PathBuf> {
    let transaction_id = transaction.transaction_id.as_deref()?;
    let current_parent = transaction.current_path.parent()?;
    let work_items_parent = transaction.work_items_path.parent()?;
    let common_parent = common_path_ancestor(current_parent, work_items_parent)?;
    Some(
        common_parent
            .join(WORKSPACE_STATE_TRANSACTION_COORDINATOR_DIR)
            .join(format!("{transaction_id}.json")),
    )
}

fn common_path_ancestor(left: &Path, right: &Path) -> Option<PathBuf> {
    let mut common = PathBuf::new();
    for (left_component, right_component) in left.components().zip(right.components()) {
        if left_component != right_component {
            break;
        }
        common.push(left_component.as_os_str());
    }
    (!common.as_os_str().is_empty()).then_some(common)
}

fn discover_pending_workspace_state_transaction_coordinators(
    lock_targets: &[PathBuf],
) -> Result<Vec<PathBuf>> {
    let mut coordinator_dirs = HashSet::new();
    let global_coordinator_dir =
        crate::paths::gwt_home().join(WORKSPACE_STATE_TRANSACTION_COORDINATOR_DIR);
    coordinator_dirs.insert(global_coordinator_dir.clone());
    let mut coordinator_paths = Vec::new();
    for target in lock_targets {
        let Some(parent) = target.parent() else {
            continue;
        };
        for ancestor in parent.ancestors() {
            let coordinator_dir = ancestor.join(WORKSPACE_STATE_TRANSACTION_COORDINATOR_DIR);
            coordinator_dirs.insert(coordinator_dir);
        }
    }
    for coordinator_dir in coordinator_dirs {
        if !coordinator_dir.is_dir() {
            continue;
        }
        let entries = match fs::read_dir(&coordinator_dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        for entry in entries {
            let entry = entry?;
            let file_type = match entry.file_type() {
                Ok(file_type) => file_type,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
            };
            if !file_type.is_file() {
                continue;
            }
            let path = entry.path();
            if path.extension().and_then(|extension| extension.to_str()) != Some("json") {
                continue;
            }
            let Some(bytes) = read_discovered_transaction_coordinator(&path)? else {
                continue;
            };
            match serde_json::from_slice::<PendingWorkspaceStateTransactionRouting>(&bytes) {
                Ok(routing) => {
                    let current_lock_target = routing.current_path.with_file_name("works.json");
                    if lock_targets.iter().any(|target| {
                        target == &current_lock_target || target == &routing.work_items_path
                    }) {
                        coordinator_paths.push(path);
                    }
                }
                Err(_) if coordinator_dir != global_coordinator_dir => {
                    coordinator_paths.push(path);
                }
                Err(_) => {}
            }
        }
    }
    coordinator_paths.sort();
    coordinator_paths.dedup();
    Ok(coordinator_paths)
}

/// Read one coordinator found by the directory scan; `None` once it is gone.
///
/// The global coordinator directory is shared by every Workspace transaction
/// on the host, so the scan routinely meets markers that another transaction
/// is removing right now. A marker that disappears is already treated as
/// absent. On Windows a marker that is mid-removal — deleted while some other
/// handle (a sibling scan, an antivirus scanner) still has it open — first sits
/// in a delete-pending state in which every open fails with
/// `ERROR_ACCESS_DENIED` (os error 5). Failing the whole transaction on that
/// aborted an unrelated Work write. The read is retried on the same bounded
/// schedule the atomic replace uses, so the marker resolves to gone (or to
/// readable bytes) once the last handle closes, while a denial that persists
/// past the budget is still reported.
// Only the Windows build has a retrying arm; elsewhere every arm returns.
#[cfg_attr(not(windows), allow(clippy::never_loop))]
fn read_discovered_transaction_coordinator(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    #[cfg(windows)]
    let mut delays =
        crate::coordination::replace_retry_delays(crate::coordination::replace_retry_budget());
    loop {
        match fs::read(path) {
            Ok(bytes) => return Ok(Some(bytes)),
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            #[cfg(windows)]
            Err(error) if error.kind() == ErrorKind::PermissionDenied => {
                let Some(delay) = delays.next() else {
                    return Err(error);
                };
                #[cfg(test)]
                coordinator_read_retry_hook::run();
                std::thread::sleep(delay);
            }
            Err(error) => return Err(error),
        }
    }
}

/// Test seam: runs once when a coordinator read is about to be retried, so a
/// test can release the handle that keeps a marker delete-pending at exactly
/// that point instead of racing a timer.
#[cfg(all(test, windows))]
mod coordinator_read_retry_hook {
    use std::cell::RefCell;

    thread_local! {
        static HOOK: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
    }

    pub(super) fn set(hook: impl FnOnce() + 'static) {
        HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
    }

    pub(super) fn run() {
        if let Some(hook) = HOOK.with(|slot| slot.borrow_mut().take()) {
            hook();
        }
    }
}

fn workspace_state_file_fingerprint(path: &Path) -> Result<String> {
    use sha2::{Digest, Sha256};

    // Issue #8121: Works are their file plus the overlay beside it.
    if let Some(fingerprint) = works_overlay::logical_fingerprint(path)? {
        return Ok(fingerprint);
    }
    match fs::read(path) {
        Ok(bytes) => {
            let mut hasher = Sha256::new();
            hasher.update(bytes);
            Ok(format!("sha256:{:x}", hasher.finalize()))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok("missing".to_string()),
        Err(error) => Err(error.into()),
    }
}

pub fn transact_workspace_state_at<T>(
    current_path: &Path,
    work_items_path: &Path,
    events_path: &Path,
    project_root: &Path,
    update: impl FnOnce(
        &mut WorkspaceProjection,
        &WorkItemsProjection,
        bool,
    ) -> Result<(T, Vec<WorkEvent>)>,
) -> Result<T> {
    with_workspace_current_and_work_items_lock(current_path, work_items_path, || {
        let (result, transaction) = build_workspace_state_transaction_locked(
            current_path,
            work_items_path,
            events_path,
            project_root,
            false,
            update,
        )?;
        persist_workspace_state_transaction_locked(current_path, &transaction)?;
        Ok(result)
    })
}

/// Paths-injected variant of [`transact_workspace_state_with_commit`].
pub fn transact_workspace_state_at_with_commit<T>(
    current_path: &Path,
    work_items_path: &Path,
    events_path: &Path,
    project_root: &Path,
    external_operation_id: &str,
    update: impl FnOnce(
        &mut WorkspaceProjection,
        &WorkItemsProjection,
        bool,
    ) -> Result<(T, Vec<WorkEvent>)>,
    commit: impl FnOnce() -> Result<()>,
) -> Result<T> {
    validate_external_workspace_operation_id(external_operation_id)?;
    let Some(_operation_lock) = try_acquire_external_workspace_operation_lock(
        current_path,
        work_items_path,
        external_operation_id,
    )?
    else {
        return Err(GwtError::Other(format!(
            "external workspace operation {external_operation_id} is already in flight; retry"
        )));
    };
    if let Some(receipt) = load_external_workspace_commit_receipt(
        current_path,
        work_items_path,
        external_operation_id,
    )? {
        return Err(GwtError::Other(format!(
            "external workspace operation {external_operation_id} was already resolved as {:?}",
            receipt.resolution
        )));
    }
    let result = with_workspace_current_and_work_items_lock(current_path, work_items_path, || {
        if let Some(receipt) = load_external_workspace_commit_receipt(
            current_path,
            work_items_path,
            external_operation_id,
        )? {
            return Err(GwtError::Other(format!(
                "external workspace operation {external_operation_id} was resolved as {:?} during transaction recovery",
                receipt.resolution
            )));
        }
        let (result, mut transaction) = build_workspace_state_transaction_locked(
            current_path,
            work_items_path,
            events_path,
            project_root,
            false,
            update,
        )?;
        transaction.stage_external_commit(external_operation_id)?;
        write_new_workspace_state_transaction_markers(&transaction)?;
        Ok(result)
    })?;

    // The durable Prepared marker blocks every ordinary Work writer, so the
    // Work locks can and must be released before entering an external owner /
    // Session / Host lease hierarchy. This preserves the global
    // owner → Session → Host → Work order and avoids a Work↔owner deadlock.
    // Callback errors are ambiguous: the external commit may have succeeded
    // while its response was lost. `?` leaves Prepared discoverable until
    // ledger readback explicitly resolves Commit or Reject.
    commit()?;

    let resolution = resolve_workspace_state_external_commit_at_locked(
        current_path,
        work_items_path,
        external_operation_id,
        ExternalWorkspaceCommitDecision::Commit,
    )?;
    if resolution != ExternalWorkspaceCommitResolution::Committed {
        return Err(GwtError::Other(format!(
            "external workspace operation {external_operation_id} lost its staged transaction before publication: {resolution:?}"
        )));
    }
    Ok(result)
}

fn validate_external_workspace_operation_id(operation_id: &str) -> Result<()> {
    if operation_id.trim() != operation_id
        || operation_id.is_empty()
        || operation_id.len() > 256
        || operation_id.chars().any(char::is_control)
    {
        return Err(GwtError::Other(
            "external workspace transaction operation id must be canonical".to_string(),
        ));
    }
    Ok(())
}

fn external_workspace_operation_key(
    current_path: &Path,
    work_items_path: &Path,
    operation_id: &str,
) -> String {
    use sha2::{Digest, Sha256};

    let mut hasher = Sha256::new();
    for component in [
        current_path.as_os_str().to_string_lossy(),
        work_items_path.as_os_str().to_string_lossy(),
        std::borrow::Cow::Borrowed(operation_id),
    ] {
        hasher.update(component.as_bytes());
        hasher.update([0]);
    }
    format!("{:x}", hasher.finalize())
}

fn external_workspace_operation_directory() -> PathBuf {
    crate::paths::gwt_home().join(WORKSPACE_STATE_TRANSACTION_RECEIPT_DIR)
}

/// Locate an external operation's OS lock for observational diagnostics.
/// The path and its holder metadata do not grant transaction authority.
pub fn external_workspace_operation_lock_path(
    current_path: &Path,
    work_items_path: &Path,
    operation_id: &str,
) -> PathBuf {
    external_workspace_operation_directory().join(format!(
        "{}.lock",
        external_workspace_operation_key(current_path, work_items_path, operation_id)
    ))
}

fn external_workspace_commit_receipt_path(
    current_path: &Path,
    work_items_path: &Path,
    operation_id: &str,
) -> PathBuf {
    external_workspace_operation_directory().join(format!(
        "{}.json",
        external_workspace_operation_key(current_path, work_items_path, operation_id)
    ))
}

fn try_acquire_external_workspace_operation_lock(
    current_path: &Path,
    work_items_path: &Path,
    operation_id: &str,
) -> Result<Option<crate::operation_deadline::NamedFileLock>> {
    let lock_path =
        external_workspace_operation_lock_path(current_path, work_items_path, operation_id);
    if let Some(parent) = lock_path.parent() {
        create_dir_all_durable(parent)?;
    }
    // Closing only the parent's fd leaves a flock held by a fork child's
    // inherited open file description. The guard explicitly unlocks on every
    // return path, including an ambiguous external commit error.
    // Keep this probe nonblocking: Work -> operation acquisition must not wait
    // against the finalizer's operation -> Work lock order.
    match crate::operation_deadline::NamedFileLock::try_acquire(&lock_path, operation_id) {
        Ok(lock) => Ok(Some(lock)),
        Err(error) if error.kind() == ErrorKind::WouldBlock => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Explain a Busy result for the exact path pair that observed contention.
/// This reads diagnostic metadata only; it does not confer ownership or retry.
pub fn external_workspace_operation_retry_hint_at(
    current_path: &Path,
    work_items_path: &Path,
    operation_id: &str,
) -> String {
    let lock_path =
        external_workspace_operation_lock_path(current_path, work_items_path, operation_id);
    let observed =
        crate::operation_deadline::NamedFileLock::contention_error(&lock_path, operation_id);
    format!(
        "External workspace operation {operation_id} is busy at {}. Wait for the holder to release this OS lock, then retry the same operation ID. {observed}",
        lock_path.display()
    )
}

fn load_external_workspace_commit_receipt(
    current_path: &Path,
    work_items_path: &Path,
    operation_id: &str,
) -> Result<Option<ExternalWorkspaceCommitReceipt>> {
    ensure_supported_workspace_layout(current_path)?;
    ensure_supported_workspace_layout(work_items_path)?;

    let receipt_path =
        external_workspace_commit_receipt_path(current_path, work_items_path, operation_id);
    let bytes = match fs::read(&receipt_path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let receipt =
        serde_json::from_slice::<ExternalWorkspaceCommitReceipt>(&bytes).map_err(|error| {
            classify_json_decode_error("external workspace commit receipt json", error)
        })?;
    if receipt.version != EXTERNAL_WORKSPACE_COMMIT_RECEIPT_VERSION
        || receipt.operation_id != operation_id
        || receipt.current_path != current_path
        || receipt.work_items_path != work_items_path
        || receipt.transaction_id.trim().is_empty()
        || receipt.transaction_payload_hash.trim().is_empty()
        || matches!(
            receipt.resolution,
            ExternalWorkspaceCommitResolution::Busy | ExternalWorkspaceCommitResolution::Missing
        )
    {
        return Err(GwtError::Other(format!(
            "external workspace commit receipt does not match operation {operation_id} at {}",
            receipt_path.display()
        )));
    }
    Ok(Some(receipt))
}

fn external_workspace_transaction_payload_hash(
    transaction: &PendingWorkspaceStateTransaction,
) -> Result<String> {
    use sha2::{Digest, Sha256};

    // The hash covers the payload as its marker stores it.
    let mut value = match transaction.work_items_delta.as_ref() {
        Some(delta) => serde_json::to_value(transaction.delta_marker(delta)),
        None => serde_json::to_value(transaction),
    }
    .map_err(|error| GwtError::Other(format!("workspace state transaction json: {error}")))?;
    if let Some(phase) = value.pointer_mut("/external_commit/phase") {
        *phase = serde_json::Value::String("prepared".to_string());
    }
    if let Some(external) = value
        .pointer_mut("/external_commit")
        .and_then(serde_json::Value::as_object_mut)
    {
        // Reconciliation routing is a publication obligation added by the
        // resolving version, not part of the externally staged Work payload.
        external.remove("reconciliation_work_items_path");
    }
    let bytes = serde_json::to_vec(&value)
        .map_err(|error| GwtError::Other(format!("workspace state transaction json: {error}")))?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

fn validate_external_workspace_receipt_transaction(
    receipt: &ExternalWorkspaceCommitReceipt,
    transaction: &PendingWorkspaceStateTransaction,
) -> Result<String> {
    let transaction_id = transaction.transaction_id.as_deref().ok_or_else(|| {
        GwtError::Other("external workspace transaction is missing its transaction id".to_string())
    })?;
    let mismatch = || {
        GwtError::Other(format!(
            "external workspace commit receipt payload does not match transaction {transaction_id}"
        ))
    };
    if receipt.transaction_id != transaction_id {
        return Err(mismatch());
    }
    let payload_hash = external_workspace_transaction_payload_hash(transaction)?;
    if receipt.transaction_payload_hash != payload_hash {
        return Err(mismatch());
    }
    Ok(payload_hash)
}

fn persist_external_workspace_commit_receipt(
    current_path: &Path,
    work_items_path: &Path,
    operation_id: &str,
    transaction: &PendingWorkspaceStateTransaction,
    resolution: ExternalWorkspaceCommitResolution,
) -> Result<ExternalWorkspaceCommitReceipt> {
    ensure_supported_workspace_layout(current_path)?;
    ensure_supported_workspace_layout(work_items_path)?;

    if matches!(
        resolution,
        ExternalWorkspaceCommitResolution::Busy | ExternalWorkspaceCommitResolution::Missing
    ) {
        return Err(GwtError::Other(
            "cannot persist a non-terminal external workspace commit receipt".to_string(),
        ));
    }
    if let Some(existing) =
        load_external_workspace_commit_receipt(current_path, work_items_path, operation_id)?
    {
        validate_external_workspace_receipt_transaction(&existing, transaction)?;
        if existing.resolution == resolution {
            return Ok(existing);
        }
        return Err(GwtError::Other(format!(
            "external workspace operation {operation_id} was already resolved as {:?}",
            existing.resolution
        )));
    }
    let receipt = ExternalWorkspaceCommitReceipt {
        version: EXTERNAL_WORKSPACE_COMMIT_RECEIPT_VERSION,
        operation_id: operation_id.to_string(),
        current_path: current_path.to_path_buf(),
        work_items_path: work_items_path.to_path_buf(),
        transaction_id: transaction.transaction_id.clone().ok_or_else(|| {
            GwtError::Other(
                "external workspace transaction is missing its transaction id".to_string(),
            )
        })?,
        transaction_payload_hash: external_workspace_transaction_payload_hash(transaction)?,
        resolution,
    };
    let bytes = serde_json::to_vec_pretty(&receipt)
        .map_err(|error| GwtError::Other(format!("external workspace commit receipt: {error}")))?;
    write_atomic(
        &external_workspace_commit_receipt_path(current_path, work_items_path, operation_id),
        &bytes,
    )?;
    Ok(receipt)
}

fn build_workspace_state_transaction_locked<T>(
    current_path: &Path,
    work_items_path: &Path,
    events_path: &Path,
    project_root: &Path,
    allow_successor_supersession: bool,
    update: impl FnOnce(
        &mut WorkspaceProjection,
        &WorkItemsProjection,
        bool,
    ) -> Result<(T, Vec<WorkEvent>)>,
) -> Result<(T, PendingWorkspaceStateTransaction)> {
    let current_precondition = workspace_state_file_fingerprint(current_path)?;
    let work_items_precondition = workspace_state_file_fingerprint(work_items_path)?;
    let mut projection =
        load_or_default_workspace_projection_from_path(current_path, project_root)?;
    projection.project_root = project_root.to_path_buf();
    let journal_path = current_path.with_file_name("journal.jsonl");
    let persisted_work_items = load_workspace_work_items_from_path(work_items_path)?;
    let synthesized = persisted_work_items.is_none();
    let mut work_items = match persisted_work_items {
        Some(work_items) => work_items,
        None => load_or_synthesize_workspace_work_items_from_paths(
            work_items_path,
            current_path,
            &journal_path,
            project_root,
        )?,
    };
    let local_events_path = work_items_path.with_file_name("work-events-closed.jsonl");
    let recovered_close_events = recover_unprojected_workspace_work_events_locked(
        &mut work_items,
        work_items_path,
        &local_events_path,
    )?;
    let projection_before = projection.clone();
    let board_refs_before = projection_before
        .board_refs
        .iter()
        .cloned()
        .collect::<HashSet<_>>();
    let (result, events) = update(&mut projection, &work_items, !synthesized)?;
    validate_workspace_state_transaction_mutations(
        &projection_before,
        &projection,
        &board_refs_before,
        &events,
        allow_successor_supersession,
    )?;
    let events_path = if matches!(events.as_slice(), [event] if work_items.is_completed_pr_merge_refresh(event))
    {
        validate_workspace_local_close_path(&local_events_path)?;
        &local_events_path
    } else {
        events_path
    };

    let mut next_work_items = work_items;
    for event in &events {
        if next_work_items.apply_event(event.clone())
            == WorkEventApplyOutcome::RejectedSessionConflict
        {
            return Err(GwtError::Other(format!(
                "workspace state transaction rejected Session conflict for Work {}",
                event.work_item_id
            )));
        }
    }

    let transaction = PendingWorkspaceStateTransaction {
        work_items_delta: None,
        version: workspace_state_transaction_version_for_events_path(
            (!events.is_empty()).then_some(events_path),
        ),
        transaction_id: Some(Uuid::new_v4().to_string()),
        current_path: current_path.to_path_buf(),
        work_items_path: work_items_path.to_path_buf(),
        current_precondition: Some(current_precondition),
        work_items_precondition: Some(work_items_precondition),
        projection,
        work_items: (recovered_close_events || !events.is_empty()).then_some(next_work_items),
        events_path: (!events.is_empty()).then(|| events_path.to_path_buf()),
        events,
        journal_path: None,
        journal_entries: Vec::new(),
        external_commit: None,
    };
    Ok((result, transaction))
}

/// Enforce the project transaction's Work principal before any durable file is
/// written. A cross-Work event must carry a Session that the same locked
/// projection assigns to that Work; otherwise a generic update could mutate a
/// foreign Work without passing through a Session-bound resolver. Likewise,
/// every newly-added current-projection Board ref must be backed by an event
/// for that same current Work in this transaction.
fn validate_workspace_state_transaction_mutations(
    projection_before: &WorkspaceProjection,
    projection_after: &WorkspaceProjection,
    board_refs_before: &HashSet<String>,
    events: &[WorkEvent],
    allow_successor_supersession: bool,
) -> Result<()> {
    for event in events {
        if event.is_owner_successor() && !allow_successor_supersession {
            return Err(GwtError::Other(
                "owner successor Start requires authenticated fresh activation".to_string(),
            ));
        }
        if allow_successor_supersession && event.is_successor_supersession() {
            continue;
        }
        if event.work_item_id == projection_before.id {
            continue;
        }
        let Some(session_id) = event
            .agent_session_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        else {
            return Err(GwtError::Other(
                "workspace state transaction rejected an unauthorized cross-Work event".to_string(),
            ));
        };
        let authority = if workspace_event_establishes_session_attachment(event.kind) {
            projection_after
        } else {
            projection_before
        };
        let assigned_to_target =
            authority
                .latest_agent_for_session(session_id)
                .is_some_and(|agent| {
                    agent.affiliation_status == WorkspaceAgentAffiliationStatus::Assigned
                        && agent.workspace_id.as_deref() == Some(event.work_item_id.as_str())
                });
        if !assigned_to_target {
            return Err(GwtError::Other(
                "workspace state transaction rejected an unauthorized cross-Work event".to_string(),
            ));
        }
    }

    for board_ref in projection_after
        .board_refs
        .iter()
        .filter(|board_ref| !board_refs_before.contains(*board_ref))
    {
        let has_current_work_event = events.iter().any(|event| {
            event.work_item_id == projection_before.id
                && event.board_entry_id.as_deref() == Some(board_ref.as_str())
        });
        if !has_current_work_event {
            return Err(GwtError::Other(
                "workspace state transaction rejected a Board ref without a matching Work event"
                    .to_string(),
            ));
        }
    }
    Ok(())
}

fn workspace_event_establishes_session_attachment(kind: WorkEventKind) -> bool {
    matches!(
        kind,
        WorkEventKind::Start | WorkEventKind::Claim | WorkEventKind::Resume | WorkEventKind::Split
    )
}

/// Whether a `workspace.update` should append its Work event to the git-tracked
/// `events.jsonl` (Issue #3278).
///
/// The tracked log is the append-only, git-committed Work core. Once a Work has
/// settled — its execution completed and the worktree committed / merged —
/// coordination-only updates must stop appending so a post-merge stale reminder
/// cannot re-dirty a clean worktree. Under [`TrackedWorkEventPolicy::SkipTracked`]
/// the machine-local projection and work-items still update, so the Board and
/// titlebar stay live; only the tracked file is left untouched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackedWorkEventPolicy {
    /// Append the Work event to the tracked `events.jsonl` (active work).
    Persist,
    /// Skip the tracked append; still update machine-local projection state.
    SkipTracked,
}

pub fn update_workspace_projection_with_journal(
    repo_path: &Path,
    update: WorkspaceProjectionUpdate,
) -> Result<WorkspaceJournalEntry> {
    update_workspace_projection_with_journal_for_work_event_root(
        repo_path,
        repo_path,
        update,
        TrackedWorkEventPolicy::Persist,
    )
}

pub fn update_workspace_projection_with_journal_for_work_event_root(
    project_state_root: &Path,
    work_event_root: &Path,
    update: WorkspaceProjectionUpdate,
    tracked_event_policy: TrackedWorkEventPolicy,
) -> Result<WorkspaceJournalEntry> {
    let current_path = gwt_workspace_projection_path_for_repo_path(project_state_root);
    ensure_supported_workspace_layout(&current_path)?;
    let journal_path = gwt_workspace_journal_path_for_repo_path(project_state_root);
    let work_items_path = gwt_workspace_work_items_path_for_repo_path(project_state_root);
    // SkipTracked leaves the git-tracked events.jsonl completely untouched — it
    // does not even run the legacy→repo-local migration, so a settled worktree
    // stays byte-for-byte clean.
    let events_path = match tracked_event_policy {
        TrackedWorkEventPolicy::Persist => Some(repo_local_work_event_store_dir_with_migration(
            work_event_root,
        )?),
        TrackedWorkEventPolicy::SkipTracked => None,
    };
    with_workspace_current_and_work_items_lock(&current_path, &work_items_path, || {
        let current_precondition = workspace_state_file_fingerprint(&current_path)?;
        let work_items_precondition = workspace_state_file_fingerprint(&work_items_path)?;

        let mut projection =
            load_or_default_workspace_projection_from_path(&current_path, project_state_root)?;
        projection.project_root = project_state_root.to_path_buf();
        let mut work_items = load_or_synthesize_workspace_work_items_from_paths(
            &work_items_path,
            &current_path,
            &journal_path,
            project_state_root,
        )?;
        let entry = projection.apply_update(update, UtcTimestamp::now());
        let event =
            workspace_work_event_from_journal_entry_for_root(&projection, &entry, work_event_root);
        if work_items.apply_event(event.clone()) == WorkEventApplyOutcome::RejectedSessionConflict {
            return Err(GwtError::Other(format!(
                "workspace journal event rejected Session conflict for Work {}",
                event.work_item_id
            )));
        }

        // The event is always applied to the machine-local work-items above;
        // `events_path`/`events` govern only the git-tracked append, which is
        // omitted for a settled worktree (SkipTracked → events_path is None).
        let events = match &events_path {
            Some(_) => vec![event],
            None => Vec::new(),
        };
        let transaction = PendingWorkspaceStateTransaction {
            work_items_delta: None,
            version: workspace_state_transaction_version_for_events_path(events_path.as_deref()),
            transaction_id: Some(Uuid::new_v4().to_string()),
            current_path: current_path.clone(),
            work_items_path: work_items_path.clone(),
            current_precondition: Some(current_precondition),
            work_items_precondition: Some(work_items_precondition),
            projection,
            work_items: Some(work_items),
            events_path: events_path.clone(),
            events,
            journal_path: Some(journal_path.clone()),
            journal_entries: vec![entry.clone()],
            external_commit: None,
        };
        persist_workspace_state_transaction_locked(&current_path, &transaction)?;
        Ok(entry)
    })
}

/// Immutable identity selected by the Session-bound Work resolver before a
/// sparse mutation enters the project transaction.
///
/// The transaction treats every field as a precondition. Mutable request
/// values live in [`WorkspaceProjectionUpdate`]; callers cannot replace the
/// Work, Session, branch, worktree, or event root through that payload.
#[derive(Clone, PartialEq, Eq)]
pub struct SessionBoundWorkspaceMutationTarget {
    pub project_state_root: PathBuf,
    pub work_event_root: PathBuf,
    pub session_id: String,
    pub branch_identity: String,
    pub worktree_identity: PathBuf,
    pub work_id: String,
    /// The durable Work owner the resolver matched, or `None` for a Work that
    /// deliberately has none (SPEC-3431 FR-042's resident PM coordination
    /// projection). This field is a resolved precondition, never a matcher:
    /// the resolving layer has already compared it against the stored Work.
    pub owner: Option<String>,
    pub agent_id: String,
}

/// Host-authenticated Session/runtime identity used for terminalization.
///
/// Unlike [`SessionBoundWorkspaceMutationTarget`], this target intentionally
/// carries no Work id. The latest assignment is resolved only after the
/// current/WorkItems dual lock is held, so authenticated callers cannot close
/// a Work selected before a concurrent reassignment.
#[derive(Clone, PartialEq, Eq)]
pub struct SessionBoundWorkspaceTerminalTarget {
    pub project_state_root: PathBuf,
    pub work_event_root: PathBuf,
    pub session_id: String,
    pub branch_identity: String,
    pub worktree_identity: PathBuf,
    /// See [`SessionBoundWorkspaceMutationTarget::owner`].
    pub owner: Option<String>,
    pub agent_id: String,
}

impl std::fmt::Debug for SessionBoundWorkspaceTerminalTarget {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SessionBoundWorkspaceTerminalTarget")
            .field("project_state_root", &"<redacted>")
            .field("work_event_root", &"<redacted>")
            .field("session_id", &"<redacted>")
            .field("branch_identity", &"<redacted>")
            .field("worktree_identity", &"<redacted>")
            .finish()
    }
}

impl std::fmt::Debug for SessionBoundWorkspaceMutationTarget {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SessionBoundWorkspaceMutationTarget")
            .field("project_state_root", &"<redacted>")
            .field("work_event_root", &"<redacted>")
            .field("session_id", &"<redacted>")
            .field("branch_identity", &"<redacted>")
            .field("worktree_identity", &"<redacted>")
            .field("work_id", &"<redacted>")
            .finish()
    }
}

/// Apply one sparse Session-bound Work update under the same lock and
/// recovery transaction as current projection, WorkItems, tracked event, and
/// journal persistence.
///
/// `revalidate` runs after both project locks are held and after the persisted
/// assignment/Work/container preconditions have been reloaded. The gwt layer
/// uses it to reload the Session ledger and runtime binding; core-only callers
/// can validate any additional authority source without moving that authority
/// into the request payload. `before_persist` runs after the complete update
/// has been constructed and validated in memory, but before any transaction
/// marker, journal, event, or projection is written. Callers use that narrow
/// boundary for write-ahead obligations that must exist before Work mutation.
pub fn update_workspace_projection_with_journal_for_resolved_work_target(
    target: &SessionBoundWorkspaceMutationTarget,
    update: WorkspaceProjectionUpdate,
    tracked_event_policy: TrackedWorkEventPolicy,
    revalidate: impl FnOnce(&WorkspaceProjection, &WorkItemsProjection) -> Result<()>,
    before_persist: impl FnOnce(&mut WorkEvent, &mut WorkspaceJournalEntry) -> Result<()>,
) -> Result<WorkspaceJournalEntry> {
    update_workspace_projection_with_journal_for_resolved_work_target_with_provenance(
        target,
        update,
        tracked_event_policy,
        None,
        revalidate,
        before_persist,
    )
}

/// Attach trusted close provenance before the transaction is staged, preserving
/// the pre-persist callback's restriction to recovered event/journal identities.
pub fn update_workspace_projection_with_journal_for_resolved_work_target_with_provenance(
    target: &SessionBoundWorkspaceMutationTarget,
    update: WorkspaceProjectionUpdate,
    tracked_event_policy: TrackedWorkEventPolicy,
    provenance: Option<WorkTerminalProvenance>,
    revalidate: impl FnOnce(&WorkspaceProjection, &WorkItemsProjection) -> Result<()>,
    before_persist: impl FnOnce(&mut WorkEvent, &mut WorkspaceJournalEntry) -> Result<()>,
) -> Result<WorkspaceJournalEntry> {
    validate_session_bound_target_shape(target, &update)?;

    let current_path = gwt_workspace_projection_path_for_repo_path(&target.project_state_root);
    let journal_path = gwt_workspace_journal_path_for_repo_path(&target.project_state_root);
    let work_items_path = gwt_workspace_work_items_path_for_repo_path(&target.project_state_root);
    let events_path = match tracked_event_policy {
        TrackedWorkEventPolicy::Persist => {
            Some(gwt_repo_local_work_events_dir(&target.work_event_root))
        }
        TrackedWorkEventPolicy::SkipTracked => None,
    };
    if let Some(events_dir) = events_path.as_deref() {
        // The Session-bound pre-persist hook may reserve a terminal delivery
        // identity outside this transaction. Reject an unsafe managed store
        // before that reservation or any recovery marker can be published.
        validate_workspace_work_event_store_path(events_dir)?;
    }
    if tracked_event_policy == TrackedWorkEventPolicy::Persist
        && update.status_category == Some(WorkspaceStatusCategory::Done)
    {
        // The external obligation must not be reserved for an unsafe home
        // close stream that this transaction will also have to publish.
        validate_workspace_local_close_path(
            &work_items_path.with_file_name("work-events-closed.jsonl"),
        )?;
    }

    // This strict entry point never synthesizes or migrates authority state.
    // Target resolution already proved each surface; disappearance between
    // resolution and lock acquisition is a conflict, not a fallback signal.
    for (path, label) in [
        (&current_path, "current projection"),
        (&work_items_path, "WorkItems projection"),
    ] {
        match path.try_exists() {
            Ok(true) => {}
            Ok(false) => {
                return Err(GwtError::Other(format!(
                    "Session-bound workspace transaction requires an existing {label}"
                )))
            }
            Err(_) => {
                return Err(GwtError::Other(format!(
                    "Session-bound workspace transaction could not verify the {label}"
                )))
            }
        }
    }
    with_workspace_current_and_work_items_lock(&current_path, &work_items_path, || {
        let current_precondition = workspace_state_file_fingerprint(&current_path)?;
        let work_items_precondition = workspace_state_file_fingerprint(&work_items_path)?;
        let mut projection =
            load_workspace_projection_from_path(&current_path)?.ok_or_else(|| {
                GwtError::Other(
                    "Session-bound workspace transaction lost its current projection".to_string(),
                )
            })?;
        let mut work_items =
            load_workspace_work_items_from_path(&work_items_path)?.ok_or_else(|| {
                GwtError::Other(
                    "Session-bound workspace transaction lost its WorkItems projection".to_string(),
                )
            })?;

        let locked = validate_session_bound_target_locked(
            &projection,
            &work_items,
            target,
            update.owner.as_deref(),
            false,
        )?;
        revalidate(&projection, &work_items)?;
        // The revalidation may judge the Session assignment from the snapshot
        // above instead of reading current.json again. A writer that bypassed
        // the Work locks since then must stop the commit here, before the
        // pre-persist hook reserves anything.
        if !workspace_state_snapshot_matches_precondition(
            &current_path,
            Some(&current_precondition),
        )? {
            return Err(GwtError::Other(
                "Session-bound workspace current assignment changed before commit".to_string(),
            ));
        }

        let updated_at = UtcTimestamp::now();
        let mut entry = apply_sparse_update_to_locked_projection(
            &mut projection,
            target,
            &update,
            locked.target_owner.clone(),
            updated_at,
        );
        let mut event = session_bound_work_event(
            &projection,
            target,
            &update,
            locked.target_owner,
            locked.execution_container,
            updated_at,
        );
        if matches!(event.kind, WorkEventKind::Done | WorkEventKind::Discard) {
            if let Some(provenance) = provenance {
                provenance.apply_to(&mut event);
            }
        }
        let event_before_identity_recovery = event.clone();
        let entry_before_identity_recovery = entry.clone();
        before_persist(&mut event, &mut entry)?;
        let mut event_without_recovered_id = event.clone();
        event_without_recovered_id.id = event_before_identity_recovery.id.clone();
        let mut entry_without_recovered_id = entry.clone();
        entry_without_recovered_id.id = entry_before_identity_recovery.id.clone();
        if event_without_recovered_id != event_before_identity_recovery
            || entry_without_recovered_id != entry_before_identity_recovery
        {
            return Err(GwtError::Other(
                "Session-bound workspace pre-persist recovery may only replace event and journal ids"
                    .to_string(),
            ));
        }
        if work_items.apply_event(event.clone()) == WorkEventApplyOutcome::RejectedSessionConflict {
            return Err(GwtError::Other(
                "Session-bound workspace transaction rejected a conflicting Session attachment"
                    .to_string(),
            ));
        }
        let events = events_path.as_ref().map_or_else(Vec::new, |_| vec![event]);
        // The legacy journal has no Work identity: synthesis attributes every
        // entry to the shared current projection. A foreign target is already
        // durable in works.json and its Work event, so journaling it here would
        // replay that foreign status onto current if works.json were lost.
        let legacy_journal_entries = if projection.id == target.work_id {
            vec![entry.clone()]
        } else {
            Vec::new()
        };
        let transaction = PendingWorkspaceStateTransaction {
            work_items_delta: None,
            version: workspace_state_transaction_version_for_events_path(events_path.as_deref()),
            transaction_id: Some(Uuid::new_v4().to_string()),
            current_path: current_path.clone(),
            work_items_path: work_items_path.clone(),
            current_precondition: Some(current_precondition),
            work_items_precondition: Some(work_items_precondition),
            projection,
            work_items: Some(work_items),
            events_path: events_path.clone(),
            events,
            journal_path: (!legacy_journal_entries.is_empty()).then_some(journal_path.clone()),
            journal_entries: legacy_journal_entries,
            external_commit: None,
        };
        persist_workspace_state_transaction_locked(&current_path, &transaction)?;
        Ok(entry)
    })
}

/// Emit one Done/Discarded close event for a previously resolved
/// Session-bound Work while preserving the same authority boundary as sparse
/// workspace updates.
///
/// The target assignment and execution container are reloaded under the
/// current/WorkItems dual lock. `revalidate` then lets the caller reload
/// authority that lives outside core (the Host Session ledger and runtime
/// binding) before any close event is persisted. Retries against an already
/// terminal target are allowed so the caller receives an explicit
/// [`WorkspaceTerminalEventOutcome`] without appending another event.
pub fn emit_workspace_terminal_event_for_resolved_work_target(
    target: &SessionBoundWorkspaceTerminalTarget,
    close_kind: WorkCloseKind,
    updated_at: UtcTimestamp,
    revalidate: impl FnOnce(&WorkspaceProjection, &WorkItemsProjection) -> Result<()>,
) -> Result<WorkspaceTerminalEventOutcome> {
    emit_workspace_terminal_event_for_resolved_work_target_inner(
        target,
        close_kind,
        updated_at,
        WorkspaceTerminalTargetSelection::LatestAssigned,
        None,
        revalidate,
    )
}

/// Session-bound close with nonsecret authority evidence stored on its event.
pub fn emit_workspace_terminal_event_for_resolved_work_target_with_provenance(
    target: &SessionBoundWorkspaceTerminalTarget,
    close_kind: WorkCloseKind,
    updated_at: UtcTimestamp,
    provenance: WorkTerminalProvenance,
    revalidate: impl FnOnce(&WorkspaceProjection, &WorkItemsProjection) -> Result<()>,
) -> Result<WorkspaceTerminalEventOutcome> {
    emit_workspace_terminal_event_for_resolved_work_target_inner(
        target,
        close_kind,
        updated_at,
        WorkspaceTerminalTargetSelection::LatestAssigned,
        Some(provenance),
        revalidate,
    )
}

/// Hold the assignment/Work locks while confirming one exact Done Work and
/// running unrelated bookkeeping. Unlike terminalization ConfirmOnly, this
/// never recovers, quarantines, publishes, or repairs Workspace state.
pub fn with_exact_workspace_done_read_only<T>(
    target: &SessionBoundWorkspaceTerminalTarget,
    expected_work_id: &str,
    operation: impl FnOnce() -> T,
) -> Result<T> {
    validate_session_bound_target_identity_shape(target)?;
    if expected_work_id.trim().is_empty()
        || session_bound_owner_is_blank(target.owner.as_deref())
        || target.agent_id.trim().is_empty()
    {
        return Err(GwtError::Other(
            "exact Done confirmation requires complete Work authority".into(),
        ));
    }
    let current_path = gwt_workspace_projection_path_for_repo_path(&target.project_state_root);
    let works_path = gwt_workspace_work_items_path_for_repo_path(&target.project_state_root);
    let lock_targets = vec![
        current_path.with_file_name("works.json"),
        works_path.clone(),
    ];
    with_workspace_work_items_locks(&lock_targets, || {
        let mut markers = vec![
            pending_workspace_state_transaction_path(&current_path),
            pending_workspace_state_transaction_path_for_work_items(&works_path),
        ];
        markers.extend(discover_pending_workspace_state_transaction_coordinators(
            &lock_targets,
        )?);
        for marker in markers {
            if marker.try_exists()? {
                return Err(GwtError::Other("exact Done confirmation refuses a pending Workspace transaction; resolve it through canonical Workspace recovery before retrying".into()));
            }
        }
        let projection = load_workspace_projection_from_path(&current_path)?.ok_or_else(|| {
            GwtError::Other("exact Done confirmation requires the current assignment".into())
        })?;
        let works = load_workspace_work_items_from_path(&works_path)?.ok_or_else(|| {
            GwtError::Other("exact Done confirmation requires canonical WorkItems".into())
        })?;
        if projection
            .agents
            .iter()
            .filter(|agent| agent.session_id == target.session_id)
            .count()
            != 1
        {
            return Err(GwtError::Other("exact Done Work Session assignment became ambiguous; inspect execution.status for available recoveries".into()));
        }
        if !matches!(resolve_session_bound_terminal_target_locked(
            &projection, &works, target, Some(expected_work_id),
        )?, LockedSessionBoundTerminalTarget::Existing(id) if id == expected_work_id)
        {
            return Err(GwtError::Other(
                "exact Done Work assignment changed before confirmation".into(),
            ));
        }
        let item = works
            .work_items
            .iter()
            .find(|work| work.id == expected_work_id)
            .ok_or_else(|| GwtError::Other("exact Done Work is missing".into()))?;
        if item.status_category != WorkspaceStatusCategory::Done || item.discarded {
            return Err(GwtError::Other(
                "exact Work is not unambiguously Done".into(),
            ));
        }
        validate_exact_work_machine_local_close_events_read_only(
            item,
            &works_path,
            &gwt_workspace_work_events_closed_path_for_repo_path(&target.project_state_root),
        )?;
        Ok(operation())
    })
}

/// Whether an exact-Work compatibility continuation may create the requested
/// terminal event or may only confirm an already-terminal canonical Work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExactWorkspaceTerminalPolicy {
    EmitIfNeeded,
    ConfirmOnly,
}

/// Terminalize one pre-snapshotted Work while retaining the normal Host path's
/// lock-time assignment resolution. This is reserved for rolling Host
/// compatibility after a schema-valid no-write bridge outcome.
pub fn emit_workspace_terminal_event_for_exact_resolved_work_target(
    target: &SessionBoundWorkspaceTerminalTarget,
    expected_work_id: &str,
    close_kind: WorkCloseKind,
    policy: ExactWorkspaceTerminalPolicy,
    updated_at: UtcTimestamp,
    revalidate: impl FnOnce(&WorkspaceProjection, &WorkItemsProjection) -> Result<()>,
) -> Result<WorkspaceTerminalEventOutcome> {
    if expected_work_id.trim().is_empty() {
        return Err(GwtError::Other(
            "exact Work terminalization received an empty Work id".to_string(),
        ));
    }
    emit_workspace_terminal_event_for_resolved_work_target_inner(
        target,
        close_kind,
        updated_at,
        WorkspaceTerminalTargetSelection::Exact {
            work_id: expected_work_id,
            policy,
        },
        None,
        revalidate,
    )
}

/// Exact-Work variant retaining provenance on the original accepted close.
pub fn emit_workspace_terminal_event_for_exact_resolved_work_target_with_provenance(
    target: &SessionBoundWorkspaceTerminalTarget,
    expected_work_id: &str,
    close_kind: WorkCloseKind,
    policy: ExactWorkspaceTerminalPolicy,
    updated_at: UtcTimestamp,
    provenance: WorkTerminalProvenance,
    revalidate: impl FnOnce(&WorkspaceProjection, &WorkItemsProjection) -> Result<()>,
) -> Result<WorkspaceTerminalEventOutcome> {
    if expected_work_id.trim().is_empty() {
        return Err(GwtError::Other(
            "exact Work terminalization received an empty Work id".to_string(),
        ));
    }
    emit_workspace_terminal_event_for_resolved_work_target_inner(
        target,
        close_kind,
        updated_at,
        WorkspaceTerminalTargetSelection::Exact {
            work_id: expected_work_id,
            policy,
        },
        Some(provenance),
        revalidate,
    )
}

#[derive(Debug, Clone, Copy)]
enum WorkspaceTerminalTargetSelection<'a> {
    LatestAssigned,
    Exact {
        work_id: &'a str,
        policy: ExactWorkspaceTerminalPolicy,
    },
}

fn emit_workspace_terminal_event_for_resolved_work_target_inner(
    target: &SessionBoundWorkspaceTerminalTarget,
    close_kind: WorkCloseKind,
    updated_at: UtcTimestamp,
    selection: WorkspaceTerminalTargetSelection<'_>,
    provenance: Option<WorkTerminalProvenance>,
    revalidate: impl FnOnce(&WorkspaceProjection, &WorkItemsProjection) -> Result<()>,
) -> Result<WorkspaceTerminalEventOutcome> {
    validate_session_bound_target_identity_shape(target)?;
    if session_bound_owner_is_blank(target.owner.as_deref()) || target.agent_id.trim().is_empty() {
        return Err(GwtError::Other(
            "Session-bound Work terminalization received incomplete Work authority".to_string(),
        ));
    }

    let current_path = gwt_workspace_projection_path_for_repo_path(&target.project_state_root);
    let work_items_path = gwt_workspace_work_items_path_for_repo_path(&target.project_state_root);
    let events_path =
        gwt_workspace_work_events_closed_path_for_repo_path(&target.project_state_root);
    for (path, label) in [
        (&current_path, "current projection"),
        (&work_items_path, "WorkItems projection"),
    ] {
        match path.try_exists() {
            Ok(true) => {}
            Ok(false) => {
                return Err(GwtError::Other(format!(
                    "Session-bound Work terminalization requires an existing {label}"
                )))
            }
            Err(_) => {
                return Err(GwtError::Other(format!(
                    "Session-bound Work terminalization could not verify the {label}"
                )))
            }
        }
    }

    with_workspace_current_and_work_items_lock(&current_path, &work_items_path, || {
        let projection = load_workspace_projection_from_path(&current_path)?.ok_or_else(|| {
            GwtError::Other(
                "Session-bound Work terminalization lost its current projection".to_string(),
            )
        })?;
        let work_items =
            load_workspace_work_items_from_path(&work_items_path)?.ok_or_else(|| {
                GwtError::Other(
                    "Session-bound Work terminalization lost its WorkItems projection".to_string(),
                )
            })?;
        let confirm_work_id = match selection {
            WorkspaceTerminalTargetSelection::Exact {
                work_id,
                policy: ExactWorkspaceTerminalPolicy::ConfirmOnly,
            } => Some(work_id),
            _ => None,
        };
        let locked = resolve_session_bound_terminal_target_locked(
            &projection,
            &work_items,
            target,
            confirm_work_id,
        )?;
        revalidate(&projection, &work_items)?;
        let (work_id, exact_policy) = match (locked, selection) {
            (
                LockedSessionBoundTerminalTarget::Existing(work_id),
                WorkspaceTerminalTargetSelection::Exact {
                    work_id: expected,
                    policy,
                },
            ) if work_id == expected => (work_id, Some(policy)),
            (
                LockedSessionBoundTerminalTarget::Existing(_),
                WorkspaceTerminalTargetSelection::Exact { .. },
            ) => {
                return Err(GwtError::Other(
                    "exact Work terminalization assignment changed before commit".to_string(),
                ))
            }
            (
                LockedSessionBoundTerminalTarget::AssignedWorkMissing(_)
                | LockedSessionBoundTerminalTarget::NoTarget,
                WorkspaceTerminalTargetSelection::Exact { .. },
            ) => {
                return Err(GwtError::Other(
                    "exact Work terminalization target disappeared before commit".to_string(),
                ))
            }
            (
                LockedSessionBoundTerminalTarget::Existing(work_id),
                WorkspaceTerminalTargetSelection::LatestAssigned,
            ) => (work_id, None),
            (
                LockedSessionBoundTerminalTarget::NoTarget,
                WorkspaceTerminalTargetSelection::LatestAssigned,
            ) => return Ok(WorkspaceTerminalEventOutcome::NoTarget),
            (
                LockedSessionBoundTerminalTarget::AssignedWorkMissing(work_id),
                WorkspaceTerminalTargetSelection::LatestAssigned,
            ) => return Ok(WorkspaceTerminalEventOutcome::AssignedWorkMissing(work_id)),
        };
        if exact_policy == Some(ExactWorkspaceTerminalPolicy::ConfirmOnly) {
            let item = work_items
                .work_items
                .iter()
                .find(|item| item.id == work_id)
                .ok_or_else(|| {
                    GwtError::Other(
                        "exact Work terminal confirmation lost its canonical Work".to_string(),
                    )
                })?;
            validate_exact_work_machine_local_close_events_read_only(
                item,
                &work_items_path,
                &events_path,
            )?;
            let requested_kind = match close_kind {
                WorkCloseKind::Done => WorkEventKind::Done,
                WorkCloseKind::Discarded => WorkEventKind::Discard,
            };
            return terminal_outcome_for_item(item, &requested_kind).map_or_else(
                || {
                    Err(GwtError::Other(
                        "exact Work terminal confirmation would require a new terminal event"
                            .to_string(),
                    ))
                },
                Ok,
            );
        }

        let mut event = match close_kind {
            WorkCloseKind::Done => {
                let mut event = WorkEvent::new(WorkEventKind::Done, &work_id, updated_at);
                event.status_category = Some(WorkspaceStatusCategory::Done);
                event
            }
            WorkCloseKind::Discarded => {
                WorkEvent::new(WorkEventKind::Discard, &work_id, updated_at)
            }
        };
        event.agent_session_id = Some(target.session_id.clone());
        if let Some(provenance) = provenance {
            provenance.apply_to(&mut event);
        }
        emit_workspace_terminal_event_outcome_locked(
            &work_items_path,
            &events_path,
            event,
            true,
            false,
        )
    })
}

enum LockedSessionBoundTerminalTarget {
    NoTarget,
    AssignedWorkMissing(String),
    Existing(String),
}

fn resolve_session_bound_terminal_target_locked(
    projection: &WorkspaceProjection,
    work_items: &WorkItemsProjection,
    target: &SessionBoundWorkspaceTerminalTarget,
    confirm_work_id: Option<&str>,
) -> Result<LockedSessionBoundTerminalTarget> {
    let Some(agent) = resolve_unambiguous_session_bound_agent(
        projection,
        &target.session_id,
        "Session-bound Work terminalization",
    )?
    else {
        return Ok(LockedSessionBoundTerminalTarget::NoTarget);
    };
    let assigned = agent.affiliation_status == WorkspaceAgentAffiliationStatus::Assigned;
    if !assigned && confirm_work_id.is_none() {
        return Ok(LockedSessionBoundTerminalTarget::NoTarget);
    }
    if agent.agent_id != target.agent_id {
        return Err(GwtError::Other(
            "Session-bound Work terminalization agent identity changed before commit".to_string(),
        ));
    }
    let work_id = if assigned {
        agent
            .workspace_id
            .as_deref()
            .filter(|work_id| !work_id.trim().is_empty())
    } else {
        if agent.workspace_id.is_some()
            || projection
                .agents
                .iter()
                .filter(|agent| agent.session_id == target.session_id)
                .count()
                != 1
        {
            return Err(GwtError::Other(
                "Session-bound Work terminal confirmation projection authority became ambiguous"
                    .to_string(),
            ));
        }
        confirm_work_id
    };
    let Some(work_id) = work_id else {
        return Ok(LockedSessionBoundTerminalTarget::NoTarget);
    };
    if canonical_session_bound_branch(agent.branch.as_deref().unwrap_or_default())
        != canonical_session_bound_branch(&target.branch_identity)
        || !session_bound_paths_match(
            agent.worktree_path.as_deref(),
            Some(target.worktree_identity.as_path()),
        )?
    {
        return Err(GwtError::Other(
            "Session-bound Work terminalization assignment container changed before commit"
                .to_string(),
        ));
    }

    let mut matches = work_items
        .work_items
        .iter()
        .filter(|item| item.id == work_id);
    let Some(item) = matches.next() else {
        return Ok(LockedSessionBoundTerminalTarget::AssignedWorkMissing(
            work_id.to_string(),
        ));
    };
    if matches.next().is_some() {
        return Err(GwtError::Other(
            "Session-bound Work terminalization target became ambiguous".to_string(),
        ));
    }
    if item.owner.as_deref() != target.owner.as_deref() {
        return Err(GwtError::Other(
            "Session-bound Work terminalization owner authority changed before commit".to_string(),
        ));
    }
    let session_refs = item
        .agents
        .iter()
        .filter(|agent| agent.session_id == target.session_id)
        .collect::<Vec<_>>();
    if session_refs.len() != 1
        || session_refs[0].agent_id.as_deref() != Some(target.agent_id.as_str())
    {
        return Err(GwtError::Other(
            "Session-bound Work terminalization agent identity changed or became ambiguous"
                .to_string(),
        ));
    }
    let mut matching_containers = 0;
    for container in &item.execution_containers {
        let branch_matches =
            canonical_session_bound_branch(container.branch.as_deref().unwrap_or_default())
                == canonical_session_bound_branch(&target.branch_identity);
        if branch_matches
            && session_bound_paths_match(
                container.worktree_path.as_deref(),
                Some(target.worktree_identity.as_path()),
            )?
        {
            matching_containers += 1;
        }
    }
    if matching_containers != 1 {
        return Err(GwtError::Other(
            "Session-bound Work terminalization target container changed or became ambiguous"
                .to_string(),
        ));
    }
    validate_session_bound_work_authority_uniqueness_ignoring_foreign_history(
        work_items,
        work_id,
        &target.session_id,
        &target.branch_identity,
        &target.worktree_identity,
        "Session-bound Work terminalization",
    )?;
    Ok(LockedSessionBoundTerminalTarget::Existing(
        work_id.to_string(),
    ))
}

struct LockedSessionBoundTarget {
    target_owner: Option<String>,
    execution_container: WorkspaceExecutionContainerRef,
}

fn validate_session_bound_target_shape(
    target: &SessionBoundWorkspaceMutationTarget,
    update: &WorkspaceProjectionUpdate,
) -> Result<()> {
    validate_session_bound_target_identity_shape(target)?;
    if target.work_id.trim().is_empty() {
        return Err(GwtError::Other(
            "Session-bound workspace transaction received an incomplete target".to_string(),
        ));
    }
    if session_bound_owner_is_blank(target.owner.as_deref()) || target.agent_id.trim().is_empty() {
        return Err(GwtError::Other(
            "Session-bound workspace transaction received incomplete Work authority".to_string(),
        ));
    }
    if update.agent_session_id.as_deref() != Some(target.session_id.as_str()) {
        return Err(GwtError::Other(
            "Session-bound workspace update Session does not match its resolved target".to_string(),
        ));
    }
    Ok(())
}

/// A resolved target may legitimately carry no owner (SPEC-3431 FR-042's
/// resident PM coordination Work), but an owner that is present and blank is
/// still an incomplete authority — it means the resolver produced a value it
/// could not name.
fn session_bound_owner_is_blank(owner: Option<&str>) -> bool {
    owner.is_some_and(|owner| owner.trim().is_empty())
}

fn validate_session_bound_target_identity_shape(
    target: &impl SessionBoundTargetIdentity,
) -> Result<()> {
    if target.session_id().trim().is_empty()
        || canonical_session_bound_branch(target.branch_identity()).is_empty()
        || target.project_state_root().as_os_str().is_empty()
        || target.work_event_root().as_os_str().is_empty()
        || target.worktree_identity().as_os_str().is_empty()
    {
        return Err(GwtError::Other(
            "Session-bound workspace transaction received an incomplete target".to_string(),
        ));
    }
    Ok(())
}

trait SessionBoundTargetIdentity {
    fn project_state_root(&self) -> &Path;
    fn work_event_root(&self) -> &Path;
    fn session_id(&self) -> &str;
    fn branch_identity(&self) -> &str;
    fn worktree_identity(&self) -> &Path;
}

impl SessionBoundTargetIdentity for SessionBoundWorkspaceMutationTarget {
    fn project_state_root(&self) -> &Path {
        &self.project_state_root
    }
    fn work_event_root(&self) -> &Path {
        &self.work_event_root
    }
    fn session_id(&self) -> &str {
        &self.session_id
    }
    fn branch_identity(&self) -> &str {
        &self.branch_identity
    }
    fn worktree_identity(&self) -> &Path {
        &self.worktree_identity
    }
}

impl SessionBoundTargetIdentity for SessionBoundWorkspaceTerminalTarget {
    fn project_state_root(&self) -> &Path {
        &self.project_state_root
    }
    fn work_event_root(&self) -> &Path {
        &self.work_event_root
    }
    fn session_id(&self) -> &str {
        &self.session_id
    }
    fn branch_identity(&self) -> &str {
        &self.branch_identity
    }
    fn worktree_identity(&self) -> &Path {
        &self.worktree_identity
    }
}

fn validate_session_bound_target_locked(
    projection: &WorkspaceProjection,
    work_items: &WorkItemsProjection,
    target: &SessionBoundWorkspaceMutationTarget,
    owner_claim: Option<&str>,
    allow_terminal: bool,
) -> Result<LockedSessionBoundTarget> {
    let agent = resolve_unambiguous_session_bound_agent(
        projection,
        &target.session_id,
        "Session-bound workspace",
    )?
    .filter(|agent| {
        agent.affiliation_status == WorkspaceAgentAffiliationStatus::Assigned
            && agent.workspace_id.as_deref() == Some(target.work_id.as_str())
    })
    .ok_or_else(|| {
        GwtError::Other("Session-bound workspace assignment changed before commit".to_string())
    })?;
    if agent.agent_id != target.agent_id {
        return Err(GwtError::Other(
            "Session-bound workspace agent identity changed before commit".to_string(),
        ));
    }
    if canonical_session_bound_branch(agent.branch.as_deref().unwrap_or_default())
        != canonical_session_bound_branch(&target.branch_identity)
        || !session_bound_paths_match(
            agent.worktree_path.as_deref(),
            Some(target.worktree_identity.as_path()),
        )?
    {
        return Err(GwtError::Other(
            "Session-bound workspace assignment container changed before commit".to_string(),
        ));
    }

    let mut matches = work_items
        .work_items
        .iter()
        .filter(|item| item.id == target.work_id);
    let item = matches.next().ok_or_else(|| {
        GwtError::Other("Session-bound workspace target disappeared before commit".to_string())
    })?;
    if matches.next().is_some() || (item.is_terminal() && !allow_terminal) {
        return Err(GwtError::Other(
            "Session-bound workspace target is ambiguous or terminal".to_string(),
        ));
    }
    if item.owner.as_deref() != target.owner.as_deref() {
        return Err(GwtError::Other(
            "Session-bound workspace owner authority changed before commit".to_string(),
        ));
    }
    let session_refs = item
        .agents
        .iter()
        .filter(|agent| agent.session_id == target.session_id)
        .collect::<Vec<_>>();
    if session_refs.len() != 1
        || session_refs[0].agent_id.as_deref() != Some(target.agent_id.as_str())
    {
        return Err(GwtError::Other(
            "Session-bound workspace agent identity changed or became ambiguous".to_string(),
        ));
    }

    let mut execution_container = None;
    for container in &item.execution_containers {
        let branch_matches =
            canonical_session_bound_branch(container.branch.as_deref().unwrap_or_default())
                == canonical_session_bound_branch(&target.branch_identity);
        if branch_matches
            && session_bound_paths_match(
                container.worktree_path.as_deref(),
                Some(target.worktree_identity.as_path()),
            )?
        {
            if execution_container.is_some() {
                return Err(GwtError::Other(
                    "Session-bound workspace target container became ambiguous".to_string(),
                ));
            }
            execution_container = Some(container.clone());
        }
    }
    let mut execution_container = execution_container.ok_or_else(|| {
        GwtError::Other(
            "Session-bound workspace target container changed before commit".to_string(),
        )
    })?;

    // Shared current may belong to another Work. Only its exact container
    // can supply PR details that have not reached the Work event stream yet.
    if let Some(current) = workspace_execution_container_from_projection(projection) {
        if canonical_session_bound_branch(current.branch.as_deref().unwrap_or_default())
            == canonical_session_bound_branch(&target.branch_identity)
            && session_bound_candidate_path_matches(
                current.worktree_path.as_deref(),
                &canonical_session_bound_path(&target.worktree_identity)?,
            )?
        {
            super::work_items::merge_workspace_pr_metadata(&mut execution_container, &current);
        }
    }

    validate_session_bound_work_authority_uniqueness_ignoring_foreign_history(
        work_items,
        &target.work_id,
        &target.session_id,
        &target.branch_identity,
        &target.worktree_identity,
        "Session-bound workspace",
    )?;

    let target_owner = item.owner.clone();
    validate_session_bound_owner_claim(owner_claim, target_owner.as_deref())?;

    Ok(LockedSessionBoundTarget {
        target_owner,
        execution_container,
    })
}

fn validate_session_bound_owner_claim(
    claimed_owner: Option<&str>,
    target_owner: Option<&str>,
) -> Result<()> {
    let Some(claimed_owner) = claimed_owner else {
        return Ok(());
    };
    let claimed_owner = claimed_owner.trim();
    if claimed_owner.is_empty() || Some(claimed_owner) != target_owner.map(str::trim) {
        return Err(GwtError::Other(
            "Session-bound workspace owner claim conflicts with the target Work".to_string(),
        ));
    }
    Ok(())
}

/// Compare two persisted Session-bound paths.
///
/// A Work item routinely records execution containers created on another host,
/// and those paths do not resolve here. Such a path cannot be this Session's
/// container, so it compares unequal rather than failing the whole transaction:
/// treating it as an I/O failure aborted every `workspace.update` for the Work
/// and reached the agent as a permanent `transaction_conflict` (#4443). Every
/// other I/O failure stays fail-closed, and two paths that are textually the
/// same still match even when neither resolves.
fn session_bound_paths_match(left: Option<&Path>, right: Option<&Path>) -> Result<bool> {
    let (Some(left), Some(right)) = (left, right) else {
        return Ok(false);
    };
    match (
        resolved_session_bound_path(left)?,
        resolved_session_bound_path(right)?,
    ) {
        (Some(left), Some(right)) => Ok(left == right),
        (None, None) => Ok(vanished_session_bound_path(left) == vanished_session_bound_path(right)),
        _ => Ok(left == right),
    }
}

/// A path that is gone, spelled from the real location of the deepest folder
/// above it that is still there. One worktree is recorded both as it was given
/// (through a link, or a Windows 8.3 name) and as it was resolved while it
/// existed, and only the folder above can tell that they are the same place.
fn vanished_session_bound_path(path: &Path) -> PathBuf {
    let mut gone = Vec::new();
    for folder in path.ancestors() {
        if let Ok(real) = fs::canonicalize(folder) {
            let mut real = crate::paths::normalize_windows_child_process_path(&real);
            real.extend(gone.iter().rev());
            return real;
        }
        let Some(name) = folder.file_name() else {
            break;
        };
        gone.push(name);
    }
    path.to_path_buf()
}

fn canonical_session_bound_path(path: &Path) -> Result<PathBuf> {
    fs::canonicalize(path)
        .map(|path| crate::paths::normalize_windows_child_process_path(&path))
        .map_err(|_| {
            GwtError::Other("Session-bound workspace path could not be canonicalized".to_string())
        })
}

/// Canonicalize a persisted path, reporting a path that does not exist as
/// unresolved instead of as a failure.
fn resolved_session_bound_path(path: &Path) -> Result<Option<PathBuf>> {
    match fs::canonicalize(path) {
        Ok(path) => Ok(Some(crate::paths::normalize_windows_child_process_path(
            &path,
        ))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(GwtError::Other(
            "Session-bound workspace path could not be canonicalized".to_string(),
        )),
    }
}

/// Compare persisted candidate state with an already-canonical authority.
/// A removed candidate cannot own current authority, while every other I/O
/// failure remains fail-closed.
fn session_bound_candidate_path_matches(
    candidate: Option<&Path>,
    canonical_authority: &Path,
) -> Result<bool> {
    let Some(candidate) = candidate else {
        return Ok(false);
    };
    match fs::canonicalize(candidate) {
        Ok(path) => {
            Ok(crate::paths::normalize_windows_child_process_path(&path) == canonical_authority)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(GwtError::Other(
            "Session-bound workspace path could not be canonicalized".to_string(),
        )),
    }
}

fn session_bound_optional_paths_match(left: Option<&Path>, right: Option<&Path>) -> Result<bool> {
    match (left, right) {
        (None, None) => Ok(true),
        (Some(left), Some(right)) => session_bound_paths_match(Some(left), Some(right)),
        _ => Ok(false),
    }
}

fn resolve_unambiguous_session_bound_agent<'a>(
    projection: &'a WorkspaceProjection,
    session_id: &str,
    context: &str,
) -> Result<Option<&'a WorkspaceAgentSummary>> {
    let Some(latest) = projection.latest_agent_for_session(session_id) else {
        return Ok(None);
    };
    for candidate in projection
        .agents
        .iter()
        .filter(|agent| agent.session_id == session_id)
    {
        if !session_bound_agent_authority_matches(candidate, latest)? {
            return Err(GwtError::Other(format!(
                "{context} projection authority became ambiguous for Session {session_id}"
            )));
        }
    }
    Ok(Some(latest))
}

/// Legacy projections may retain superseded rows for one Session. Migration
/// may use the latest authority generation, but tied latest rows must agree so
/// an ambiguous current generation can never authorize an event fold.
fn resolve_latest_session_bound_agent_authority<'a>(
    projection: &'a WorkspaceProjection,
    session_id: &str,
    context: &str,
) -> Result<Option<&'a WorkspaceAgentSummary>> {
    let Some(latest) = projection.latest_agent_for_session(session_id) else {
        return Ok(None);
    };
    for candidate in projection
        .agents
        .iter()
        .filter(|agent| agent.session_id == session_id && agent.updated_at == latest.updated_at)
    {
        if !session_bound_agent_authority_matches(candidate, latest)? {
            return Err(GwtError::Other(format!(
                "{context} projection authority became ambiguous for Session {session_id}"
            )));
        }
    }
    Ok(Some(latest))
}

fn session_bound_agent_authority_matches(
    candidate: &WorkspaceAgentSummary,
    expected: &WorkspaceAgentSummary,
) -> Result<bool> {
    Ok(candidate.agent_id == expected.agent_id
        && candidate.affiliation_status == expected.affiliation_status
        && candidate.workspace_id == expected.workspace_id
        && canonical_session_bound_branch(candidate.branch.as_deref().unwrap_or_default())
            == canonical_session_bound_branch(expected.branch.as_deref().unwrap_or_default())
        && session_bound_optional_paths_match(
            candidate.worktree_path.as_deref(),
            expected.worktree_path.as_deref(),
        )?)
}

fn validate_session_bound_work_authority_uniqueness(
    work_items: &WorkItemsProjection,
    target_work_id: &str,
    session_id: &str,
    branch_identity: &str,
    worktree_identity: &Path,
    context: &str,
) -> Result<()> {
    validate_session_bound_work_authority_uniqueness_inner(
        work_items,
        target_work_id,
        session_id,
        branch_identity,
        worktree_identity,
        context,
        false,
    )
}

/// Exact Session-bound mutations already proved their canonical Work before
/// entering the transaction. A terminal or paused foreign Work that merely
/// reuses the branch/worktree is audit history, not a competing authority.
/// Legacy/external reconciliation must keep using the strict wrapper above.
fn validate_session_bound_work_authority_uniqueness_ignoring_foreign_history(
    work_items: &WorkItemsProjection,
    target_work_id: &str,
    session_id: &str,
    branch_identity: &str,
    worktree_identity: &Path,
    context: &str,
) -> Result<()> {
    validate_session_bound_work_authority_uniqueness_inner(
        work_items,
        target_work_id,
        session_id,
        branch_identity,
        worktree_identity,
        context,
        true,
    )
}

fn validate_session_bound_work_authority_uniqueness_inner(
    work_items: &WorkItemsProjection,
    target_work_id: &str,
    session_id: &str,
    branch_identity: &str,
    worktree_identity: &Path,
    context: &str,
    ignore_foreign_history: bool,
) -> Result<()> {
    let canonical_worktree_identity = canonical_session_bound_path(worktree_identity)?;
    for other in work_items
        .work_items
        .iter()
        .filter(|item| item.id != target_work_id)
    {
        let contains_current_session = other
            .agents
            .iter()
            .any(|agent| agent.session_id == session_id);
        if ignore_foreign_history
            && !contains_current_session
            && (other.is_terminal() || other.status_category == WorkspaceStatusCategory::Idle)
        {
            continue;
        }
        if contains_current_session {
            return Err(GwtError::Other(format!(
                "{context} Session is attached to multiple Works"
            )));
        }
        for container in &other.execution_containers {
            let branch_matches =
                canonical_session_bound_branch(container.branch.as_deref().unwrap_or_default())
                    == canonical_session_bound_branch(branch_identity);
            if branch_matches
                && session_bound_candidate_path_matches(
                    container.worktree_path.as_deref(),
                    &canonical_worktree_identity,
                )?
            {
                return Err(GwtError::Other(format!(
                    "{context} execution container is attached to multiple Works"
                )));
            }
        }
    }
    Ok(())
}

fn canonical_session_bound_branch(branch: &str) -> String {
    let branch = branch.trim();
    let branch = branch.strip_prefix("refs/heads/").unwrap_or(branch);
    canonical_work_branch_identity(branch)
}

fn apply_sparse_update_to_locked_projection(
    projection: &mut WorkspaceProjection,
    target: &SessionBoundWorkspaceMutationTarget,
    update: &WorkspaceProjectionUpdate,
    target_owner: Option<String>,
    updated_at: UtcTimestamp,
) -> WorkspaceJournalEntry {
    if projection.id == target.work_id {
        let mut projection_update = update.clone();
        projection_update.owner = target_owner.clone();
        return projection.apply_update(projection_update, updated_at);
    }

    if let Some(agent) = projection.latest_agent_for_session_mut(&target.session_id) {
        let mut changed = false;
        if let Some(focus) = update
            .agent_current_focus
            .as_ref()
            .filter(|value| !value.trim().is_empty())
        {
            agent.current_focus = Some(focus.clone());
            changed = true;
        }
        if let Some(title) = update
            .agent_title_summary
            .as_ref()
            .filter(|value| !value.trim().is_empty())
        {
            agent.title_summary = Some(title.clone());
            changed = true;
        }
        if changed {
            agent.updated_at = updated_at;
            projection.updated_at = updated_at;
        }
    }

    WorkspaceJournalEntry {
        id: Uuid::new_v4().to_string(),
        project_root: target.project_state_root.clone(),
        title: update.title.clone(),
        status_category: update.status_category,
        status_text: update.status_text.clone(),
        owner: target_owner,
        next_action: update.next_action.clone(),
        summary: update.summary.clone(),
        progress_summary: update.progress_summary.clone(),
        agent_session_id: Some(target.session_id.clone()),
        agent_current_focus: update.agent_current_focus.clone(),
        agent_title_summary: update.agent_title_summary.clone(),
        updated_at,
    }
}

fn session_bound_work_event(
    projection: &WorkspaceProjection,
    target: &SessionBoundWorkspaceMutationTarget,
    update: &WorkspaceProjectionUpdate,
    target_owner: Option<String>,
    execution_container: WorkspaceExecutionContainerRef,
    updated_at: UtcTimestamp,
) -> WorkEvent {
    let kind = match update.status_category {
        Some(WorkspaceStatusCategory::Done) => WorkEventKind::Done,
        Some(WorkspaceStatusCategory::Blocked) => WorkEventKind::Blocked,
        _ => WorkEventKind::Update,
    };
    let mut event = WorkEvent::new(kind, &target.work_id, updated_at);
    event.title = update
        .title
        .clone()
        .or_else(|| update.agent_title_summary.clone());
    event.intent = update.agent_current_focus.clone();
    event.summary = update
        .summary
        .clone()
        .or_else(|| update.status_text.clone());
    event.progress_summary = update.progress_summary.clone();
    event.status_category = update.status_category;
    event.owner = target_owner;
    event.next_action = update.next_action.clone();
    event.agent_session_id = Some(target.session_id.clone());
    if let Some(agent) = projection.latest_agent_for_session(&target.session_id) {
        event.agent_id = (!agent.agent_id.trim().is_empty()).then(|| agent.agent_id.clone());
        event.display_name =
            (!agent.display_name.trim().is_empty()).then(|| agent.display_name.clone());
    }
    event.execution_container = Some(execution_container);
    event
}

pub fn mark_workspace_agent_stopped(
    repo_path: &Path,
    session_id: &str,
    window_id: Option<&str>,
) -> Result<bool> {
    let current_path = gwt_workspace_projection_path_for_repo_path(repo_path);
    mark_workspace_agent_stopped_at(
        &current_path,
        repo_path,
        session_id,
        window_id,
        UtcTimestamp::now(),
    )
}

pub fn load_workspace_projection_from_path(path: &Path) -> Result<Option<WorkspaceProjection>> {
    ensure_supported_workspace_layout(path)?;
    match fs::read(path) {
        Ok(bytes) => {
            let mut projection: WorkspaceProjection = serde_json::from_slice(&bytes)
                .map_err(|error| WorkspaceStateLoadError::json(path, error))?;
            migrate_workspace_to_work_terminology(&mut projection);
            Ok(Some(projection))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(WorkspaceStateLoadError::io(path, error).into()),
    }
}

fn migrate_workspace_to_work_terminology(projection: &mut WorkspaceProjection) {
    if projection.title == "Workspace" {
        projection.title = "Work".to_string();
    } else if projection.title.starts_with("Workspace ") {
        let suffix = &projection.title["Workspace ".len()..];
        projection.title = format!("Work {suffix}");
    } else if projection.title.ends_with(" workspace") {
        let prefix = &projection.title[..projection.title.len() - " workspace".len()];
        projection.title = format!("{prefix} work");
    }
}

pub fn load_workspace_work_items(repo_path: &Path) -> Result<Option<WorkItemsProjection>> {
    load_workspace_work_items_from_path(&gwt_workspace_work_items_path_for_repo_path(repo_path))
}

/// [`load_workspace_work_items`] for a reader that does not change the Works.
pub fn load_shared_workspace_work_items(
    repo_path: &Path,
) -> Result<Option<Arc<WorkItemsProjection>>> {
    load_shared_workspace_work_items_from_path(&gwt_workspace_work_items_path_for_repo_path(
        repo_path,
    ))
}

fn classify_json_decode_error(context: &'static str, error: serde_json::Error) -> GwtError {
    let kind = match error.classify() {
        serde_json::error::Category::Syntax | serde_json::error::Category::Eof => {
            JsonDecodeKind::Malformed
        }
        serde_json::error::Category::Data => JsonDecodeKind::IncompatibleSchema,
        serde_json::error::Category::Io => {
            return GwtError::Io(std::io::Error::new(
                error.io_error_kind().unwrap_or(std::io::ErrorKind::Other),
                error,
            ));
        }
    };
    GwtError::JsonDecode {
        context,
        kind,
        message: error.to_string(),
    }
}

fn read_workspace_work_items_bytes(path: &Path) -> Result<Option<Vec<u8>>> {
    ensure_supported_workspace_layout(path)?;
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(WorkspaceStateLoadError::io(path, error).into()),
    }
}

/// [`load_workspace_work_items_from_path`] for a reader that does not change
/// the Works: a host shares the projection it holds instead of copying it.
fn load_shared_workspace_work_items_from_path(
    path: &Path,
) -> Result<Option<Arc<WorkItemsProjection>>> {
    if works_overlay::reads_enabled() {
        let _io = io_profile::span(ProjectionIoPhase::Load);
        return works_overlay::shared_works(path);
    }
    Ok(load_workspace_work_items_from_path(path)?.map(Arc::new))
}

pub fn load_workspace_work_items_from_path(path: &Path) -> Result<Option<WorkItemsProjection>> {
    let _io = io_profile::span(ProjectionIoPhase::Load);
    if works_overlay::reads_enabled() {
        // Issue #8121: a host reuses the projection it already decoded.
        return Ok(
            works_overlay::logical_works(path)?.map(|works| works.projection.as_ref().clone())
        );
    }
    read_workspace_work_items_bytes(path)?
        .map(|bytes| decode_workspace_work_items(path, &bytes, &load_container_detachments(path)?))
        .transpose()
}

/// Admit a current-state notification without constructing its unused Work history
/// again. Both files are read on every notification and only successfully decoded
/// Works bytes can establish a reusable digest.
pub fn validate_watcher_work_items(repo_path: &Path) -> Result<()> {
    static ACCEPTED: Mutex<Option<[u8; 32]>> = Mutex::new(None);
    validate_watcher_work_items_from_path(
        &gwt_workspace_work_items_path_for_repo_path(repo_path),
        &ACCEPTED,
    )
}

fn validate_watcher_work_items_from_path(
    path: &Path,
    accepted: &Mutex<Option<[u8; 32]>>,
) -> Result<()> {
    if works_overlay::reads_enabled() {
        return works_overlay::ensure_readable(path);
    }
    let Some(bytes) = read_workspace_work_items_bytes(path)? else {
        return Ok(());
    };
    let detachments = load_container_detachments(path)?;
    let digest: [u8; 32] = Sha256::digest(&bytes).into();
    if *accepted
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        != Some(digest)
    {
        // The overlay is validated by every reader that folds it in.
        decode_workspace_work_items_with_overlay(path, &bytes, &detachments, None)?;
        *accepted
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(digest);
    }
    Ok(())
}

fn decode_workspace_work_items(
    path: &Path,
    bytes: &[u8],
    detachments: &ContainerDetachments,
) -> Result<WorkItemsProjection> {
    let overlay = works_overlay::read_overlay_bytes(path)?;
    decode_workspace_work_items_with_overlay(path, bytes, detachments, overlay.as_deref())
}

/// Decode `works.json` bytes and fold in the overlay records captured with
/// them (Issue #8121).
fn decode_workspace_work_items_with_overlay(
    path: &Path,
    bytes: &[u8],
    detachments: &ContainerDetachments,
    overlay: Option<&[u8]>,
) -> Result<WorkItemsProjection> {
    let mut items = strict_decode_work_items(path, bytes)?;
    works_overlay::apply_to_raw(path, bytes, overlay, &mut items)?;
    finish_decoded_work_items(&mut items, detachments);
    Ok(items)
}

fn strict_decode_work_items(path: &Path, bytes: &[u8]) -> Result<WorkItemsProjection> {
    let _io = io_profile::span(ProjectionIoPhase::Load);
    #[cfg(any(test, feature = "test-support"))]
    run_before_work_items_decode();
    #[cfg(debug_assertions)]
    mark_playwright_work_items_decode_started(path);
    serde_json::from_slice(bytes).map_err(|error| WorkspaceStateLoadError::json(path, error).into())
}

/// The read-time migrations every decoded projection goes through.
fn finish_decoded_work_items(items: &mut WorkItemsProjection, detachments: &ContainerDetachments) {
    for item in &mut items.work_items {
        if item.title == "Workspace" {
            item.title = "Work".to_string();
        } else if item.title.starts_with("Workspace ") {
            let suffix = &item.title["Workspace ".len()..];
            item.title = format!("Work {suffix}");
        } else if item.title.ends_with(" workspace") {
            let prefix = &item.title[..item.title.len() - " workspace".len()];
            item.title = format!("{prefix} work");
        }
    }
    items.refresh_derived_progress_summaries();
    remove_detached_containers(items, detachments);
    // Issue #4508: derive summaries before compaction freezes the replay base.
    items.compact_inline_events();
}

#[cfg(debug_assertions)]
fn mark_playwright_work_items_decode_started(path: &Path) {
    if crate::env::var("GWT_PLAYWRIGHT_ACTIVE_WORK_RENDEZVOUS").as_deref() != Ok("1") {
        return;
    }
    let directory = crate::paths::gwt_home().join("issue-3777-active-work-rendezvous");
    let Ok(requested_path) = fs::read_to_string(directory.join("work-items-path")) else {
        return;
    };
    let requested_path = PathBuf::from(requested_path.trim());
    let requested_path = fs::canonicalize(&requested_path).unwrap_or(requested_path);
    let actual_path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if requested_path != actual_path {
        return;
    }
    let _ = fs::write(directory.join("started"), b"started\n");
    let release_path = directory.join("release");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !release_path.is_file() {
        if std::time::Instant::now() >= deadline {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let _ = fs::write(directory.join("resumed"), b"resumed\n");
}

/// [`load_or_synthesize_workspace_work_items`] for a reader that does not
/// change the Works: a host shares the projection it holds instead of
/// copying the whole history (Issue #8121).
pub fn load_or_synthesize_shared_workspace_work_items(
    repo_path: &Path,
) -> Result<Arc<WorkItemsProjection>> {
    load_or_synthesize_workspace_work_items_profiled(repo_path).map(|(work_items, _, _)| work_items)
}

pub fn load_or_synthesize_workspace_work_items(repo_path: &Path) -> Result<WorkItemsProjection> {
    let current_path = gwt_workspace_projection_path_for_repo_path(repo_path);
    let journal_path = gwt_workspace_journal_path_for_repo_path(repo_path);
    let work_items_path = gwt_workspace_work_items_path_for_repo_path(repo_path);
    with_workspace_current_and_work_items_lock(&current_path, &work_items_path, || {
        load_or_synthesize_workspace_work_items_from_paths(
            &work_items_path,
            &current_path,
            &journal_path,
            repo_path,
        )
    })
}

fn load_or_synthesize_workspace_work_items_profiled(
    repo_path: &Path,
) -> Result<(
    Arc<WorkItemsProjection>,
    WorkItemsLoadProfile,
    Option<WorkItemsFileSignature>,
)> {
    let current_path = gwt_workspace_projection_path_for_repo_path(repo_path);
    let journal_path = gwt_workspace_journal_path_for_repo_path(repo_path);
    let work_items_path = gwt_workspace_work_items_path_for_repo_path(repo_path);
    let started = crate::operation_deadline::now();
    let (snapshot, lock_wait_micros, signature) =
        with_workspace_current_and_work_items_lock_profiled(
            &current_path,
            &work_items_path,
            |lock_wait_micros| {
                if works_overlay::reads_enabled() {
                    // Issue #8121: the host shares one decoded projection.
                    if let Some(snapshot) = works_overlay::snapshot(&work_items_path)? {
                        let signature = work_items_file_signature(&work_items_path);
                        return Ok((
                            WorkItemsReadSnapshot::Logical(snapshot),
                            lock_wait_micros,
                            signature,
                        ));
                    }
                }
                let snapshot = match fs::read(&work_items_path) {
                    Ok(bytes) => WorkItemsReadSnapshot::Persisted {
                        overlay: works_overlay::read_overlay_bytes(&work_items_path)?,
                        bytes,
                        detachments: load_container_detachments(&work_items_path)?,
                    },
                    Err(error) if error.kind() == ErrorKind::NotFound => {
                        WorkItemsReadSnapshot::Synthesized(
                            load_or_synthesize_workspace_work_items_from_paths(
                                &work_items_path,
                                &current_path,
                                &journal_path,
                                repo_path,
                            )?,
                        )
                    }
                    Err(error) => {
                        return Err(WorkspaceStateLoadError::io(&work_items_path, error).into())
                    }
                };
                // Bind both Works and repair state to the immutable snapshot while
                // locked. Decode/derive/compact after release so GUI reads do not
                // hold up workspace.ensure (#5313).
                let signature = work_items_file_signature(&work_items_path);
                Ok((snapshot, lock_wait_micros, signature))
            },
        )?;
    let projection = match snapshot {
        WorkItemsReadSnapshot::Persisted {
            bytes,
            detachments,
            overlay,
        } => Arc::new(decode_workspace_work_items_with_overlay(
            &work_items_path,
            &bytes,
            &detachments,
            overlay.as_deref(),
        )?),
        WorkItemsReadSnapshot::Logical(snapshot) => {
            works_overlay::resolve(&work_items_path, snapshot)?.projection
        }
        WorkItemsReadSnapshot::Synthesized(projection) => Arc::new(projection),
    };
    Ok((
        projection,
        WorkItemsLoadProfile {
            cache_hit: false,
            lock_wait_micros,
            parse_micros: (crate::operation_deadline::now()
                .saturating_duration_since(started)
                .as_micros() as u64)
                .saturating_sub(lock_wait_micros),
        },
        signature,
    ))
}

enum WorkItemsReadSnapshot {
    Persisted {
        bytes: Vec<u8>,
        detachments: ContainerDetachments,
        overlay: Option<Vec<u8>>,
    },
    Logical(works_overlay::LogicalWorksSnapshot),
    Synthesized(WorkItemsProjection),
}

/// Startup intake snapshots authoritative bytes briefly, then prepares outside
/// the lock. Missing files and empty files are deliberately distinct CAS inputs.
pub(crate) struct WorkItemsIntakeSnapshot {
    files: Vec<(PathBuf, Option<Vec<u8>>)>,
    /// Issue #8121: the overlay that extends the captured `works.json`.
    overlay: (PathBuf, Option<Vec<u8>>),
    has_local_path: bool,
}

impl WorkItemsIntakeSnapshot {
    /// A scoped repair never recovers lifecycle transactions or writes lock
    /// metadata while inspecting state. Publication later takes the plain
    /// writer lock and compares these exact bytes again.
    pub(crate) fn capture_for_container_repair(
        works_path: &Path,
        local_path: Option<&Path>,
    ) -> Result<Self> {
        let mut paths = vec![
            works_path.to_path_buf(),
            container_detachments_path(works_path),
        ];
        paths.extend(local_path.map(Path::to_path_buf));
        let proofs_path = workspace_close_projection_proofs_path(works_path);
        validate_workspace_local_close_path(&proofs_path)?;
        paths.push(proofs_path);
        let files = paths
            .into_iter()
            .map(|path| Ok((path.clone(), read_intake_snapshot_file(&path)?)))
            .collect::<Result<_>>()?;
        let overlay_path = works_overlay::overlay_path(works_path);
        let overlay = read_intake_snapshot_file(&overlay_path)?;
        let snapshot = Self {
            files,
            overlay: (overlay_path, overlay),
            has_local_path: local_path.is_some(),
        };
        snapshot.check_container_repair_snapshot()?;
        Ok(snapshot)
    }

    fn check_container_repair_snapshot(&self) -> Result<()> {
        let works_path = &self.files[0].0;
        let mut markers = discover_pending_workspace_state_transaction_coordinators(
            std::slice::from_ref(works_path),
        )?;
        markers.push(pending_workspace_state_transaction_path_for_work_items(
            works_path,
        ));
        for path in markers {
            if read_intake_snapshot_file(&path)?.is_some() {
                return Err(GwtError::Other(format!(
                    "Work container repair refused: pending workspace state transaction at {}; recover it before retrying",
                    path.display()
                )));
            }
        }
        for (path, expected) in self.captured_files() {
            if read_intake_snapshot_file(path)? != *expected {
                return Err(GwtError::WorkEventsIntakeSnapshotChanged);
            }
        }
        Ok(())
    }

    fn captured_files(&self) -> impl Iterator<Item = &(PathBuf, Option<Vec<u8>>)> {
        self.files.iter().chain(std::iter::once(&self.overlay))
    }

    pub(crate) fn commit_container_repair(
        &self,
        prepared: Option<&PreparedWorkItemsPublication>,
        dry_run: bool,
    ) -> Result<()> {
        if dry_run {
            return self.check_container_repair_snapshot();
        }
        self.commit_repair_with_preflight(prepared, || Ok(()))
    }

    /// The caller's authority check observes the same final locked snapshot
    /// that will be published. Unlike ordinary intake this never recovers a
    /// pending lifecycle transaction while repairing derived state.
    pub(crate) fn commit_repair_with_preflight(
        &self,
        prepared: Option<&PreparedWorkItemsPublication>,
        before_publication: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let works_path = &self.files[0].0;
        with_workspace_work_items_locks(std::slice::from_ref(works_path), || {
            self.check_container_repair_snapshot()?;
            before_publication()?;
            if let Some(prepared) = prepared {
                publish_work_items_with_close_proofs(works_path, prepared)?;
            }
            Ok(())
        })
    }

    pub(crate) fn capture(works_path: &Path, local_path: Option<&Path>) -> Result<Self> {
        with_workspace_work_items_lock(works_path, || {
            let mut paths = vec![
                works_path.to_path_buf(),
                container_detachments_path(works_path),
            ];
            paths.extend(local_path.map(Path::to_path_buf));
            let proofs_path = workspace_close_projection_proofs_path(works_path);
            validate_workspace_local_close_path(&proofs_path)?;
            paths.push(proofs_path);
            let files = paths
                .into_iter()
                .map(|path| {
                    let bytes = read_intake_snapshot_file(&path)?;
                    Ok((path, bytes))
                })
                .collect::<Result<_>>()?;
            let overlay_path = works_overlay::overlay_path(works_path);
            let overlay = read_intake_snapshot_file(&overlay_path)?;
            Ok(Self {
                files,
                overlay: (overlay_path, overlay),
                has_local_path: local_path.is_some(),
            })
        })
    }

    pub(crate) fn detachments(&self) -> Result<ContainerDetachments> {
        let (path, bytes) = &self.files[1];
        match bytes {
            Some(bytes) => serde_json::from_slice(bytes).map_err(|error| {
                GwtError::Other(format!("container detachments {}: {error}", path.display()))
            }),
            None => Ok(BTreeMap::new()),
        }
    }

    pub(crate) fn projection(&self) -> Result<Option<WorkItemsProjection>> {
        let detachments = self.detachments()?;
        let (path, bytes) = &self.files[0];
        bytes
            .as_ref()
            .map(|bytes| {
                decode_workspace_work_items_with_overlay(
                    path,
                    bytes,
                    &detachments,
                    self.overlay.1.as_deref(),
                )
            })
            .transpose()
    }

    /// Read the exact stored values for a scoped repair. Normal readers apply
    /// migrations and compaction, which must not rewrite unrelated Work rows.
    pub(crate) fn raw_projection(&self) -> Result<Option<WorkItemsProjection>> {
        let (path, bytes) = &self.files[0];
        bytes
            .as_ref()
            .map(|bytes| {
                let mut raw: WorkItemsProjection = serde_json::from_slice(bytes)
                    .map_err(|error| WorkspaceStateLoadError::json(path, error))?;
                works_overlay::apply_to_raw(path, bytes, self.overlay.1.as_deref(), &mut raw)?;
                Ok(raw)
            })
            .transpose()
    }

    pub(crate) fn local_content(&self) -> Result<Option<&str>> {
        if !self.has_local_path {
            return Ok(None);
        }
        self.files
            .get(2)
            .and_then(|(_, bytes)| bytes.as_ref())
            .map(|bytes| {
                std::str::from_utf8(bytes).map_err(|error| {
                    GwtError::Other(format!("work events local lifecycle is not UTF-8: {error}"))
                })
            })
            .transpose()
    }

    /// A size mismatch already rules out publication. Matching sizes still
    /// require the final byte comparison under the writer lock.
    pub(crate) fn input_length_changed(&self) -> bool {
        self.captured_files().any(|(path, captured)| {
            fs::metadata(path).is_ok_and(|current| {
                current.is_file()
                    && captured.as_ref().map(|bytes| bytes.len() as u64) != Some(current.len())
            })
        })
    }

    pub(crate) fn close_projection_needs_rebuild(
        &self,
        projection: &WorkItemsProjection,
        close_content: Option<&str>,
    ) -> Result<bool> {
        let Some(close_content) = close_content else {
            return Ok(false);
        };
        let previous = self.files[0].1.as_deref();
        let proofs = self.files.last().and_then(|(_, bytes)| bytes.as_deref());
        // A valid snapshot may intentionally omit a close rejected by the fold.
        // Only a missing or unusable snapshot calls for complete-source repair.
        if has_matching_close_projection_snapshot(previous, proofs) {
            return Ok(false);
        }
        has_compacted_machine_local_closes(projection, close_content)
    }

    pub(crate) fn apply_detachments(&self, projection: &mut WorkItemsProjection) -> Result<()> {
        remove_detached_containers(projection, &self.detachments()?);
        Ok(())
    }

    pub(crate) fn prepare(
        &self,
        projection: WorkItemsProjection,
    ) -> Result<PreparedWorkItemsPublication> {
        self.prepare_publication(projection, true, true)
    }

    pub(crate) fn prepare_rebuilt(
        &self,
        projection: WorkItemsProjection,
    ) -> Result<PreparedWorkItemsPublication> {
        self.prepare_publication(projection, false, true)
    }

    pub(crate) fn prepare_container_repair(
        &self,
        projection: WorkItemsProjection,
    ) -> Result<PreparedWorkItemsPublication> {
        // Scoped container repairs must preserve every unrelated stored row.
        self.prepare_publication(projection, true, false)
    }

    fn prepare_publication(
        &self,
        mut projection: WorkItemsProjection,
        inherit: bool,
        compact: bool,
    ) -> Result<PreparedWorkItemsPublication> {
        let _io = io_profile::span(ProjectionIoPhase::Save);
        if compact {
            self.apply_detachments(&mut projection)?;
        }
        let proofs = self.files.last().and_then(|(_, bytes)| bytes.as_deref());
        let replaced = self.files[0]
            .1
            .as_deref()
            .map(|previous| {
                let raw = ReplacedWorkItemsPublication::decode_projection(previous);
                ReplacedWorkItemsPublication::logical(
                    &self.files[0].0,
                    previous,
                    raw,
                    proofs,
                    self.overlay.1.as_deref(),
                )
            })
            .transpose()?;
        let (mut accepted, promotable) =
            projected_close_events_for_publication(&projection, replaced.as_ref(), inherit)?;
        let base_appends = plan_close_proof_base(&self.files[0].0, &mut accepted, promotable)?;
        if compact {
            projection.compact_inline_events();
        }
        let bytes = serde_json::to_vec_pretty(&projection)
            .map_err(|error| GwtError::Other(format!("workspace work items json: {error}")))?;
        prepare_work_items_publication(bytes, accepted, replaced, base_appends)
    }

    /// The caller strictly decoded the snapshot (or proved complete-source
    /// malformed recovery). Exact byte comparison protects that admission and
    /// concurrent writers without re-decoding/serializing under the lock.
    pub(crate) fn commit(&self, prepared: Option<&PreparedWorkItemsPublication>) -> Result<()> {
        let works_path = &self.files[0].0;
        with_workspace_work_items_lock(works_path, || {
            for (path, expected) in self.captured_files() {
                if read_intake_snapshot_file(path)? != *expected {
                    return Err(GwtError::WorkEventsIntakeSnapshotChanged);
                }
            }
            if let Some(prepared) = prepared {
                publish_work_items_with_close_proofs(works_path, prepared)?;
            }
            Ok(())
        })
    }
}

/// The Works an incremental fold starts from (Issue #8150). Unlike
/// [`WorkItemsIntakeSnapshot`] it holds no file bytes: a host shares the
/// projection it already decoded.
pub(crate) struct WorkItemsFoldBase {
    works_path: PathBuf,
    projection: Option<Arc<WorkItemsProjection>>,
    fingerprint: String,
    detachments: ContainerDetachments,
}

impl WorkItemsFoldBase {
    /// Every file that together stores the Works at `works_path`.
    pub(crate) fn files(works_path: &Path) -> [PathBuf; 4] {
        [
            works_path.to_path_buf(),
            works_overlay::overlay_path(works_path),
            workspace_close_projection_proofs_path(works_path),
            container_detachments_path(works_path),
        ]
    }

    /// Whether the stored Works are unreadable or their close proof is lost.
    /// Files this process already found healthy are not read again.
    pub(crate) fn needs_recovery(works_path: &Path, close_log: &Path) -> Result<bool> {
        type Stamp = [Option<(u64, std::time::SystemTime)>; 4];
        static HEALTHY: Mutex<BTreeMap<PathBuf, Stamp>> = Mutex::new(BTreeMap::new());
        let stamp = || {
            Self::files(works_path).map(|path| {
                let metadata = fs::metadata(path).ok()?;
                Some((metadata.len(), metadata.modified().ok()?))
            })
        };
        let healthy = || {
            HEALTHY
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        };
        let before = stamp();
        if healthy().get(works_path) == Some(&before) {
            return Ok(false);
        }
        match load_shared_workspace_work_items_from_path(works_path) {
            Ok(None) => return Ok(false),
            Ok(Some(_)) => {}
            Err(GwtError::WorkspaceStateLoad(error))
                if error.kind == crate::WorkspaceStateLoadErrorKind::Malformed =>
            {
                return Ok(true);
            }
            Err(error) => return Err(error),
        }
        if workspace_close_projection_needs_rebuild(works_path, close_log)? {
            return Ok(true);
        }
        if stamp() == before {
            healthy().insert(works_path.to_path_buf(), before);
        }
        Ok(false)
    }

    pub(crate) fn capture(works_path: &Path) -> Result<Self> {
        with_workspace_work_items_lock(works_path, || {
            Ok(Self {
                works_path: works_path.to_path_buf(),
                fingerprint: workspace_state_file_fingerprint(works_path)?,
                projection: load_shared_workspace_work_items_from_path(works_path)?,
                detachments: load_container_detachments(works_path)?,
            })
        })
    }

    pub(crate) fn projection(&self) -> Option<&WorkItemsProjection> {
        self.projection.as_deref()
    }

    /// Whether an explicit repair took this container off the Work.
    pub(crate) fn is_detached(
        &self,
        work: &str,
        container: &WorkspaceExecutionContainerRef,
    ) -> bool {
        self.detachments.get(work).is_some_and(|removed| {
            removed
                .iter()
                .any(|known| workspace_execution_container_same(known, container))
        })
    }

    pub(crate) fn remove_detached(&self, projection: &mut WorkItemsProjection) {
        remove_detached_containers(projection, &self.detachments);
    }

    /// Store `next` unless something moved since the capture. `false`: a
    /// concurrent writer won, and the fold must start from what it stored.
    pub(crate) fn publish(
        &self,
        next: &WorkItemsProjection,
        inputs_unchanged: impl FnOnce() -> Result<bool>,
    ) -> Result<bool> {
        with_workspace_work_items_lock(&self.works_path, || {
            if workspace_state_file_fingerprint(&self.works_path)? != self.fingerprint
                || load_container_detachments(&self.works_path)? != self.detachments
                || !inputs_unchanged()?
            {
                return Ok(false);
            }
            save_workspace_work_items_projection_to_path(&self.works_path, next)?;
            Ok(true)
        })
    }
}

fn read_intake_snapshot_file(path: &Path) -> Result<Option<Vec<u8>>> {
    let _io = io_profile::span(ProjectionIoPhase::Load);
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(WorkspaceStateLoadError::io(path, error).into()),
    }
}

pub fn load_or_synthesize_workspace_work_items_from_paths(
    work_items_path: &Path,
    current_path: &Path,
    journal_path: &Path,
    project_root: &Path,
) -> Result<WorkItemsProjection> {
    if let Some(projection) = load_workspace_work_items_from_path(work_items_path)? {
        return Ok(projection);
    }
    let mut projection = synthesize_workspace_work_items_from_legacy_paths(
        current_path,
        journal_path,
        project_root,
    )?;
    apply_workspace_container_detachments(work_items_path, &mut projection)?;
    Ok(projection)
}

/// SPEC-2359 (close-latency root fix, 2026-06-11): mtime+size-keyed cache in
/// front of [`load_or_synthesize_workspace_work_items`]. The home works.json
/// grows to megabytes (hundreds of Work items × thousands of events) and the
/// UI event loop rebuilds the Workspace projection on every broadcast-bearing
/// action; re-parsing the file each time stalls the queue. Shared callers keep
/// an `Arc` to the parsed projection instead. Synthesized fallbacks (works.json
/// absent) are never cached — they must observe legacy-file changes.
#[derive(Default)]
pub struct WorkItemsCache {
    entries: HashMap<PathBuf, CachedWorkItemsProjection>,
    /// Lifetime parse counter; tests assert the steady state stops parsing.
    pub parse_count: u64,
    /// Lifetime counter of owned deep copies handed out by the non-`shared`
    /// APIs (Issue #4234). A repository-scale projection costs megabytes per
    /// copy, so hot paths assert this stays flat.
    pub deep_copy_count: u64,
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static BEFORE_WORK_ITEMS_DECODE: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
thread_local! {
    static AFTER_PROFILED_WORK_ITEMS_LOAD: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

/// Observe the next Work-items decode on this thread.
/// Restores the preceding observer when the guard is dropped.
#[cfg(any(test, feature = "test-support"))]
pub struct ScopedWorkItemsDecodeObserver {
    previous: Option<Box<dyn FnOnce()>>,
}

#[cfg(any(test, feature = "test-support"))]
impl ScopedWorkItemsDecodeObserver {
    pub fn set(on_decode: impl FnOnce() + 'static) -> Self {
        Self {
            previous: BEFORE_WORK_ITEMS_DECODE
                .with(|observer| observer.replace(Some(Box::new(on_decode)))),
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Drop for ScopedWorkItemsDecodeObserver {
    fn drop(&mut self) {
        BEFORE_WORK_ITEMS_DECODE.with(|observer| observer.replace(self.previous.take()));
    }
}

#[cfg(any(test, feature = "test-support"))]
fn run_before_work_items_decode() {
    BEFORE_WORK_ITEMS_DECODE.with(|slot| {
        let operation = slot.borrow_mut().take();
        if let Some(operation) = operation {
            operation();
        }
    });
}

#[cfg(test)]
fn set_after_profiled_work_items_load(operation: impl FnOnce() + 'static) {
    AFTER_PROFILED_WORK_ITEMS_LOAD.with(|slot| {
        *slot.borrow_mut() = Some(Box::new(operation));
    });
}

#[cfg(test)]
fn run_after_profiled_work_items_load() {
    AFTER_PROFILED_WORK_ITEMS_LOAD.with(|slot| {
        if let Some(operation) = slot.borrow_mut().take() {
            operation();
        }
    });
}

struct CachedWorkItemsProjection {
    signature: WorkItemsFileSignature,
    projection: std::sync::Arc<WorkItemsProjection>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WorkItemsFileSignature {
    mtime: std::time::SystemTime,
    size: u64,
    detachments: Option<(std::time::SystemTime, u64)>,
    /// Issue #8121: updates appended beside an unchanged `works.json`.
    overlay: Option<(std::time::SystemTime, u64)>,
}

fn work_items_file_signature(path: &Path) -> Option<WorkItemsFileSignature> {
    let metadata = fs::metadata(path).ok()?;
    Some(WorkItemsFileSignature {
        mtime: metadata.modified().ok()?,
        size: metadata.len(),
        detachments: fs::metadata(container_detachments_path(path))
            .ok()
            .and_then(|metadata| Some((metadata.modified().ok()?, metadata.len()))),
        overlay: fs::metadata(works_overlay::overlay_path(path))
            .ok()
            .and_then(|metadata| Some((metadata.modified().ok()?, metadata.len()))),
    })
}

/// Content-free timing facts for one WorkItems cache/load operation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WorkItemsLoadProfile {
    pub cache_hit: bool,
    pub lock_wait_micros: u64,
    pub parse_micros: u64,
}

impl WorkItemsCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Release the parsed projection retained for a project that is no longer
    /// open. Repository-scale `works.json` files expand substantially while
    /// decoded, so keeping closed projects in this process-local cache makes
    /// later project opens compete with state that can no longer be rendered.
    pub fn evict(&mut self, repo_path: &Path) -> bool {
        let work_items_path = gwt_workspace_work_items_path_for_repo_path(repo_path);
        self.entries.remove(&work_items_path).is_some()
    }

    /// Cached equivalent of [`load_or_synthesize_workspace_work_items`].
    pub fn load_or_synthesize(&mut self, repo_path: &Path) -> Result<WorkItemsProjection> {
        let (projection, _) = self.load_or_synthesize_shared(repo_path)?;
        self.deep_copy_count += 1;
        Ok(projection.as_ref().clone())
    }

    /// Clone-free cache API used by background GUI projection preparation.
    pub fn load_or_synthesize_shared(
        &mut self,
        repo_path: &Path,
    ) -> Result<(std::sync::Arc<WorkItemsProjection>, WorkItemsLoadProfile)> {
        let work_items_path = gwt_workspace_work_items_path_for_repo_path(repo_path);
        if let Some(hit) = self.lookup_shared(&work_items_path) {
            return Ok((
                hit,
                WorkItemsLoadProfile {
                    cache_hit: true,
                    ..WorkItemsLoadProfile::default()
                },
            ));
        }
        // Issue #8121: the stale copy must not keep the host's shared
        // projection from being updated in place.
        self.entries.remove(&work_items_path);
        let (projection, profile, signature) =
            load_or_synthesize_workspace_work_items_profiled(repo_path)?;
        #[cfg(test)]
        run_after_profiled_work_items_load();
        self.store_shared(&work_items_path, projection.clone(), signature);
        Ok((projection, profile))
    }

    /// Paths-injected variant for tests and path-explicit callers (#3022).
    pub fn load_or_synthesize_from_paths(
        &mut self,
        work_items_path: &Path,
        current_path: &Path,
        journal_path: &Path,
        project_root: &Path,
    ) -> Result<WorkItemsProjection> {
        let (projection, _) = self.load_or_synthesize_shared_from_paths(
            work_items_path,
            current_path,
            journal_path,
            project_root,
        )?;
        self.deep_copy_count += 1;
        Ok(projection.as_ref().clone())
    }

    /// Paths-injected clone-free cache API used by tests and explicit callers.
    pub fn load_or_synthesize_shared_from_paths(
        &mut self,
        work_items_path: &Path,
        current_path: &Path,
        journal_path: &Path,
        project_root: &Path,
    ) -> Result<(std::sync::Arc<WorkItemsProjection>, WorkItemsLoadProfile)> {
        if let Some(hit) = self.lookup_shared(work_items_path) {
            return Ok((
                hit,
                WorkItemsLoadProfile {
                    cache_hit: true,
                    ..WorkItemsLoadProfile::default()
                },
            ));
        }
        let signature_before = work_items_file_signature(work_items_path);
        let started = std::time::Instant::now();
        let projection = std::sync::Arc::new(load_or_synthesize_workspace_work_items_from_paths(
            work_items_path,
            current_path,
            journal_path,
            project_root,
        )?);
        let parse_micros = started.elapsed().as_micros() as u64;
        let signature_after = work_items_file_signature(work_items_path);
        let signature = (signature_before == signature_after)
            .then_some(signature_after)
            .flatten();
        self.store_shared(work_items_path, projection.clone(), signature);
        Ok((
            projection,
            WorkItemsLoadProfile {
                parse_micros,
                ..WorkItemsLoadProfile::default()
            },
        ))
    }

    fn lookup_shared(&self, work_items_path: &Path) -> Option<std::sync::Arc<WorkItemsProjection>> {
        let signature = work_items_file_signature(work_items_path)?;
        let hit = self.entries.get(work_items_path)?;
        (hit.signature == signature).then(|| hit.projection.clone())
    }

    fn store_shared(
        &mut self,
        work_items_path: &Path,
        projection: std::sync::Arc<WorkItemsProjection>,
        signature: Option<WorkItemsFileSignature>,
    ) {
        self.parse_count += 1;
        let Some(signature) = signature else {
            // works.json absent: the result was synthesized from legacy
            // sources — do not cache it against a missing file.
            self.entries.remove(work_items_path);
            return;
        };
        self.entries.insert(
            work_items_path.to_path_buf(),
            CachedWorkItemsProjection {
                signature,
                projection,
            },
        );
    }
}

pub fn save_workspace_work_items_projection_to_path(
    path: &Path,
    projection: &WorkItemsProjection,
) -> Result<()> {
    // Callers already hold the non-reentrant Workspace transaction lock.
    // Validate before every ordinary write, including a GUI default snapshot.
    save_workspace_work_items_projection_with_close_proofs(path, projection, true)
}

/// Only the complete-source rebuild may replace a syntactically corrupt file.
/// Its caller must hold the Workspace lock and validate the entire source first.
pub(crate) fn save_workspace_work_items_projection_after_rebuild(
    path: &Path,
    projection: &WorkItemsProjection,
) -> Result<()> {
    save_workspace_work_items_projection_with_close_proofs(path, projection, false)
}

fn save_workspace_work_items_projection_with_close_proofs(
    path: &Path,
    projection: &WorkItemsProjection,
    inherit: bool,
) -> Result<()> {
    let _io = io_profile::span(ProjectionIoPhase::Save);
    // Issue #8121: a small update is appended beside the file it extends.
    if inherit && works_overlay::try_append(path, projection)? {
        return Ok(());
    }
    // An ordinary save refuses a syntactically corrupt file before anything
    // else. Issue #8111: that strict decode is also the only decode of the
    // replaced projection, which grows with the Work history.
    let strict = if inherit {
        let bytes = read_intake_snapshot_file(path)?;
        let raw = bytes
            .as_deref()
            .map(|bytes| {
                count_replaced_projection_decode();
                serde_json::from_slice::<WorkItemsProjection>(bytes)
                    .map_err(|error| WorkspaceStateLoadError::json(path, error))
            })
            .transpose()?;
        Some((bytes, raw))
    } else {
        None
    };
    ensure_supported_workspace_layout(path)?;
    let proofs_path = workspace_close_projection_proofs_path(path);
    validate_workspace_local_close_path(&proofs_path)?;
    let (previous_bytes, raw) = match strict {
        Some(strict) => strict,
        None => {
            let bytes = read_intake_snapshot_file(path)?;
            let raw = bytes
                .as_deref()
                .and_then(ReplacedWorkItemsPublication::decode_projection);
            (bytes, raw)
        }
    };
    let previous_proofs = read_intake_snapshot_file(&proofs_path)?;
    let overlay = works_overlay::read_overlay_bytes(path)?;
    let replaced = previous_bytes
        .as_deref()
        .map(|bytes| {
            ReplacedWorkItemsPublication::logical(
                path,
                bytes,
                raw,
                previous_proofs.as_deref(),
                overlay.as_deref(),
            )
        })
        .transpose()?;
    let detachments = load_container_detachments(path)?;
    let has_detached_refs = projection.work_items.iter().any(|item| {
        detachments.get(&item.id).is_some_and(|removed| {
            item.execution_containers.iter().any(|container| {
                removed
                    .iter()
                    .any(|old| workspace_execution_container_same(old, container))
            })
        })
    });
    let (mut accepted, promotable) =
        projected_close_events_for_publication(projection, replaced.as_ref(), inherit)?;
    let base_appends = plan_close_proof_base(path, &mut accepted, promotable)?;
    // Issue #4508: the projection is the file's only writer, so capping the
    // inline history here is what actually stops works.json from growing with
    // uptime. A projection already inside the cap is written without the copy.
    let compacted;
    let projection = if projection.needs_inline_event_compaction() || has_detached_refs {
        let mut owned = projection.clone();
        remove_detached_containers(&mut owned, &detachments);
        owned.compact_inline_events();
        compacted = owned;
        &compacted
    } else {
        projection
    };
    let bytes = serde_json::to_vec_pretty(projection)
        .map_err(|error| GwtError::Other(format!("workspace work items json: {error}")))?;
    let prepared = prepare_work_items_publication(bytes, accepted, replaced, base_appends)?;
    publish_work_items_with_close_proofs(path, &prepared)
}

/// Issue #4850: the operation label every Work items transaction records as
/// the observed holder of `works.lock`.
pub const WORKSPACE_WORK_ITEMS_LOCK_OPERATION: &str = "workspace work items";

pub(crate) fn with_workspace_work_items_lock<T>(
    work_items_path: &Path,
    operation: impl FnOnce() -> Result<T>,
) -> Result<T> {
    with_workspace_transaction_recovery(
        vec![work_items_path.to_path_buf()],
        vec![pending_workspace_state_transaction_path_for_work_items(
            work_items_path,
        )],
        operation,
    )
}

fn with_workspace_work_items_locks<T>(
    work_items_paths: &[PathBuf],
    operation: impl FnOnce() -> Result<T>,
) -> Result<T> {
    with_workspace_work_items_locks_profiled(work_items_paths, |_| operation())
}

fn with_workspace_work_items_locks_profiled<T>(
    work_items_paths: &[PathBuf],
    operation: impl FnOnce(u64) -> Result<T>,
) -> Result<T> {
    let mut lock_paths = work_items_paths
        .iter()
        .map(|path| path.with_extension("lock"))
        .collect::<Vec<_>>();
    lock_paths.sort();
    lock_paths.dedup();
    // Issue #5208: these are per-handle OS locks, so a thread that already
    // holds one of them would wait on itself forever. Refuse instead.
    if let Some(held) = lock_paths
        .iter()
        .find(|path| workspace_work_items_lock_held_by_current_thread(path))
    {
        return Err(GwtError::Other(format!(
            "{WORKSPACE_WORK_ITEMS_LOCK_OPERATION} lock {} is already held by this thread; re-acquiring it would self-deadlock",
            held.display()
        )));
    }
    // Issue #5208: without an ambient deadline the OS wait used to be
    // unbounded, so one long holder silently stalled every Work writer. Bound
    // only the acquisition; the operation keeps the caller's own deadline.
    let acquisition_deadline = crate::operation_deadline::current().is_none().then(|| {
        crate::operation_deadline::ScopedOperationDeadline::enter(
            crate::operation_deadline::now() + workspace_work_items_lock_default_wait(),
        )
    });
    let mut locks = Vec::with_capacity(lock_paths.len());
    let mut lock_wait_micros = 0u64;
    for lock_path in &lock_paths {
        if let Some(parent) = lock_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let lock_started = crate::operation_deadline::now();
        // Issue #4850 / #4686 AC-5: a named lock, so a contender that runs
        // out of its deadline is told who holds the Work items (pid /
        // operation / since) instead of only that the deadline expired.
        // Ordinary contention is routine here and is not logged.
        let lock = crate::operation_deadline::NamedFileLock::acquire_quiet(
            lock_path,
            WORKSPACE_WORK_ITEMS_LOCK_OPERATION,
        )?;
        lock_wait_micros = lock_wait_micros.saturating_add(
            crate::operation_deadline::now()
                .saturating_duration_since(lock_started)
                .as_micros() as u64,
        );
        locks.push(lock);
    }
    io_profile::add(
        ProjectionIoPhase::LockWait,
        Duration::from_micros(lock_wait_micros),
    );
    drop(acquisition_deadline);
    let held = HeldWorkspaceWorkItemsLocks::register(lock_paths);
    let result = operation(lock_wait_micros);
    drop(held);
    drop(locks);
    result
}

/// Issue #5208: the longest a Work items lock acquisition waits when the
/// caller set no operation deadline. The error names the observed holder.
const WORKSPACE_WORK_ITEMS_LOCK_DEFAULT_WAIT: Duration = Duration::from_secs(120);

#[cfg(test)]
thread_local! {
    static WORKSPACE_WORK_ITEMS_LOCK_WAIT_OVERRIDE: std::cell::Cell<Option<Duration>> =
        const { std::cell::Cell::new(None) };
}

fn workspace_work_items_lock_default_wait() -> Duration {
    #[cfg(test)]
    if let Some(wait) = WORKSPACE_WORK_ITEMS_LOCK_WAIT_OVERRIDE.with(std::cell::Cell::get) {
        return wait;
    }
    WORKSPACE_WORK_ITEMS_LOCK_DEFAULT_WAIT
}

thread_local! {
    /// Work items lock files the current thread holds, innermost last.
    static HELD_WORKSPACE_WORK_ITEMS_LOCKS: std::cell::RefCell<Vec<PathBuf>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

fn workspace_work_items_lock_held_by_current_thread(lock_path: &Path) -> bool {
    HELD_WORKSPACE_WORK_ITEMS_LOCKS.with(|held| held.borrow().iter().any(|path| path == lock_path))
}

/// Records the locks for the duration of the operation, including unwinding.
struct HeldWorkspaceWorkItemsLocks {
    count: usize,
}

impl HeldWorkspaceWorkItemsLocks {
    fn register(lock_paths: Vec<PathBuf>) -> Self {
        let count = lock_paths.len();
        HELD_WORKSPACE_WORK_ITEMS_LOCKS.with(|held| held.borrow_mut().extend(lock_paths));
        Self { count }
    }
}

impl Drop for HeldWorkspaceWorkItemsLocks {
    fn drop(&mut self) {
        HELD_WORKSPACE_WORK_ITEMS_LOCKS.with(|held| {
            let mut held = held.borrow_mut();
            let keep = held.len().saturating_sub(self.count);
            held.truncate(keep);
        });
    }
}

/// Run an authority operation under the Workspace assignment and WorkItems
/// locks, recovering any pending Workspace transaction first.
pub fn with_workspace_current_and_work_items_lock<T>(
    current_path: &Path,
    work_items_path: &Path,
    operation: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let current_work_items_path = current_path.with_file_name("works.json");
    with_workspace_transaction_recovery(
        vec![current_work_items_path, work_items_path.to_path_buf()],
        vec![
            pending_workspace_state_transaction_path(current_path),
            pending_workspace_state_transaction_path_for_work_items(work_items_path),
        ],
        operation,
    )
}

fn with_workspace_current_and_work_items_lock_profiled<T>(
    current_path: &Path,
    work_items_path: &Path,
    operation: impl FnOnce(u64) -> Result<T>,
) -> Result<T> {
    let current_work_items_path = current_path.with_file_name("works.json");
    with_workspace_transaction_recovery_observed_profiled(
        vec![current_work_items_path, work_items_path.to_path_buf()],
        vec![
            pending_workspace_state_transaction_path(current_path),
            pending_workspace_state_transaction_path_for_work_items(work_items_path),
        ],
        |_recovered, lock_wait_micros| operation(lock_wait_micros),
    )
}

fn with_workspace_transaction_recovery<T>(
    base_lock_targets: Vec<PathBuf>,
    base_marker_paths: Vec<PathBuf>,
    operation: impl FnOnce() -> Result<T>,
) -> Result<T> {
    with_workspace_transaction_recovery_observed(base_lock_targets, base_marker_paths, |_| {
        operation()
    })
}

fn with_workspace_transaction_recovery_observed<T>(
    base_lock_targets: Vec<PathBuf>,
    base_marker_paths: Vec<PathBuf>,
    operation: impl FnOnce(bool) -> Result<T>,
) -> Result<T> {
    with_workspace_transaction_recovery_observed_profiled(
        base_lock_targets,
        base_marker_paths,
        |recovered, _lock_wait_micros| operation(recovered),
    )
}

fn with_workspace_transaction_recovery_observed_profiled<T>(
    base_lock_targets: Vec<PathBuf>,
    base_marker_paths: Vec<PathBuf>,
    operation: impl FnOnce(bool, u64) -> Result<T>,
) -> Result<T> {
    // Admit the layout before recovery can quarantine markers or publish state.
    // Current projection locks use works.json even for the retired workspace root.
    for target in &base_lock_targets {
        if target.file_name().is_some_and(|name| name == "works.json")
            && target
                .parent()
                .and_then(Path::file_name)
                .is_some_and(|name| name == "workspace")
        {
            ensure_supported_workspace_layout(&target.with_file_name("current.json"))?;
        } else {
            ensure_supported_workspace_layout(target)?;
        }
    }
    let mut operation = Some(operation);
    let mut recovered = false;
    let mut total_lock_wait_micros = 0u64;
    loop {
        let mut marker_paths = base_marker_paths.clone();
        marker_paths.extend(discover_pending_workspace_state_transaction_coordinators(
            &base_lock_targets,
        )?);
        marker_paths.sort();
        marker_paths.dedup();
        let discovered = match find_pending_workspace_state_transaction(&marker_paths) {
            Ok(discovered) => discovered,
            Err(GwtError::JsonDecode {
                kind: JsonDecodeKind::Malformed,
                ..
            }) => None,
            Err(error) => return Err(error),
        };

        let mut lock_targets = base_lock_targets.clone();
        if let Some(transaction) = discovered.as_ref() {
            lock_targets.push(transaction.current_path.with_file_name("works.json"));
            lock_targets.push(transaction.work_items_path.clone());
            marker_paths.extend(pending_workspace_state_transaction_paths(transaction));
        }
        lock_targets.sort();
        lock_targets.dedup();
        marker_paths.sort();
        marker_paths.dedup();

        let outcome = with_workspace_work_items_locks_profiled(
            &lock_targets,
            |lock_wait_micros| {
                total_lock_wait_micros = total_lock_wait_micros.saturating_add(lock_wait_micros);
                marker_paths.extend(discover_pending_workspace_state_transaction_coordinators(
                    &lock_targets,
                )?);
                marker_paths.sort();
                marker_paths.dedup();
                loop {
                    let pending = match find_pending_workspace_state_transaction(&marker_paths) {
                        Ok(pending) => pending,
                        Err(
                            error @ GwtError::JsonDecode {
                                kind: JsonDecodeKind::Malformed,
                                ..
                            },
                        ) => {
                            quarantine_invalid_pending_workspace_state_transactions(
                                &marker_paths,
                                &error,
                            )?;
                            return Err(error);
                        }
                        Err(error) => return Err(error),
                    };
                    let Some(transaction) = pending else {
                        break;
                    };
                    if let Some(external_commit) = transaction.external_commit.as_ref() {
                        if external_commit.phase == ExternalWorkspaceCommitPhase::Prepared {
                            // Probe without waiting: the finalizer acquires these
                            // state locks while holding its operation lock.
                            if try_acquire_external_workspace_operation_lock(
                                &transaction.current_path,
                                &transaction.work_items_path,
                                &external_commit.operation_id,
                            )?
                            .is_none()
                            {
                                return Err(GwtError::WorkspaceOperationInFlight {
                                    operation_id: external_commit.operation_id.clone(),
                                });
                            }
                            return Err(GwtError::Other(format!(
                                "workspace state transaction {} external commit is unresolved for operation {} (owner {}); use JSON operation execution.release_prepared with the owning issue/spec, this exact operation_id, and a non-empty reason to reconcile its durable launch decision; do not delete the transaction markers",
                                transaction.transaction_id.as_deref().unwrap_or("legacy"),
                                external_commit.operation_id,
                                transaction.events.first().and_then(|event| event.owner.as_deref()).unwrap_or("unknown")
                            )));
                        }
                        if external_commit.reconciliation_work_items_path.is_some() {
                            return Err(GwtError::Other(format!(
                            "workspace state transaction external commit requires canonical reconciliation for operation {}",
                            external_commit.operation_id
                        )));
                        }
                    }
                    let required_locks = [
                        transaction.current_path.with_file_name("works.json"),
                        transaction.work_items_path.clone(),
                    ];
                    if required_locks
                        .iter()
                        .any(|required| !lock_targets.iter().any(|locked| locked == required))
                    {
                        return Ok(None);
                    }
                    apply_workspace_state_transaction_locked(
                        &transaction.current_path,
                        &transaction,
                        true,
                        None,
                    )?;
                    recovered = true;
                }
                let operation = operation
                    .take()
                    .expect("workspace state operation must run exactly once");
                operation(recovered, total_lock_wait_micros).map(Some)
            },
        )?;
        if let Some(result) = outcome {
            return Ok(result);
        }
    }
}

fn find_pending_workspace_state_transaction(
    marker_paths: &[PathBuf],
) -> Result<Option<PendingWorkspaceStateTransaction>> {
    let mut selected: Option<PendingWorkspaceStateTransaction> = None;
    for marker_path in marker_paths {
        let bytes = match fs::read(marker_path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        let transaction = decode_pending_workspace_state_transaction(&bytes)?;
        validate_pending_workspace_state_transaction(&transaction, marker_path)?;

        let Some(existing) = selected.as_ref() else {
            selected = Some(transaction);
            continue;
        };
        if existing.transaction_id != transaction.transaction_id {
            return Err(malformed_workspace_state_transaction_error(
                marker_path,
                "transaction marker set contains multiple transaction ids",
            ));
        }
        if !workspace_state_transactions_match_except_external_publication_state(
            existing,
            &transaction,
        ) {
            return Err(malformed_workspace_state_transaction_error(
                marker_path,
                "transaction marker copies disagree",
            ));
        }
        let existing_external = existing.external_commit.as_ref();
        let candidate_external = transaction.external_commit.as_ref();
        let existing_reconciliation =
            existing_external.and_then(|external| external.reconciliation_work_items_path.as_ref());
        let candidate_reconciliation = candidate_external
            .and_then(|external| external.reconciliation_work_items_path.as_ref());
        if matches!(
            (existing_reconciliation, candidate_reconciliation),
            (Some(left), Some(right)) if left != right
        ) {
            return Err(malformed_workspace_state_transaction_error(
                marker_path,
                "transaction marker copies disagree on canonical reconciliation path",
            ));
        }
        let candidate_committed = candidate_external
            .is_some_and(|external| external.phase == ExternalWorkspaceCommitPhase::Committed);
        let selected = selected
            .as_mut()
            .expect("selected transaction was initialized above");
        if let Some(external) = selected.external_commit.as_mut() {
            if candidate_committed {
                external.phase = ExternalWorkspaceCommitPhase::Committed;
            }
            if external.reconciliation_work_items_path.is_none() {
                external.reconciliation_work_items_path = candidate_reconciliation.cloned();
            }
        }
    }
    Ok(selected)
}

fn validate_pending_workspace_state_transaction(
    transaction: &PendingWorkspaceStateTransaction,
    marker_path: &Path,
) -> Result<()> {
    let valid_marker_paths = pending_workspace_state_transaction_paths(transaction);
    if !(MIN_WORKSPACE_STATE_TRANSACTION_VERSION..=WORKSPACE_STATE_TRANSACTION_VERSION)
        .contains(&transaction.version)
    {
        return Err(GwtError::JsonDecode {
            context: "workspace state transaction json",
            kind: JsonDecodeKind::IncompatibleSchema,
            message: format!(
                "unsupported transaction version {} at {}",
                transaction.version,
                marker_path.display()
            ),
        });
    }
    if (transaction.version >= 2
        && (transaction.transaction_id.is_none()
            || transaction.current_precondition.is_none()
            || transaction.work_items_precondition.is_none()))
        || !valid_marker_paths.iter().any(|path| path == marker_path)
    {
        return Err(malformed_workspace_state_transaction_error(
            marker_path,
            "invalid current transaction",
        ));
    }
    if transaction.external_commit.is_some() && transaction.version < 3 {
        return Err(malformed_workspace_state_transaction_error(
            marker_path,
            "external commit metadata requires transaction version 3 or newer",
        ));
    }
    if let Some(events_path) = transaction.events_path.as_deref() {
        let uses_shard_store = is_workspace_work_event_store_dir(events_path);
        if (transaction.version <= 3 && uses_shard_store)
            || (transaction.version == 4 && !uses_shard_store)
        {
            return Err(malformed_workspace_state_transaction_error(
                marker_path,
                "transaction version does not match Work event storage path",
            ));
        }
    }
    if let Some(external_commit) = transaction.external_commit.as_ref() {
        validate_external_workspace_operation_id(&external_commit.operation_id).map_err(|_| {
            malformed_workspace_state_transaction_error(
                marker_path,
                "external commit operation id is not canonical",
            )
        })?;
    }
    Ok(())
}

fn malformed_workspace_state_transaction_error(marker_path: &Path, message: &str) -> GwtError {
    GwtError::JsonDecode {
        context: "workspace state transaction json",
        kind: JsonDecodeKind::Malformed,
        message: format!("{message} at {}", marker_path.display()),
    }
}

fn workspace_state_transactions_match_except_external_publication_state(
    left: &PendingWorkspaceStateTransaction,
    right: &PendingWorkspaceStateTransaction,
) -> bool {
    // Compare every durable payload field without allocating JSON trees for
    // the full Work history. Only publication phase/reconciliation may differ.
    left.version == right.version
        && left.transaction_id == right.transaction_id
        && left.current_path == right.current_path
        && left.work_items_path == right.work_items_path
        && left.current_precondition == right.current_precondition
        && left.work_items_precondition == right.work_items_precondition
        && left.projection == right.projection
        && left.work_items == right.work_items
        && left.work_items_delta == right.work_items_delta
        && left.events_path == right.events_path
        && left.events == right.events
        && left.journal_path == right.journal_path
        && left.journal_entries == right.journal_entries
        && left
            .external_commit
            .as_ref()
            .map(|external| &external.operation_id)
            == right
                .external_commit
                .as_ref()
                .map(|external| &external.operation_id)
}

fn quarantine_invalid_pending_workspace_state_transactions(
    marker_paths: &[PathBuf],
    source_error: &GwtError,
) -> Result<()> {
    let mut quarantined = Vec::new();
    for marker_path in marker_paths {
        if !marker_path.exists() {
            continue;
        }
        match find_pending_workspace_state_transaction(std::slice::from_ref(marker_path)) {
            Ok(_) => continue,
            Err(GwtError::JsonDecode {
                kind: JsonDecodeKind::Malformed,
                ..
            }) => {}
            Err(_) => continue,
        }
        let file_name = marker_path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("pending-state-transaction.json");
        let quarantine_path =
            marker_path.with_file_name(format!("{file_name}.corrupt-{}", Uuid::new_v4()));
        fs::rename(marker_path, &quarantine_path)?;
        quarantined.push(quarantine_path);
    }
    if quarantined.is_empty() {
        return Err(GwtError::Other(format!(
            "workspace state transaction could not be quarantined: {source_error}"
        )));
    }
    Err(GwtError::Other(format!(
        "quarantined corrupt workspace state transaction at {}: {source_error}",
        quarantined
            .iter()
            .map(|path| path.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    )))
}

fn persist_workspace_state_transaction_locked(
    current_path: &Path,
    transaction: &PendingWorkspaceStateTransaction,
) -> Result<()> {
    if transaction.external_commit.is_some() {
        return Err(GwtError::Other(
            "ordinary workspace state transaction cannot carry external commit metadata"
                .to_string(),
        ));
    }
    write_new_workspace_state_transaction_markers(transaction)?;
    apply_workspace_state_transaction_locked(current_path, transaction, false, None)
}

fn write_new_workspace_state_transaction_markers(
    transaction: &PendingWorkspaceStateTransaction,
) -> Result<()> {
    if let Some(events_dir) = transaction
        .events_path
        .as_deref()
        .filter(|path| is_workspace_work_event_store_dir(path))
    {
        // A rejected new event must not become a recoverable legacy marker.
        // Reuse the writer's read-only checks, including exact old-shard replay.
        prepare_workspace_work_event_shards(events_dir, &transaction.events, false)?;
    }
    write_workspace_state_transaction_markers(transaction, true)
}

fn write_workspace_state_transaction_markers(
    transaction: &PendingWorkspaceStateTransaction,
    cleanup_on_error: bool,
) -> Result<()> {
    let _io = io_profile::span(ProjectionIoPhase::Marker);
    ensure_supported_workspace_layout(&transaction.current_path)?;
    ensure_supported_workspace_layout(&transaction.work_items_path)?;
    if let Some(path) = transaction.journal_path.as_deref() {
        ensure_supported_workspace_layout(path)?;
    }
    if let Some(path) = workspace_transaction_local_close_path(transaction) {
        validate_workspace_local_close_path(&path)?;
    }

    validate_pending_workspace_state_transaction(
        transaction,
        &pending_workspace_state_transaction_path(&transaction.current_path),
    )?;
    // Issue #8121: a marker stores the Works its transaction changed. An
    // externally coordinated transaction settles that form when it is staged
    // and keeps it, because its receipt hashes the stored payload.
    let computed;
    let delta = match transaction.work_items_delta.as_ref() {
        Some(delta) => Some(delta),
        None if transaction.external_commit.is_none() => {
            computed = transaction.marker_delta()?;
            computed.as_ref()
        }
        None => None,
    };
    let bytes = match delta {
        Some(delta) => serde_json::to_vec_pretty(&transaction.delta_marker(delta)),
        None => serde_json::to_vec_pretty(transaction),
    }
    .map_err(|error| GwtError::Other(format!("workspace state transaction json: {error}")))?;
    let coordinator_path = pending_workspace_state_transaction_coordinator_path(transaction);
    let mut marker_paths = pending_workspace_state_transaction_paths(transaction);
    marker_paths.sort_by_key(|path| coordinator_path.as_ref() != Some(path));
    let mut written = Vec::new();
    for marker_path in marker_paths {
        if let Err(error) = write_atomic(&marker_path, &bytes) {
            if cleanup_on_error {
                let cleanup_result = remove_workspace_state_transaction_markers(&written);
                return match cleanup_result {
                    Ok(()) => Err(error),
                    Err(cleanup_error) => Err(GwtError::Other(format!(
                        "{error}; failed to discard incomplete workspace transaction markers: {cleanup_error}"
                    ))),
                };
            }
            return Err(error);
        }
        written.push(marker_path);
    }
    Ok(())
}

fn remove_workspace_state_transaction_markers(marker_paths: &[PathBuf]) -> Result<()> {
    let mut parent_directories = HashSet::new();
    for marker_path in marker_paths {
        match fs::remove_file(marker_path) {
            Ok(()) => {
                if let Some(parent) = marker_path.parent() {
                    parent_directories.insert(parent.to_path_buf());
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    for parent in parent_directories {
        sync_directory(&parent)?;
    }
    Ok(())
}

/// Exact launch identity proven by the external operation's durable owner ledger.
pub struct ExternalWorkspaceCommitAuthority<'a> {
    pub owner: &'a str,
    pub session_id: &'a str,
    pub worktree_path: &'a Path,
    pub work_id: Option<&'a str>,
}

/// Recover a canonical launch publication only when its staged Work event
/// matches the identity proven by the caller's durable owner ledger.
/// Validation runs under the same state locks as resolution, before any
/// receipt or marker is changed. Receipt-only retries are read-only.
pub fn resolve_workspace_state_external_commit_for_authority(
    repo_path: &Path,
    operation_id: &str,
    decision: ExternalWorkspaceCommitDecision,
    authority: &ExternalWorkspaceCommitAuthority<'_>,
) -> Result<ExternalWorkspaceCommitResolution> {
    validate_external_workspace_operation_id(operation_id)?;
    let current_path = gwt_workspace_projection_path_for_repo_path(repo_path);
    let work_items_path = gwt_workspace_work_items_path_for_repo_path(repo_path);
    let Some(_operation_lock) = try_acquire_external_workspace_operation_lock(
        &current_path,
        &work_items_path,
        operation_id,
    )?
    else {
        return Ok(ExternalWorkspaceCommitResolution::Busy);
    };
    resolve_workspace_state_external_commit_at_locked_with_commit_hook_and_authority(
        &current_path,
        &work_items_path,
        operation_id,
        decision,
        &[],
        None,
        Some(authority),
        None,
        |_| Ok(()),
    )
}

fn validate_external_workspace_commit_authority(
    transaction: &PendingWorkspaceStateTransaction,
    authority: &ExternalWorkspaceCommitAuthority<'_>,
) -> Result<()> {
    let matches = if let [event] = transaction.events.as_slice() {
        matches!(event.kind, WorkEventKind::Start | WorkEventKind::Resume)
            && event.owner.as_deref() == Some(authority.owner)
            && event.agent_session_id.as_deref() == Some(authority.session_id)
            && authority.work_id.is_none_or(|id| event.work_item_id == id)
            && session_bound_paths_match(
                event
                    .execution_container
                    .as_ref()
                    .and_then(|container| container.worktree_path.as_deref()),
                Some(authority.worktree_path),
            )?
    } else {
        false
    };
    if !matches {
        return Err(GwtError::Other(
            "external workspace transaction does not match the proven owner launch authority"
                .into(),
        ));
    }
    Ok(())
}

pub fn resolve_workspace_state_external_commit(
    repo_path: &Path,
    operation_id: &str,
    decision: ExternalWorkspaceCommitDecision,
) -> Result<ExternalWorkspaceCommitResolution> {
    resolve_workspace_state_external_commit_at(
        &gwt_workspace_projection_path_for_repo_path(repo_path),
        &gwt_workspace_work_items_path_for_repo_path(repo_path),
        operation_id,
        decision,
    )
}

/// Read the terminal decision for one external Workspace transaction without
/// resolving or publishing it.
///
/// A still-discoverable transaction marker is reported as `Busy`, even when a
/// terminal receipt was written before a crash, because publication may still
/// need an authorized recovery pass. This function never creates locks,
/// receipts, or projection files.
pub fn workspace_state_external_commit_resolution(
    repo_path: &Path,
    operation_id: &str,
) -> Result<ExternalWorkspaceCommitResolution> {
    workspace_state_external_commit_resolution_at(
        &gwt_workspace_projection_path_for_repo_path(repo_path),
        &gwt_workspace_work_items_path_for_repo_path(repo_path),
        operation_id,
    )
}

pub fn workspace_state_external_commit_resolution_at(
    current_path: &Path,
    work_items_path: &Path,
    operation_id: &str,
) -> Result<ExternalWorkspaceCommitResolution> {
    validate_external_workspace_operation_id(operation_id)?;
    if workspace_state_transaction_is_pending_at(current_path, work_items_path)? {
        return Ok(ExternalWorkspaceCommitResolution::Busy);
    }
    Ok(
        load_external_workspace_commit_receipt(current_path, work_items_path, operation_id)?
            .map_or(ExternalWorkspaceCommitResolution::Missing, |receipt| {
                receipt.resolution
            }),
    )
}

/// Inspect publication markers, including split-root coordinators, without
/// acquiring recovery locks or publishing any state (Issue #3838).
pub fn workspace_state_transaction_is_pending_at(
    current_path: &Path,
    work_items_path: &Path,
) -> Result<bool> {
    Ok(pending_workspace_state_transaction_at(current_path, work_items_path, None)?.is_some())
}

fn pending_workspace_state_transaction_at(
    current_path: &Path,
    work_items_path: &Path,
    legacy_work_items_path: Option<&Path>,
) -> Result<Option<PendingWorkspaceStateTransaction>> {
    let mut base_lock_targets = vec![
        current_path.with_file_name("works.json"),
        work_items_path.to_path_buf(),
    ];
    let mut marker_paths = vec![
        pending_workspace_state_transaction_path(current_path),
        pending_workspace_state_transaction_path_for_work_items(work_items_path),
    ];
    if let Some(legacy) = legacy_work_items_path {
        base_lock_targets.push(legacy.to_path_buf());
        marker_paths.push(pending_workspace_state_transaction_path_for_work_items(
            legacy,
        ));
    }
    marker_paths.extend(discover_pending_workspace_state_transaction_coordinators(
        &base_lock_targets,
    )?);
    marker_paths.sort();
    marker_paths.dedup();
    find_pending_workspace_state_transaction(&marker_paths)
}

/// Snapshot an exact canonical external launch without creating locks or
/// recovering its markers. Split-root coordinator copies are validated too.
pub fn inspect_workspace_state_external_commit_recovery(
    repo_path: &Path,
) -> Result<Option<ExternalWorkspaceCommitRecovery>> {
    inspect_workspace_state_external_commit_recovery_for_work_event_root(repo_path, repo_path)
}

/// Inspect canonical or pre-split publication paths for a Session's validated
/// Project State and exact work-event roots, retaining the actual staged pair.
pub fn inspect_workspace_state_external_commit_recovery_for_work_event_root(
    project_state_root: &Path,
    work_event_root: &Path,
) -> Result<Option<ExternalWorkspaceCommitRecovery>> {
    let (current_path, work_items_path) =
        split_root_workspace_state_paths(project_state_root, work_event_root);
    let legacy_work_items_path = gwt_workspace_work_items_path_for_repo_path(work_event_root);
    ensure_supported_workspace_layout(&current_path)?;
    ensure_supported_workspace_layout(&work_items_path)?;
    let Some(transaction) = pending_workspace_state_transaction_at(
        &current_path,
        &work_items_path,
        Some(&legacy_work_items_path),
    )?
    else {
        return Ok(None);
    };
    let pair_mismatch = || match transaction.external_commit.as_ref() {
        Some(external) => GwtError::ExternalWorkspacePathPairMismatch {
            operation_id: external.operation_id.clone(),
        },
        None => GwtError::Other(
            "external workspace recovery path pair does not match its project".into(),
        ),
    };
    if transaction.current_path != current_path
        || (transaction.work_items_path != work_items_path
            && transaction.work_items_path != legacy_work_items_path)
    {
        return Err(pair_mismatch());
    }
    let mut recovery = external_workspace_commit_recovery(&transaction)?;
    if transaction.work_items_path != work_items_path {
        ensure_supported_workspace_layout(&legacy_work_items_path)?;
        if !session_bound_paths_match(Some(&recovery.worktree_path), Some(work_event_root))? {
            return Err(pair_mismatch());
        }
        recovery.project_state_root = Some(project_state_root.to_path_buf());
    }
    Ok(Some(recovery))
}

fn external_workspace_commit_recovery(
    transaction: &PendingWorkspaceStateTransaction,
) -> Result<ExternalWorkspaceCommitRecovery> {
    let invalid =
        || GwtError::Other("external workspace recovery has ambiguous launch authority".into());
    let external = transaction.external_commit.as_ref().ok_or_else(invalid)?;
    let mut launches = transaction
        .events
        .iter()
        .filter(|event| matches!(event.kind, WorkEventKind::Start | WorkEventKind::Resume));
    let launch = launches.next().ok_or_else(invalid)?;
    if launches.next().is_some() {
        return Err(invalid());
    }
    let owner = launch
        .owner
        .as_ref()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(invalid)?;
    let session_id = launch
        .agent_session_id
        .as_ref()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(invalid)?;
    let worktree_path = launch
        .execution_container
        .as_ref()
        .and_then(|container| container.worktree_path.as_ref())
        .filter(|path| !path.as_os_str().is_empty())
        .ok_or_else(invalid)?;
    if launch.work_item_id.trim().is_empty() {
        return Err(invalid());
    }
    for event in &transaction.events {
        if std::ptr::eq(event, launch) {
            continue;
        }
        if !event.is_successor_supersession()
            || !session_bound_paths_match(
                event
                    .execution_container
                    .as_ref()
                    .and_then(|container| container.worktree_path.as_deref()),
                Some(worktree_path),
            )?
        {
            return Err(invalid());
        }
    }
    let receipt = load_external_workspace_commit_receipt(
        &transaction.current_path,
        &transaction.work_items_path,
        &external.operation_id,
    )?;
    let transaction_payload_hash = if let Some(receipt) = &receipt {
        let verified_hash = validate_external_workspace_receipt_transaction(receipt, transaction)?;
        if external.phase == ExternalWorkspaceCommitPhase::Committed
            && receipt.resolution == ExternalWorkspaceCommitResolution::Rejected
        {
            return Err(GwtError::Other(
                "committed external workspace marker has a rejected receipt".into(),
            ));
        }
        verified_hash
    } else {
        external_workspace_transaction_payload_hash(transaction)?
    };
    Ok(ExternalWorkspaceCommitRecovery {
        operation_id: external.operation_id.clone(),
        transaction_id: transaction
            .transaction_id
            .clone()
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(invalid)?,
        transaction_payload_hash,
        current_path: transaction.current_path.clone(),
        work_items_path: transaction.work_items_path.clone(),
        project_state_root: None,
        owner: owner.clone(),
        session_id: session_id.clone(),
        worktree_path: worktree_path.clone(),
        work_id: launch.work_item_id.clone(),
        resolution: if external.phase == ExternalWorkspaceCommitPhase::Committed {
            Some(ExternalWorkspaceCommitResolution::Committed)
        } else {
            receipt.map(|receipt| receipt.resolution)
        },
    })
}

/// Finish the exact audited publication, preserving every durable terminal
/// decision. An independently superseded, undecided launch is rejected.
/// Payload and scope are revalidated under the normal publication locks.
pub fn resolve_workspace_state_external_commit_recovery(
    recovery: &ExternalWorkspaceCommitRecovery,
) -> Result<ExternalWorkspaceCommitResolution> {
    validate_external_workspace_operation_id(&recovery.operation_id)?;
    let decision = match recovery.resolution {
        Some(ExternalWorkspaceCommitResolution::Committed) => {
            ExternalWorkspaceCommitDecision::Commit
        }
        None | Some(ExternalWorkspaceCommitResolution::Rejected) => {
            ExternalWorkspaceCommitDecision::Reject
        }
        Some(
            ExternalWorkspaceCommitResolution::Busy | ExternalWorkspaceCommitResolution::Missing,
        ) => {
            return Err(GwtError::Other(
                "external workspace recovery requires a terminal decision".into(),
            ));
        }
    };
    if let Some(project_state_root) = recovery.project_state_root.as_deref() {
        return resolve_legacy_external_workspace_commit(
            project_state_root,
            &recovery.worktree_path,
            &recovery.operation_id,
            decision,
            Some(recovery),
        );
    }
    let Some(_operation_lock) = try_acquire_external_workspace_operation_lock(
        &recovery.current_path,
        &recovery.work_items_path,
        &recovery.operation_id,
    )?
    else {
        return Ok(ExternalWorkspaceCommitResolution::Busy);
    };
    resolve_workspace_state_external_commit_at_locked_with_commit_hook_and_authority(
        &recovery.current_path,
        &recovery.work_items_path,
        &recovery.operation_id,
        decision,
        &[],
        None,
        None,
        Some(recovery),
        |_| Ok(()),
    )
}

fn validate_external_workspace_recovery_receipt(
    receipt: &ExternalWorkspaceCommitReceipt,
    expected: &ExternalWorkspaceCommitRecovery,
) -> Result<()> {
    if receipt.operation_id != expected.operation_id
        || receipt.current_path != expected.current_path
        || receipt.work_items_path != expected.work_items_path
        || receipt.transaction_id != expected.transaction_id
        || receipt.transaction_payload_hash != expected.transaction_payload_hash
    {
        return Err(GwtError::Other(
            "external workspace recovery receipt does not match its audited transaction".into(),
        ));
    }
    Ok(())
}

pub fn resolve_workspace_state_external_commit_at(
    current_path: &Path,
    work_items_path: &Path,
    operation_id: &str,
    decision: ExternalWorkspaceCommitDecision,
) -> Result<ExternalWorkspaceCommitResolution> {
    validate_external_workspace_operation_id(operation_id)?;
    let Some(_operation_lock) =
        try_acquire_external_workspace_operation_lock(current_path, work_items_path, operation_id)?
    else {
        return Ok(ExternalWorkspaceCommitResolution::Busy);
    };
    resolve_workspace_state_external_commit_at_locked(
        current_path,
        work_items_path,
        operation_id,
        decision,
    )
}

fn resolve_workspace_state_external_commit_at_locked(
    current_path: &Path,
    work_items_path: &Path,
    operation_id: &str,
    decision: ExternalWorkspaceCommitDecision,
) -> Result<ExternalWorkspaceCommitResolution> {
    resolve_workspace_state_external_commit_at_locked_with_commit_hook(
        current_path,
        work_items_path,
        operation_id,
        decision,
        &[],
        None,
        |_| Ok(()),
    )
}

fn resolve_workspace_state_external_commit_at_locked_with_commit_hook(
    current_path: &Path,
    work_items_path: &Path,
    operation_id: &str,
    decision: ExternalWorkspaceCommitDecision,
    additional_lock_targets: &[PathBuf],
    reconciliation_work_items_path: Option<&Path>,
    on_committed: impl FnMut(Option<&PendingWorkspaceStateTransaction>) -> Result<()>,
) -> Result<ExternalWorkspaceCommitResolution> {
    resolve_workspace_state_external_commit_at_locked_with_commit_hook_and_authority(
        current_path,
        work_items_path,
        operation_id,
        decision,
        additional_lock_targets,
        reconciliation_work_items_path,
        None,
        None,
        on_committed,
    )
}

#[allow(clippy::too_many_arguments)]
fn resolve_workspace_state_external_commit_at_locked_with_commit_hook_and_authority(
    current_path: &Path,
    work_items_path: &Path,
    operation_id: &str,
    decision: ExternalWorkspaceCommitDecision,
    additional_lock_targets: &[PathBuf],
    reconciliation_work_items_path: Option<&Path>,
    authority: Option<&ExternalWorkspaceCommitAuthority<'_>>,
    expected_recovery: Option<&ExternalWorkspaceCommitRecovery>,
    mut on_committed: impl FnMut(Option<&PendingWorkspaceStateTransaction>) -> Result<()>,
) -> Result<ExternalWorkspaceCommitResolution> {
    ensure_supported_workspace_layout(current_path)?;
    ensure_supported_workspace_layout(work_items_path)?;
    if let Some(path) = reconciliation_work_items_path {
        ensure_supported_workspace_layout(path)?;
    }

    let requested_resolution = match decision {
        ExternalWorkspaceCommitDecision::Commit => ExternalWorkspaceCommitResolution::Committed,
        ExternalWorkspaceCommitDecision::Reject => ExternalWorkspaceCommitResolution::Rejected,
    };
    let mut base_lock_targets = vec![
        current_path.with_file_name("works.json"),
        work_items_path.to_path_buf(),
    ];
    base_lock_targets.extend_from_slice(additional_lock_targets);
    base_lock_targets.sort();
    base_lock_targets.dedup();
    let base_marker_paths = vec![
        pending_workspace_state_transaction_path(current_path),
        pending_workspace_state_transaction_path_for_work_items(work_items_path),
    ];

    loop {
        let mut marker_paths = base_marker_paths.clone();
        marker_paths.extend(discover_pending_workspace_state_transaction_coordinators(
            &base_lock_targets,
        )?);
        marker_paths.sort();
        marker_paths.dedup();
        let discovered = find_pending_workspace_state_transaction(&marker_paths)?;
        let mut lock_targets = base_lock_targets.clone();
        if let Some(discovered) = discovered.as_ref() {
            lock_targets.push(discovered.current_path.with_file_name("works.json"));
            lock_targets.push(discovered.work_items_path.clone());
            marker_paths.extend(pending_workspace_state_transaction_paths(discovered));
        }
        lock_targets.sort();
        lock_targets.dedup();

        let outcome = with_workspace_work_items_locks(&lock_targets, || {
            marker_paths.extend(discover_pending_workspace_state_transaction_coordinators(
                &lock_targets,
            )?);
            marker_paths.sort();
            marker_paths.dedup();
            let Some(mut transaction) = find_pending_workspace_state_transaction(&marker_paths)?
            else {
                return match load_external_workspace_commit_receipt(
                    current_path,
                    work_items_path,
                    operation_id,
                )? {
                    Some(receipt) if receipt.resolution == requested_resolution => {
                        if let Some(expected) = expected_recovery {
                            validate_external_workspace_recovery_receipt(&receipt, expected)?;
                        }
                        if receipt.resolution == ExternalWorkspaceCommitResolution::Committed {
                            on_committed(None)?;
                        }
                        Ok(Some(receipt.resolution))
                    }
                    Some(receipt) => Err(GwtError::Other(format!(
                        "external workspace operation {operation_id} was already resolved as {:?}",
                        receipt.resolution
                    ))),
                    None if expected_recovery.is_some() => Err(GwtError::Other(
                        "external workspace recovery transaction disappeared without a matching receipt".into(),
                    )),
                    None => Ok(Some(ExternalWorkspaceCommitResolution::Missing)),
                };
            };
            let required_locks = [
                transaction.current_path.with_file_name("works.json"),
                transaction.work_items_path.clone(),
            ];
            if required_locks
                .iter()
                .any(|required| !lock_targets.iter().any(|locked| locked == required))
            {
                return Ok(None);
            }
            ensure_supported_workspace_layout(&transaction.current_path)?;
            ensure_supported_workspace_layout(&transaction.work_items_path)?;
            if let Some(path) = transaction.journal_path.as_deref() {
                ensure_supported_workspace_layout(path)?;
            }
            let Some(external_commit) = transaction.external_commit.as_ref() else {
                return Err(GwtError::Other(
                    "pending workspace state transaction is not externally coordinated".to_string(),
                ));
            };
            let external_phase = external_commit.phase;
            if external_commit.operation_id != operation_id {
                return Err(GwtError::Other(format!(
                    "pending workspace state transaction belongs to external operation {}, not {}",
                    external_commit.operation_id, operation_id
                )));
            }
            if transaction.current_path != current_path
                || transaction.work_items_path != work_items_path
            {
                return Err(GwtError::ExternalWorkspacePathPairMismatch {
                    operation_id: operation_id.to_string(),
                });
            }
            if let Some(authority) = authority {
                validate_external_workspace_commit_authority(&transaction, authority)?;
            }
            if let Some(expected) = expected_recovery {
                let mut observed = external_workspace_commit_recovery(&transaction)?;
                if observed
                    .resolution
                    .is_some_and(|decision| decision != requested_resolution)
                    || (expected.resolution.is_some() && observed.resolution.is_none())
                {
                    return Err(GwtError::Other(
                        "external workspace recovery terminal decision changed".into(),
                    ));
                }
                // A prior cancellation may have persisted its Reject receipt
                // before marker cleanup. The original undecided audit may retry.
                observed.resolution = expected.resolution;
                // Legacy routing was validated before taking the operation
                // lock; the exact marker pair is checked again above.
                observed.project_state_root = expected.project_state_root.clone();
                if observed != *expected {
                    return Err(GwtError::Other(
                        "external workspace recovery payload or launch authority changed".into(),
                    ));
                }
            }
            if decision == ExternalWorkspaceCommitDecision::Commit {
                let pending_reconciliation = transaction
                    .external_commit
                    .as_ref()
                    .and_then(|external| external.reconciliation_work_items_path.as_deref());
                match (pending_reconciliation, reconciliation_work_items_path) {
                    (Some(existing), Some(requested)) if existing != requested => {
                        return Err(GwtError::Other(format!(
                            "external workspace operation {operation_id} is bound to a different canonical reconciliation path"
                        )));
                    }
                    (Some(_), None) => {
                        return Err(GwtError::Other(format!(
                            "external workspace operation {operation_id} requires canonical reconciliation"
                        )));
                    }
                    (Some(_), Some(_)) | (None, None) => {}
                    (None, Some(reconciliation_path)) => {
                        transaction
                            .external_commit
                            .as_mut()
                            .expect("external metadata was checked above")
                            .reconciliation_work_items_path =
                            Some(reconciliation_path.to_path_buf());
                        write_workspace_state_transaction_markers(&transaction, false)?;
                    }
                }
            }
            match decision {
                ExternalWorkspaceCommitDecision::Commit => {
                    // The terminal external decision is durable before any
                    // Committed marker becomes visible. If the process dies
                    // during phase promotion, a reconciler can still recover
                    // the exact transaction rather than misclassifying it as
                    // a reusable/missing operation.
                    let receipt = persist_external_workspace_commit_receipt(
                        current_path,
                        work_items_path,
                        operation_id,
                        &transaction,
                        ExternalWorkspaceCommitResolution::Committed,
                    )?;
                    if external_phase == ExternalWorkspaceCommitPhase::Prepared {
                        transaction
                            .external_commit
                            .as_mut()
                            .expect("external metadata was checked above")
                            .phase = ExternalWorkspaceCommitPhase::Committed;
                        write_workspace_state_transaction_markers(&transaction, false)?;
                    }
                    on_committed(Some(&transaction))?;
                    if let Some(external) = transaction.external_commit.as_mut() {
                        external.reconciliation_work_items_path = None;
                    }
                    apply_workspace_state_transaction_locked(
                        &transaction.current_path,
                        &transaction,
                        true,
                        Some(&receipt),
                    )?;
                }
                ExternalWorkspaceCommitDecision::Reject => {
                    if external_phase == ExternalWorkspaceCommitPhase::Committed {
                        if let Some(receipt) = load_external_workspace_commit_receipt(
                            current_path,
                            work_items_path,
                            operation_id,
                        )? {
                            validate_external_workspace_receipt_transaction(
                                &receipt,
                                &transaction,
                            )?;
                            if receipt.resolution != requested_resolution {
                                return Err(GwtError::Other(format!(
                                    "external workspace operation {operation_id} was already resolved as {:?}",
                                    receipt.resolution
                                )));
                            }
                        }
                        return Err(GwtError::Other(format!(
                            "cannot reject committed external workspace operation {operation_id}"
                        )));
                    }
                    persist_external_workspace_commit_receipt(
                        current_path,
                        work_items_path,
                        operation_id,
                        &transaction,
                        ExternalWorkspaceCommitResolution::Rejected,
                    )?;
                    let coordinator_path =
                        pending_workspace_state_transaction_coordinator_path(&transaction);
                    let mut paths = pending_workspace_state_transaction_paths(&transaction);
                    paths.sort_by_key(|path| coordinator_path.as_ref() == Some(path));
                    remove_workspace_state_transaction_markers(&paths)?;
                }
            }
            Ok(Some(requested_resolution))
        })?;
        if let Some(resolution) = outcome {
            return Ok(resolution);
        }
    }
}

fn apply_workspace_state_transaction_locked(
    current_path: &Path,
    transaction: &PendingWorkspaceStateTransaction,
    recovering: bool,
    validated_receipt: Option<&ExternalWorkspaceCommitReceipt>,
) -> Result<()> {
    ensure_supported_workspace_layout(&transaction.current_path)?;
    ensure_supported_workspace_layout(&transaction.work_items_path)?;
    if let Some(path) = transaction.journal_path.as_deref() {
        ensure_supported_workspace_layout(path)?;
    }
    let local_close_path = workspace_transaction_local_close_path(transaction);
    if let Some(path) = local_close_path.as_deref() {
        validate_workspace_local_close_path(path)?;
    }

    if transaction
        .external_commit
        .as_ref()
        .is_some_and(|external| external.phase == ExternalWorkspaceCommitPhase::Prepared)
    {
        return Err(GwtError::Other(format!(
            "cannot publish unresolved external workspace operation {}",
            transaction
                .external_commit
                .as_ref()
                .expect("phase was checked")
                .operation_id
        )));
    }
    if transaction.current_path != current_path {
        return Err(GwtError::Other(format!(
            "workspace state transaction current path mismatch: {} != {}",
            transaction.current_path.display(),
            current_path.display()
        )));
    }
    if let Some(external_commit) = transaction.external_commit.as_ref() {
        debug_assert_eq!(
            external_commit.phase,
            ExternalWorkspaceCommitPhase::Committed
        );
        if let Some(expected) = validated_receipt {
            // The resolver proved the same locked payload before the callback.
            // Check that its durable receipt survived the callback intact.
            let observed = load_external_workspace_commit_receipt(
                &transaction.current_path,
                &transaction.work_items_path,
                &external_commit.operation_id,
            )?;
            if observed.as_ref() != Some(expected) {
                return Err(GwtError::Other(
                    "external workspace commit receipt changed before publication".into(),
                ));
            }
        } else {
            persist_external_workspace_commit_receipt(
                &transaction.current_path,
                &transaction.work_items_path,
                &external_commit.operation_id,
                transaction,
                ExternalWorkspaceCommitResolution::Committed,
            )?;
        }
    }
    if let Some(journal_path) = transaction.journal_path.as_deref() {
        if recovering {
            append_workspace_journal_entries_if_missing(
                journal_path,
                &transaction.journal_entries,
            )?;
        } else {
            for entry in &transaction.journal_entries {
                append_workspace_journal_entry_to_path(journal_path, entry)?;
            }
        }
    }
    if let Some(events_path) = transaction.events_path.as_deref() {
        if is_workspace_work_event_store_dir(events_path) {
            // v4 predates portable container paths. Recover already-staged
            // events under that contract, even when no shard was published.
            // New markers pass the strict writer checks before being staged.
            write_workspace_work_event_shards_to_dir_inner(
                events_path,
                &transaction.events,
                recovering && transaction.version == 4,
            )?;
        } else if recovering {
            // Compatibility: v1-v3 markers written before W-33 name a JSONL
            // file. Recover those exact markers with their historical
            // monolith append semantics and never reinterpret their path.
            append_workspace_work_events_if_missing(events_path, &transaction.events)?;
        } else {
            append_workspace_work_events_to_path(events_path, &transaction.events)?;
        }
    }
    if let Some(path) = local_close_path.as_deref() {
        // A tracked close is audit evidence; complete shared-source rebuilds
        // deliberately ignore it. Publish the same accepted event in the home
        // close stream before clearing this marker, including during recovery.
        let ids = transaction
            .events
            .iter()
            .filter(|event| event.kind == WorkEventKind::Done)
            .map(|event| event.id.as_str())
            .collect::<Vec<_>>();
        let existing = read_machine_local_close_events_with_ids(path, &ids)?;
        let mut missing = Vec::new();
        for event in transaction
            .events
            .iter()
            .filter(|event| event.kind == WorkEventKind::Done)
        {
            match existing.iter().find(|stored| stored.id == event.id) {
                Some(stored) if stored != event => {
                    return Err(GwtError::Other(format!(
                        "machine-local close event identity conflicts with transaction: {}",
                        event.id
                    )));
                }
                Some(_) => {}
                None => missing.push(event.clone()),
            }
        }
        append_workspace_work_events_to_path(path, &missing)?;
    }
    let may_write_current = !recovering
        || workspace_state_snapshot_matches_precondition(
            current_path,
            transaction.current_precondition.as_deref(),
        )?;
    if let Some(work_items) = transaction.work_items.as_ref() {
        let may_write = !recovering
            || workspace_state_snapshot_matches_precondition(
                &transaction.work_items_path,
                transaction.work_items_precondition.as_deref(),
            )?;
        if may_write {
            // A newer current snapshot may have attached a live Session to a
            // foreign Work. Its authority cannot be repaired from this older
            // transaction's liveness view, even when Works itself is unchanged.
            if may_write_current {
                record_launch_container_detachments_locked(transaction, work_items)?;
            }
            save_workspace_work_items_projection_to_path(&transaction.work_items_path, work_items)?;
        }
    }
    if may_write_current {
        save_workspace_projection_to_path_unlocked(current_path, &transaction.projection)?;
    }
    let coordinator_path = pending_workspace_state_transaction_coordinator_path(transaction);
    let mut marker_paths = pending_workspace_state_transaction_paths(transaction);
    marker_paths.sort_by_key(|path| coordinator_path.as_ref() == Some(path));
    remove_workspace_state_transaction_markers(&marker_paths)
}

fn is_workspace_work_event_store_dir(path: &Path) -> bool {
    path.ends_with(Path::new(".gwt").join("work").join("events"))
}

fn workspace_transaction_local_close_path(
    transaction: &PendingWorkspaceStateTransaction,
) -> Option<PathBuf> {
    transaction
        .events_path
        .as_deref()
        .filter(|path| is_workspace_work_event_store_dir(path))?;
    transaction
        .events
        .iter()
        .any(|event| event.kind == WorkEventKind::Done)
        .then(|| {
            transaction
                .work_items_path
                .with_file_name("work-events-closed.jsonl")
        })
}

fn validate_workspace_local_close_path(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        // HOME itself may be reached through a symlink. Check only the managed
        // project-state / project-hash / projects tail, or the injected parent
        // used by compatibility callers.
        let depth = if parent
            .file_name()
            .is_some_and(|name| name == "project-state")
        {
            3
        } else {
            1
        };
        for directory in parent.ancestors().take(depth) {
            match fs::symlink_metadata(directory) {
                Ok(metadata) if metadata.file_type().is_dir() => {}
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
                Ok(_) => {
                    return Err(std::io::Error::new(
                        ErrorKind::InvalidData,
                        format!(
                            "workspace local close parent is not a real directory: {}",
                            directory.display()
                        ),
                    )
                    .into())
                }
            }
        }
    }
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_file() => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
        Ok(_) => Err(std::io::Error::new(
            ErrorKind::InvalidData,
            format!(
                "workspace local close stream is not a regular file: {}",
                path.display()
            ),
        )
        .into()),
    }
}

fn workspace_state_transaction_version_for_events_path(events_path: Option<&Path>) -> u32 {
    match events_path {
        // Explicit path-injected compatibility callers keep producing a
        // recoverable legacy marker instead of mislabelling a monolith as the
        // v4 shard store.
        Some(path) if !is_workspace_work_event_store_dir(path) => 3,
        _ => WORKSPACE_STATE_TRANSACTION_VERSION,
    }
}

fn workspace_state_snapshot_matches_precondition(
    path: &Path,
    precondition: Option<&str>,
) -> Result<bool> {
    let Some(precondition) = precondition else {
        return Ok(true);
    };
    Ok(workspace_state_file_fingerprint(path)? == precondition)
}

fn existing_jsonl_ids(path: &Path) -> Result<HashSet<String>> {
    repair_jsonl_tail(path)?;
    let content = match fs::read(path) {
        Ok(content) => content,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(HashSet::new()),
        Err(error) => return Err(error.into()),
    };
    Ok(content
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .filter_map(|line| serde_json::from_slice::<serde_json::Value>(line).ok())
        .filter_map(|value| {
            value
                .get("id")
                .and_then(|id| id.as_str())
                .map(str::to_string)
        })
        .collect())
}

fn repair_jsonl_tail(path: &Path) -> Result<()> {
    let mut file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let Some((tail_start, tail)) = unterminated_jsonl_tail(&mut file)? else {
        return Ok(());
    };
    drop(file);
    if serde_json::from_slice::<serde_json::Value>(&tail).is_ok() {
        let mut file = fs::OpenOptions::new().append(true).open(path)?;
        file.write_all(b"\n")?;
        sync_file(&file, path)?;
    } else {
        // Truncation needs real write access: a Windows handle opened for
        // append carries only FILE_APPEND_DATA, so `set_len` would fail with
        // ERROR_ACCESS_DENIED there.
        let file = fs::OpenOptions::new().write(true).open(path)?;
        file.set_len(tail_start)?;
        sync_file(&file, path)?;
    }
    Ok(())
}

fn unterminated_jsonl_tail(
    file: &mut (impl Read + Seek),
) -> std::io::Result<Option<(u64, Vec<u8>)>> {
    let len = file.seek(SeekFrom::End(0))?;
    if len == 0 {
        return Ok(None);
    }
    file.seek(SeekFrom::Start(len - 1))?;
    let mut last = [0];
    file.read_exact(&mut last)?;
    if last[0] == b'\n' {
        return Ok(None);
    }
    let mut block = [0; 8192];
    let mut end = len - 1;
    let start = loop {
        if end == 0 {
            break 0;
        }
        let begin = end.saturating_sub(block.len() as u64);
        let chunk = &mut block[..(end - begin) as usize];
        file.seek(SeekFrom::Start(begin))?;
        file.read_exact(chunk)?;
        if let Some(index) = chunk.iter().rposition(|byte| *byte == b'\n') {
            break begin + index as u64 + 1;
        }
        end = begin;
    };
    file.seek(SeekFrom::Start(start))?;
    let mut tail = Vec::new();
    file.take(len - start).read_to_end(&mut tail)?;
    Ok(Some((start, tail)))
}

fn append_workspace_journal_entries_if_missing(
    path: &Path,
    entries: &[WorkspaceJournalEntry],
) -> Result<()> {
    let mut seen = existing_jsonl_ids(path)?;
    for entry in entries {
        if seen.insert(entry.id.clone()) {
            append_workspace_journal_entry_to_path(path, entry)?;
        }
    }
    Ok(())
}

pub(super) fn append_workspace_work_events_if_missing(
    path: &Path,
    events: &[WorkEvent],
) -> Result<()> {
    let mut seen = existing_jsonl_ids(path)?;
    let missing = events
        .iter()
        .filter(|event| seen.insert(event.id.clone()))
        .cloned()
        .collect::<Vec<_>>();
    append_workspace_work_events_to_path(path, &missing)
}

/// Append each event the log does not hold in exactly this form. Copies of one
/// event may name different checkouts, and a rebuild reads all of them.
pub(super) fn append_workspace_work_event_copies_if_missing(
    path: &Path,
    events: &[WorkEvent],
) -> Result<()> {
    repair_jsonl_tail(path)?;
    let held = read_machine_local_workspace_work_events_from_path_read_only(path)?;
    let mut copies: HashMap<&str, Vec<&WorkEvent>> = HashMap::new();
    for event in &held {
        copies.entry(&event.id).or_default().push(event);
    }
    let mut missing = Vec::new();
    for event in events {
        let copies = copies.entry(&event.id).or_default();
        if !copies.contains(&event) {
            copies.push(event);
            missing.push(event.clone());
        }
    }
    append_workspace_work_events_to_path(path, &missing)
}

/// Record PR delivery metadata under the caller's durable PR mutation lease.
///
/// The caller must hold the current owner/Session execution-binding lease
/// throughout this call. This narrowly scoped writer does not grant generic
/// cross-Work mutation authority or change the shared current projection.
/// Returns the shared event to certify, if one was written.
pub fn record_workspace_pr_metadata_for_execution(
    repo_path: &Path,
    owner: &str,
    session_id: &str,
    container: &WorkspaceExecutionContainerRef,
) -> Result<Option<WorkEvent>> {
    record_workspace_pr_metadata_for_execution_at(
        &gwt_workspace_work_items_path_for_repo_path(repo_path),
        &gwt_repo_local_work_events_dir(repo_path),
        owner,
        session_id,
        container,
    )
}

fn record_workspace_pr_metadata_for_execution_at(
    works_path: &Path,
    events_dir: &Path,
    owner: &str,
    session_id: &str,
    container: &WorkspaceExecutionContainerRef,
) -> Result<Option<WorkEvent>> {
    let refusal =
        || GwtError::Other("PR metadata target is missing, ambiguous, or unauthorized".into());
    if owner.trim().is_empty()
        || session_id.trim().is_empty()
        || container
            .branch
            .as_deref()
            .is_none_or(|v| v.trim().is_empty())
        || container.worktree_path.is_none()
        || container.pr_number.is_none_or(|number| number == 0)
        || container
            .pr_url
            .as_deref()
            .is_none_or(|v| v.trim().is_empty())
        || !matches!(
            container.pr_state.as_deref(),
            Some("OPEN" | "CLOSED" | "MERGED")
        )
    {
        return Err(refusal());
    }
    let canonical_worktree =
        canonical_session_bound_path(container.worktree_path.as_deref().ok_or_else(refusal)?)?;
    validate_workspace_work_event_store_path(events_dir)?;
    with_workspace_work_items_lock(works_path, || {
        let mut projection =
            load_workspace_work_items_from_path(works_path)?.ok_or_else(refusal)?;
        let local_events_path = works_path.with_file_name("work-events-closed.jsonl");
        let recovered_close_events = if container.pr_state.as_deref() == Some("MERGED") {
            validate_workspace_local_close_path(&local_events_path)?;
            recover_unprojected_workspace_work_events_locked(
                &mut projection,
                works_path,
                &local_events_path,
            )?
        } else {
            false
        };
        let mut matches = Vec::new();
        // A discarded Work row is inert history: it keeps its containers but
        // can never receive PR metadata, so it must not make a live row ambiguous.
        for (index, item) in projection
            .work_items
            .iter()
            .enumerate()
            .filter(|(_, item)| !item.discarded)
        {
            // SPEC #3590 FR-020: a stale Work of another owner or Session on
            // the same branch and worktree is not a candidate, so it cannot
            // make the delivering Session's own record ambiguous.
            if item.owner.as_deref() != Some(owner)
                || item
                    .agents
                    .iter()
                    .filter(|agent| agent.session_id == session_id)
                    .count()
                    != 1
            {
                continue;
            }
            for existing in &item.execution_containers {
                // Portable event paths have source-root provenance, not reader-CWD
                // authority. Only an absolute anchor can receive Session metadata.
                if !existing
                    .worktree_path
                    .as_deref()
                    .is_some_and(Path::is_absolute)
                {
                    continue;
                }
                if canonical_session_bound_branch(existing.branch.as_deref().unwrap_or_default())
                    == canonical_session_bound_branch(
                        container.branch.as_deref().unwrap_or_default(),
                    )
                    && session_bound_candidate_path_matches(
                        existing.worktree_path.as_deref(),
                        &canonical_worktree,
                    )?
                {
                    matches.push((index, existing));
                }
            }
        }
        let [(index, existing)] = matches.as_slice() else {
            return Err(refusal());
        };
        let item = &projection.work_items[*index];
        let mut updated = (*existing).clone();
        super::work_items::merge_workspace_pr_metadata(&mut updated, container);
        if **existing == updated {
            if recovered_close_events {
                save_workspace_work_items_projection_to_path(works_path, &projection)?;
            }
            return Ok(None);
        }
        let mut event = WorkEvent::new(WorkEventKind::Pr, item.id.clone(), UtcTimestamp::now());
        event.agent_session_id = Some(session_id.to_string());
        event.status_category = Some(item.status_category);
        event.execution_container = Some(updated);
        let local_refresh = projection.is_completed_pr_merge_refresh(&event);
        if projection.apply_event(event.clone()) == WorkEventApplyOutcome::RejectedSessionConflict {
            return Err(refusal());
        }
        if local_refresh {
            append_workspace_work_events_to_path(&local_events_path, std::slice::from_ref(&event))?;
        } else {
            write_workspace_work_event_shards_to_dir(events_dir, std::slice::from_ref(&event))?;
        }
        save_workspace_work_items_projection_to_path(works_path, &projection)?;
        Ok((!local_refresh).then_some(event))
    })
}

pub fn record_workspace_work_event(repo_path: &Path, event: WorkEvent) -> Result<()> {
    // Refuse a symlinked managed store path before either legacy projection or
    // event-log migration can create files through it.
    validate_workspace_work_event_store_path(&gwt_repo_local_work_events_dir(repo_path))?;
    let work_items_path = gwt_workspace_work_items_path_for_repo_path(repo_path);
    let events_dir = repo_local_work_event_store_dir_with_migration(repo_path)?;
    record_workspace_work_events_to_store(&work_items_path, &events_dir, vec![event])
}

fn record_workspace_work_events_to_store(
    work_items_path: &Path,
    events_dir: &Path,
    events: Vec<WorkEvent>,
) -> Result<()> {
    with_workspace_work_items_lock(work_items_path, || {
        let initial_updated_at = events
            .first()
            .map(|event| event.updated_at)
            .unwrap_or_else(UtcTimestamp::now);
        let mut projection = load_workspace_work_items_from_path(work_items_path)?
            .unwrap_or_else(|| WorkItemsProjection::empty(initial_updated_at));
        persist_workspace_work_events_to_store_locked(
            work_items_path,
            events_dir,
            &mut projection,
            events,
        )?;
        Ok(())
    })
}

pub fn record_workspace_work_event_paths(
    work_items_path: &Path,
    events_path: &Path,
    event: WorkEvent,
) -> Result<()> {
    record_workspace_work_events_paths(work_items_path, events_path, vec![event])
}

pub fn record_workspace_work_events_paths(
    work_items_path: &Path,
    events_path: &Path,
    events: Vec<WorkEvent>,
) -> Result<()> {
    with_workspace_work_items_lock(work_items_path, || {
        let initial_updated_at = events
            .first()
            .map(|event| event.updated_at)
            .unwrap_or_else(UtcTimestamp::now);
        let mut projection = load_workspace_work_items_from_path(work_items_path)?
            .unwrap_or_else(|| WorkItemsProjection::empty(initial_updated_at));
        persist_workspace_work_events_locked(
            work_items_path,
            events_path,
            &mut projection,
            events,
        )?;
        Ok(())
    })
}

/// Latest superseded Pause acceptance time per Work item in `events`. A Pause
/// is superseded when the stored projection already holds a newer
/// session-attachment event (Start/Claim/Resume/Split): the close was accepted
/// before that newer generation committed.
fn superseded_pause_cutoffs(
    projection: &WorkItemsProjection,
    events: &[WorkEvent],
) -> HashMap<String, UtcTimestamp> {
    let mut cutoffs: HashMap<String, UtcTimestamp> = HashMap::new();
    for pause in events
        .iter()
        .filter(|event| event.kind == WorkEventKind::Pause)
    {
        let superseded = projection
            .work_items
            .iter()
            .find(|item| item.id == pause.work_item_id)
            .is_some_and(|item| {
                item.events.iter().any(|event| {
                    event.updated_at > pause.updated_at
                        && workspace_event_establishes_session_attachment(event.kind)
                })
            });
        if superseded {
            let cutoff = cutoffs
                .entry(pause.work_item_id.clone())
                .or_insert(pause.updated_at);
            *cutoff = (*cutoff).max(pause.updated_at);
        }
    }
    cutoffs
}

/// Whether `event` belongs to a superseded Pause batch: the superseded Pause
/// itself, or a Board-ref Update stamped no later than that Pause. Any other
/// event for the same Work item (e.g. a genuinely newer Update in the same
/// batch) must still fold into the stored projection (PR #3787 review).
fn event_belongs_to_superseded_pause(
    event: &WorkEvent,
    cutoffs: &HashMap<String, UtcTimestamp>,
) -> bool {
    let Some(cutoff) = cutoffs.get(&event.work_item_id) else {
        return false;
    };
    match event.kind {
        WorkEventKind::Pause => event.updated_at <= *cutoff,
        WorkEventKind::Update => event.board_entry_id.is_some() && event.updated_at <= *cutoff,
        _ => false,
    }
}

fn persist_workspace_work_events_locked(
    work_items_path: &Path,
    events_path: &Path,
    projection: &mut WorkItemsProjection,
    events: Vec<WorkEvent>,
) -> Result<usize> {
    if events.is_empty() {
        return Ok(0);
    }
    // A pane-close worker may acquire the WorkItems lock only after a newer
    // Resume/Start has committed. Its Pause timestamp is the close acceptance
    // time, so retain the late event for audit but never regress the newer
    // producing projection. Only the superseded Pause and the Board-ref
    // Updates stamped with it are skipped; unrelated newer events in the same
    // batch still fold (PR #3787 review).
    let pause_cutoffs = superseded_pause_cutoffs(projection, &events);
    let mut candidate = projection.clone();
    for event in &events {
        if event_belongs_to_superseded_pause(event, &pause_cutoffs) {
            continue;
        }
        if candidate.apply_event(event.clone()) == WorkEventApplyOutcome::RejectedSessionConflict {
            return Ok(0);
        }
    }
    append_workspace_work_events_to_path(events_path, &events)?;
    *projection = candidate;
    save_workspace_work_items_projection_to_path(work_items_path, projection)?;
    Ok(events.len())
}

fn persist_workspace_work_events_to_store_locked(
    work_items_path: &Path,
    events_dir: &Path,
    projection: &mut WorkItemsProjection,
    events: Vec<WorkEvent>,
) -> Result<usize> {
    if events.is_empty() {
        return Ok(0);
    }
    let pause_cutoffs = superseded_pause_cutoffs(projection, &events);
    let mut candidate = projection.clone();
    for event in &events {
        if event_belongs_to_superseded_pause(event, &pause_cutoffs) {
            continue;
        }
        if candidate.apply_event(event.clone()) == WorkEventApplyOutcome::RejectedSessionConflict {
            return Ok(0);
        }
    }
    write_workspace_work_event_shards_to_dir(events_dir, &events)?;
    *projection = candidate;
    save_workspace_work_items_projection_to_path(work_items_path, projection)?;
    Ok(events.len())
}

/// SPEC-2359 Phase W-15 (FR-379/FR-381): one locally existing worktree as
/// reconcile input. `branch == None` (detached worktree) is never backfilled,
/// which encodes FR-381 — records are only generated for branches that have a
/// real working tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeReconcileSource {
    pub branch: Option<String>,
    pub worktree_path: PathBuf,
}

/// SPEC-2359 Phase W-15 (FR-380 idempotency / SC-255): pure decision step of
/// worktree reconciliation. Returns the `(canonical work id, source)` pairs
/// that still need a Backfill record. A source is skipped when any existing
/// item already covers it: matching id, matching execution-container branch
/// (compared via the canonical branch identity, so `origin/x` == `x`), or
/// matching worktree path. Terminal (Done/Discarded) items also match here,
/// which keeps closed Work closed (US-61 — backfill never re-opens).
pub fn worktree_sources_needing_backfill(
    projection: &WorkItemsProjection,
    project_root: &Path,
    sources: &[WorktreeReconcileSource],
) -> Vec<(String, WorktreeReconcileSource)> {
    // Every start asks this for every worktree, and a project keeps thousands
    // of Work records, so what they cover is worked out once (Issue #8631).
    let mut ids = HashSet::new();
    let mut branches = HashSet::new();
    let mut paths = Vec::new();
    for item in &projection.work_items {
        ids.insert(item.id.as_str());
        for container in &item.execution_containers {
            branches.extend(
                container
                    .branch
                    .as_deref()
                    .map(canonical_work_branch_identity),
            );
            paths.extend(container.worktree_path.as_deref());
        }
    }
    // Resolving a path asks the filesystem, and an id or a branch nearly
    // always answers first.
    let worktrees = std::cell::LazyCell::new(|| {
        paths
            .into_iter()
            .map(canonical_worktree_identity)
            .collect::<HashSet<_>>()
    });
    let mut pending: Vec<(String, WorktreeReconcileSource)> = Vec::new();
    for source in sources {
        let Some(branch) = source
            .branch
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        else {
            continue;
        };
        let Some(work_id) = canonical_work_id(project_root, Some(branch), None) else {
            continue;
        };
        let covered = ids.contains(work_id.as_str())
            || branches.contains(&canonical_work_branch_identity(branch))
            || worktrees.contains(&canonical_worktree_identity(&source.worktree_path));
        if covered || pending.iter().any(|(id, _)| *id == work_id) {
            continue;
        }
        pending.push((work_id, source.clone()));
    }
    pending
}

/// SPEC-2359 Phase W-15 (FR-380): record a single Backfill event for a
/// worktree that has no Work record. `status_category` stays `None` so a
/// re-ingested copy of this event (W-16 intake on another machine) cannot
/// regress a terminal item; the Idle surface state comes from the kind
/// mapping in `workspace_work_event_status`.
///
/// Issue #4479 AC-1: the owner the branch already names travels on the event,
/// so a Work materialized here is never created with `owner: null` while its
/// execution container points at an Issue branch.
pub fn record_workspace_backfill_event_paths(
    work_items_path: &Path,
    events_path: &Path,
    work_id: &str,
    branch: &str,
    worktree_path: &Path,
    updated_at: UtcTimestamp,
) -> Result<()> {
    let event = workspace_backfill_event(work_id, branch, worktree_path, updated_at);
    record_workspace_work_event_paths(work_items_path, events_path, event)
}

fn workspace_backfill_event(
    work_id: &str,
    branch: &str,
    worktree_path: &Path,
    updated_at: UtcTimestamp,
) -> WorkEvent {
    let mut event = WorkEvent::new(WorkEventKind::Backfill, work_id, updated_at);
    event.title = Some(branch.to_string());
    event.owner = work_owner_for_branch(branch);
    event.execution_container = Some(WorkspaceExecutionContainerRef {
        branch: Some(branch.to_string()),
        worktree_path: Some(worktree_path.to_path_buf()),
        pr_number: None,
        pr_url: None,
        pr_state: None,
    });
    event
}

/// Resolve the current Work lifetime without changing the branch's canonical
/// identity. Missing Work history retains the canonical ID for initial launch.
/// A malformed successor leaves its terminal predecessor authoritative; callers
/// creating a successor must also refuse an occupied successor ID.
pub fn current_work_id(
    projection: &WorkItemsProjection,
    project_root: &Path,
    branch: Option<&str>,
    worktree_path: Option<&Path>,
) -> Option<String> {
    current_work_id_for_launch(projection, project_root, branch, worktree_path, None)
        .ok()
        .flatten()
}

/// Resolve a launch's current Work using its independently proven owner.
/// Only authenticated launch coordinators may supply `launch_owner`: ordinary
/// readers must not acquire authority from an ownerless active tail.
pub fn current_work_id_for_launch(
    projection: &WorkItemsProjection,
    project_root: &Path,
    branch: Option<&str>,
    worktree_path: Option<&Path>,
    launch_owner: Option<&str>,
) -> Result<Option<String>> {
    let Some(canonical_id) = canonical_work_id(project_root, branch, worktree_path) else {
        return Ok(None);
    };
    Ok(Some(
        current_canonical_work_item(projection, project_root, &canonical_id, launch_owner, None)?
            .map(|item| item.id.clone())
            .unwrap_or(canonical_id),
    ))
}

fn current_canonical_work_item<'a>(
    projection: &'a WorkItemsProjection,
    project_root: &Path,
    canonical_id: &str,
    launch_owner: Option<&str>,
    mut ancestry: Option<&mut Vec<(String, String)>>,
) -> Result<Option<&'a WorkItem>> {
    let Some(mut current) = projection
        .work_items
        .iter()
        .find(|item| item.id == canonical_id)
    else {
        return Ok(None);
    };
    let owners_match = |left: &str, right: &str| {
        left == right
            || can_upgrade_work_owner(Some(left), Some(right))
            || can_upgrade_work_owner(Some(right), Some(left))
    };
    let validate_launch_owner = |item: &WorkItem| -> Result<()> {
        if let (Some(expected), Some(actual)) = (launch_owner, item.owner.as_deref()) {
            if !item.is_terminal() && !owners_match(expected, actual) {
                return Err(GwtError::Other(format!(
                    "Work {} owner mismatch: expected {expected}, actual {actual}",
                    item.id
                )));
            }
        }
        Ok(())
    };
    validate_launch_owner(current)?;
    let mut owner_anchor = current.owner.as_deref().or(launch_owner);
    let mut authoritative = current;
    // Follow identities and provenance, never recency: late predecessor
    // heartbeats remain part of its history and cannot make it current again.
    for _ in 0..projection.work_items.len() {
        if !current.is_terminal() {
            break;
        }
        let successor_id = successor_work_id(&current.id);
        let mut candidates = projection
            .work_items
            .iter()
            .filter(|item| item.id == successor_id);
        let Some(successor) = candidates.next() else {
            break;
        };
        validate_launch_owner(successor)?;
        let container_matches = |container: &WorkspaceExecutionContainerRef| {
            canonical_work_id(
                project_root,
                container.branch.as_deref(),
                container.worktree_path.as_deref(),
            )
            .as_deref()
                == Some(canonical_id)
        };
        // A durable detachment receipt may remove even the container added by
        // supersession. The exact authenticated audit still proves terminal
        // lineage; reading it must not restore the detached mutable refs.
        let supersession_container = successor.events.iter().find_map(|event| {
            (successor.is_terminal()
                && event.is_successor_supersession()
                && event.work_item_id == successor.id
                && event.related_work_item_id.as_deref() == Some(current.id.as_str()))
            .then_some(event.execution_container.as_ref())
            .flatten()
            .filter(|container| container_matches(container))
        });
        let detached_supersession_container =
            supersession_container.filter(|_| successor.execution_containers.is_empty());
        // Historical terminal rows may lack owner metadata. Keep the last
        // known owner across that gap, and only publish a later Work once its
        // owner agrees. An ownerless tail must not gain adoption authority.
        let owner_successor = successor.events.iter().any(|event| {
            event.is_owner_successor()
                && event.related_work_item_id.as_deref() == Some(current.id.as_str())
                && event.owner == successor.owner
                && event
                    .execution_container
                    .as_ref()
                    .is_some_and(container_matches)
        });
        let owner_matches = owner_successor
            // The registered PM may retire foreign historical occupancy.
            // Only the exact terminal audit can bridge that owner boundary;
            // the next lifetime still needs its own owner provenance.
            || supersession_container.is_some()
            || match (owner_anchor, successor.owner.as_deref()) {
                (Some(anchor), Some(owner)) => {
                    anchor == owner
                        || can_upgrade_work_owner(Some(anchor), Some(owner))
                        || can_upgrade_work_owner(Some(owner), Some(anchor))
                }
                (Some(_), None) => successor.is_terminal() || launch_owner.is_some(),
                (None, None) => true,
                (None, Some(owner)) => successor
                    .execution_containers
                    .iter()
                    .chain(detached_supersession_container)
                    .any(|container| {
                        container
                            .branch
                            .as_deref()
                            .and_then(work_owner_for_branch)
                            .is_some_and(|branch_owner| owners_match(&branch_owner, owner))
                    }),
            };
        if candidates.next().is_some()
            || !successor.related_work_item_ids.contains(&current.id)
            || !successor.events.iter().any(|event| {
                event.is_successor_lineage_anchor()
                    && (event.kind == WorkEventKind::Start || successor.is_terminal())
                    && event.related_work_item_id.as_deref() == Some(current.id.as_str())
            })
            || !owner_matches
            || (successor.execution_containers.is_empty()
                && detached_supersession_container.is_none())
            || !successor.execution_containers.iter().all(container_matches)
        {
            break;
        }
        if let Some(ancestry) = ancestry.as_mut() {
            ancestry.push((successor.id.clone(), current.id.clone()));
        }
        current = successor;
        if launch_owner.is_some() || successor.owner.is_some() || owner_anchor.is_none() {
            authoritative = successor;
            owner_anchor = launch_owner.or(successor.owner.as_deref());
        }
    }
    Ok(Some(authoritative))
}

/// #3065: find the Work item that owns a given execution container. The
/// match mirrors the backfill coverage rule: canonical work id, canonical
/// branch identity (`origin/x` == `x`), or canonical worktree path. Used to
/// source the Workspace Resume context from the resumed Work itself instead
/// of the repo-shared current projection (whose identity may belong to a
/// different Work). A canonical Work's validated successor chain takes
/// precedence over container-matching historical rows.
pub fn find_work_item_for_container<'a>(
    projection: &'a WorkItemsProjection,
    project_root: &Path,
    branch: Option<&str>,
    worktree_path: Option<&Path>,
) -> Option<&'a WorkItem> {
    let branch = branch.map(str::trim).filter(|value| !value.is_empty());
    let canonical_id = canonical_work_id(project_root, branch, worktree_path);
    if let Some(current) = canonical_id.as_deref().and_then(|id| {
        current_canonical_work_item(projection, project_root, id, None, None)
            .ok()
            .flatten()
    }) {
        return Some(current);
    }
    let branch_identity = branch.map(canonical_work_branch_identity);
    let worktree_identity = worktree_path.map(canonical_worktree_identity);
    let matched = projection.work_items.iter().find(|item| {
        canonical_id
            .as_deref()
            .is_some_and(|work_id| item.id == work_id)
            || item.execution_containers.iter().any(|container| {
                branch_identity.as_deref().is_some_and(|identity| {
                    container.branch.as_deref().is_some_and(|existing| {
                        canonical_work_branch_identity(existing) == identity
                    })
                }) || worktree_identity.as_deref().is_some_and(|identity| {
                    container
                        .worktree_path
                        .as_deref()
                        .is_some_and(|existing| canonical_worktree_identity(existing) == identity)
                })
            })
    })?;
    // A path-only lookup derives a worktree ID, while branch-backed history
    // uses the branch ID. Resolve that same lifetime after the legacy match.
    current_canonical_work_item(
        projection,
        project_root,
        &workspace_group_key_for_item(project_root, matched),
        None,
        None,
    )
    .ok()
    .flatten()
    .or(Some(matched))
}

/// SPEC-2359 Phase W-15 (FR-379/FR-380): reconcile locally existing worktrees
/// against the Work records and backfill the missing ones. Each Backfill
/// event is appended to the *owning worktree's* repo-local event log
/// (`<worktree>/.gwt/work/events.jsonl`) so it travels with that branch, and
/// applied to the shared home works projection. Returns the number of
/// backfilled worktrees.
pub fn reconcile_worktree_work_items_paths(
    work_items_path: &Path,
    project_root: &Path,
    sources: &[WorktreeReconcileSource],
    now: UtcTimestamp,
) -> Result<usize> {
    let projection = load_workspace_work_items_from_path(work_items_path)?
        .unwrap_or_else(|| WorkItemsProjection::empty(now));
    let pending = worktree_sources_needing_backfill(&projection, project_root, sources);
    for (_, source) in &pending {
        if source.branch.is_some() {
            validate_workspace_work_event_store_path(&gwt_repo_local_work_events_dir(
                &source.worktree_path,
            ))?;
        }
    }
    for (work_id, source) in &pending {
        let Some(branch) = source.branch.as_deref() else {
            continue;
        };
        let _ = migrate_repo_local_legacy_work_events(&source.worktree_path)?;
        let events_dir = gwt_repo_local_work_events_dir(&source.worktree_path);
        // FR-403: the baseline timestamp is the worktree's last real activity
        // — the HEAD committer time for git worktrees (directory mtime is
        // polluted by unrelated writes such as the backfill itself creating
        // `.gwt/`), falling back to the directory mtime and finally to `now`.
        // Reconciliation runs at bootstrap/open (not on the projection build
        // hot path), so one git spawn per newly backfilled worktree is fine.
        let baseline = worktree_head_commit_time(&source.worktree_path)
            .or_else(|| {
                fs::metadata(&source.worktree_path)
                    .and_then(|metadata| metadata.modified())
                    .map(UtcTimestamp::from)
                    .ok()
            })
            .unwrap_or(now)
            .min(now);
        let event = workspace_backfill_event(work_id, branch, &source.worktree_path, baseline);
        record_workspace_work_events_to_store(work_items_path, &events_dir, vec![event])?;
    }
    Ok(pending.len())
}

/// HEAD committer time of a git worktree (`git log -1 --format=%ct`).
/// Returns `None` for non-repositories or unborn branches.
fn worktree_head_commit_time(worktree_path: &Path) -> Option<UtcTimestamp> {
    let output = crate::process::hidden_command("git")
        .arg("-C")
        .arg(worktree_path)
        .args(["log", "-1", "--format=%ct"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let seconds: i64 = String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .ok()?;
    UtcTimestamp::from_unix_seconds(seconds)
}

/// SPEC-2359 Phase W-16 (FR-393): decompose legacy mega-items. The pre-W-12
/// implementation keyed journal/board events to the projection's single UUID
/// (or `workspace-<millis>`), fusing dozens of branches and thousands of
/// sessions into one Work record. Each event still carries its own
/// `execution_container.branch`, so any item whose events span two or more
/// canonical branch identities is re-keyed here: its events are replayed per
/// branch into canonical branch-derived items (`canonical_work_id`), titles
/// and agents follow each branch's events, and the legacy shell (including
/// branchless heartbeat events) is dropped. A Work keyed by its own branch or
/// Session keeps its branchless events: a completion records no branch.
/// Canonical/per-session items have a single branch, so a second run finds
/// nothing to decompose (idempotent — no marker file needed). Returns the
/// number of decomposed legacy items.
pub fn decompose_legacy_multi_branch_work_items_paths(
    work_items_path: &Path,
    project_root: &Path,
) -> Result<usize> {
    with_workspace_work_items_lock(work_items_path, || {
        decompose_legacy_multi_branch_work_items_paths_locked(work_items_path, project_root)
    })
}

fn decompose_legacy_multi_branch_work_items_paths_locked(
    work_items_path: &Path,
    project_root: &Path,
) -> Result<usize> {
    let Some(mut projection) = load_workspace_work_items_from_path(work_items_path)? else {
        return Ok(0);
    };
    let mut decomposed = 0usize;
    let mut replacement: Vec<WorkItem> = Vec::new();
    let mut pending_events: Vec<WorkEvent> = Vec::new();
    // Events that name no branch and follow the last one that did.
    let mut guessed_events: Vec<WorkEvent> = Vec::new();
    for mut item in projection.work_items.drain(..) {
        let mut branch_identities: Vec<String> = Vec::new();
        for event in &item.events {
            if let Some(branch) = event
                .execution_container
                .as_ref()
                .and_then(|container| container.branch.as_deref())
                .map(canonical_work_branch_identity)
            {
                if !branch_identities.contains(&branch) {
                    branch_identities.push(branch);
                }
            }
        }
        if branch_identities.len() < 2 {
            replacement.push(item);
            continue;
        }
        decomposed += 1;
        // A Work keyed by one of its branches, or by its Session, names what a
        // branchless event is about. Only the legacy shell fused unrelated
        // Works, so only its branchless events are dropped with it.
        let own_branch_work = branch_identities.iter().any(|branch| {
            canonical_work_id(project_root, Some(branch), None).as_deref() == Some(&item.id)
        });
        let session_work = item.id.starts_with("work-session-");
        // Only the newest events of a long Work are still here; its title, its
        // owner and what else came before them are kept in the Work itself. It
        // cannot be built again from the rest, so just the others leave it.
        if own_branch_work && item.events_compacted_through().is_some() {
            let id = item.id.clone();
            let (own, others) = std::mem::take(&mut item.events)
                .into_iter()
                .partition::<Vec<_>, _>(|event| {
                    event
                        .execution_container
                        .as_ref()
                        .and_then(|container| container.branch.as_deref())
                        .is_none_or(|branch| {
                            canonical_work_id(project_root, Some(branch), None).as_ref()
                                == Some(&id)
                        })
                });
            item.events = own;
            pending_events.extend(others.into_iter().filter_map(|mut event| {
                let container = event.execution_container.as_ref()?;
                event.work_item_id =
                    canonical_work_id(project_root, container.branch.as_deref(), None)?;
                Some(event)
            }));
            replacement.push(item);
            continue;
        }
        let mut events = item.events.iter().collect::<Vec<_>>();
        events.sort_by_key(|event| event.updated_at);
        let mut last_branch_work_id = None;
        for event in events {
            let branch = event
                .execution_container
                .as_ref()
                .and_then(|container| container.branch.as_deref());
            let work_id = match branch {
                Some(branch) => {
                    let work_id = canonical_work_id(project_root, Some(branch), None);
                    last_branch_work_id.clone_from(&work_id);
                    work_id
                }
                None if own_branch_work => Some(item.id.clone()),
                None if session_work => last_branch_work_id.clone(),
                None => None,
            };
            let Some(work_id) = work_id else {
                continue;
            };
            let mut event = event.clone();
            event.work_item_id = work_id;
            if branch.is_none() && !own_branch_work {
                guessed_events.push(event);
            } else {
                pending_events.push(event);
            }
        }
    }
    if decomposed == 0 {
        projection.work_items = replacement;
        return Ok(0);
    }
    // A Work that has a record of its own knows best whether it is over: a
    // completion that names no branch does not end it.
    guessed_events.retain(|event| !replacement.iter().any(|item| item.id == event.work_item_id));
    pending_events.extend(guessed_events);
    pending_events.sort_by_key(|event| event.updated_at);
    projection.work_items = replacement;
    for event in pending_events {
        projection.apply_past_event(event);
    }
    projection.updated_at = UtcTimestamp::now();
    save_workspace_work_items_projection_to_path(work_items_path, &projection)?;
    Ok(decomposed)
}

/// Convenience wrapper resolving the home works projection for `repo_path`
/// (with the legacy migration applied), then delegating to
/// [`decompose_legacy_multi_branch_work_items_paths`].
pub fn decompose_legacy_multi_branch_work_items(repo_path: &Path) -> Result<usize> {
    let work_items_path = gwt_workspace_work_items_path_for_repo_path(repo_path);
    decompose_legacy_multi_branch_work_items_paths(&work_items_path, repo_path)
}

/// Convenience wrapper resolving the home works projection for `repo_path`
/// (with the legacy migration applied), then delegating to
/// [`reconcile_worktree_work_items_paths`].
pub fn reconcile_worktree_work_items(
    repo_path: &Path,
    sources: &[WorktreeReconcileSource],
    now: UtcTimestamp,
) -> Result<usize> {
    let work_items_path = gwt_workspace_work_items_path_for_repo_path(repo_path);
    reconcile_worktree_work_items_paths(&work_items_path, repo_path, sources, now)
}

/// #3065: report of one resume-owner-bleed repair pass.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ResumeOwnerBleedRepairReport {
    /// Resume events whose stamped identity fields were cleared.
    pub sanitized_events: usize,
    /// Whether the shared current projection's identity was cleared.
    pub cleared_current: bool,
    /// Stray agents pruned from the shared current projection.
    pub pruned_current_agents: usize,
}

impl ResumeOwnerBleedRepairReport {
    pub fn changed(&self) -> bool {
        self.sanitized_events > 0 || self.cleared_current || self.pruned_current_agents > 0
    }
}

/// #3065: minimum number of distinct branches sharing one identical resume
/// payload before it is treated as a bleed signature. Successive Work
/// lifetimes of one branch legitimately retain the same resume payload.
/// Work items without a branch remain distinct because their shared authority
/// cannot be proven.
const RESUME_OWNER_BLEED_MIN_ITEMS: usize = 3;

fn resume_bleed_key(event: &WorkEvent) -> Option<(String, String, String)> {
    if event.kind != WorkEventKind::Resume {
        return None;
    }
    let owner = event
        .owner
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())?;
    let title = event.title.as_deref().map(str::trim).unwrap_or("");
    let next_action = event.next_action.as_deref().map(str::trim).unwrap_or("");
    Some((
        title.to_string(),
        owner.to_string(),
        next_action.to_string(),
    ))
}

/// The Issue number a Work owner label names (`Issue #42`, `SPEC-42`).
fn work_owner_issue_number(owner: &str) -> Option<u64> {
    owner
        .rsplit(|character: char| !character.is_ascii_digit())
        .next()?
        .parse()
        .ok()
}

/// #3065: the contaminated identity pair carried by one bleed event —
/// `(title, owner)`, both trimmed, owner non-empty.
fn bleed_identity_pair(event: &WorkEvent) -> Option<(String, String)> {
    let owner = event
        .owner
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())?;
    let title = event.title.as_deref().map(str::trim).unwrap_or("");
    Some((title.to_string(), owner.to_string()))
}

/// #3065: detection-based, idempotent repair for the resume owner bleed.
/// Detection: an identical (title, owner, next_action) resume payload stamped
/// onto `RESUME_OWNER_BLEED_MIN_ITEMS`+ distinct branches (or branchless Work
/// items). Sanitization,
/// in two strengths:
///
/// - events carrying a contaminated (title, owner) identity pair — the same
///   shared-projection snapshot also leaked through pause / update stamps —
///   have ALL identity fields cleared;
/// - events carrying a contaminated owner VALUE with a different title (the
///   update/done/pause leak stamped the poisoned owner alongside an
///   agent-authored title) lose only their owner.
///
/// Event ids are kept so the intake dedup still skips re-ingestion, and the
/// Work items are re-folded from their events. The shared current projection
/// is cleared when its (title, owner) pair carries the contamination (full
/// clear) or its owner value alone does (owner-only clear). Agent assignments
/// without a matching WorkItem Session reference are pruned from the projection in
/// the same pass. Runs after every work-events ingest; converges to a no-op
/// once the data is clean.
pub fn repair_resume_owner_bleed_paths(
    work_items_path: &Path,
    current_projection_path: &Path,
    now: UtcTimestamp,
) -> Result<ResumeOwnerBleedRepairReport> {
    with_workspace_current_and_work_items_lock(current_projection_path, work_items_path, || {
        repair_resume_owner_bleed_paths_locked(work_items_path, current_projection_path, now)
    })
}

fn repair_resume_owner_bleed_paths_locked(
    work_items_path: &Path,
    current_projection_path: &Path,
    now: UtcTimestamp,
) -> Result<ResumeOwnerBleedRepairReport> {
    use std::collections::HashSet;

    let mut report = ResumeOwnerBleedRepairReport::default();
    let Some(mut works) = load_workspace_work_items_from_path(work_items_path)? else {
        return Ok(report);
    };

    // current.json contains assignments for every Work in the repository.
    // Repairing the selected Work's metadata must not revoke another Work's
    // Session authority. Capture references before the event rebuild drains
    // the projection; liveness cleanup belongs to the runtime's live set.
    let assignments: HashMap<String, HashSet<String>> = works
        .work_items
        .iter()
        .map(|item| {
            (
                item.id.clone(),
                item.agents
                    .iter()
                    .map(|agent| agent.session_id.clone())
                    .collect(),
            )
        })
        .collect();

    let mut stamped: HashMap<(String, String, String), HashSet<String>> = HashMap::new();
    for item in &works.work_items {
        // Issue #5288: a reopened owner can have many Done successors on the
        // same branch. Counting their IDs erased the whole chain's owners and
        // made ordinary canonical lookup fall back to the terminal root.
        let identity = item
            .execution_containers
            .iter()
            .filter_map(|container| container.branch.as_deref())
            .map(str::trim)
            .find(|branch| !branch.is_empty())
            .map(|branch| format!("branch:{}", canonical_work_branch_identity(branch)))
            .unwrap_or_else(|| format!("work:{}", item.id));
        let own_issue = item
            .execution_containers
            .iter()
            .filter_map(|container| container.branch.as_deref())
            .find_map(super::identity::issue_number_in_work_branch);
        for event in &item.events {
            if let Some(key) = resume_bleed_key(event) {
                // A branch minted for this very Issue proves the owner.
                if own_issue.is_some() && own_issue == work_owner_issue_number(&key.1) {
                    continue;
                }
                stamped.entry(key).or_default().insert(identity.clone());
            }
        }
    }
    let contaminated_pairs: HashSet<(String, String)> = stamped
        .into_iter()
        .filter(|(_, items)| items.len() >= RESUME_OWNER_BLEED_MIN_ITEMS)
        .map(|((title, owner, _), _)| (title, owner))
        .collect();
    let contaminated_owners: HashSet<String> = contaminated_pairs
        .iter()
        .map(|(_, owner)| owner.clone())
        .collect();

    if !contaminated_pairs.is_empty() {
        let mut sanitized = 0usize;
        for event in works
            .work_items
            .iter_mut()
            .flat_map(|item| item.events.iter_mut())
        {
            let Some(pair) = bleed_identity_pair(event) else {
                continue;
            };
            if contaminated_pairs.contains(&pair) {
                event.title = None;
                event.intent = None;
                event.summary = None;
                event.owner = None;
                event.next_action = None;
                sanitized += 1;
            } else if contaminated_owners.contains(&pair.1) {
                event.owner = None;
                sanitized += 1;
            }
        }
        // Issue #8121: a compacted Work holds only the newest inline events;
        // its fields are the fold of the whole history. Folding every Work
        // from its inline events alone dropped that state and the compaction
        // boundary of every compacted Work, and the next close recovery then
        // folded the entire machine-local history again. The intake refold
        // replays the sanitized events onto each compacted Work's own base.
        // The identity already folded into such a base stays as it is: the
        // events that set it are gone.
        let rebuilt = crate::work_events_intake::refold_work_events_projection(&works, Vec::new())?;
        save_workspace_work_items_projection_to_path(work_items_path, &rebuilt)?;
        report.sanitized_events = sanitized;
    }

    let Some(mut current) = load_workspace_projection_from_path(current_projection_path)? else {
        return Ok(report);
    };
    let mut current_changed = false;
    let current_pair = (
        current.title.trim().to_string(),
        current
            .owner
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .to_string(),
    );
    if !current_pair.1.is_empty() && contaminated_pairs.contains(&current_pair) {
        current.title = "Work".to_string();
        current.owner = None;
        current.summary = None;
        current.next_action = None;
        current.status_category = WorkspaceStatusCategory::Idle;
        current.status_text = "No active work".to_string();
        current.updated_at = now;
        report.cleared_current = true;
        current_changed = true;
    } else {
        if !current_pair.1.is_empty() && contaminated_owners.contains(&current_pair.1) {
            // The title drifted (agent-authored) but the owner value is the
            // contaminated one — drop only the owner.
            current.owner = None;
            current.updated_at = now;
            report.cleared_current = true;
            current_changed = true;
        }
    }
    let before = current.agents.len();
    current.agents.retain(|agent| {
        agent.workspace_id.as_deref().is_none_or(|work_id| {
            assignments
                .get(work_id)
                .is_some_and(|sessions| sessions.contains(&agent.session_id))
        })
    });
    let pruned = before - current.agents.len();
    if pruned > 0 {
        report.pruned_current_agents = pruned;
        current.updated_at = now;
        current_changed = true;
    }
    if current_changed {
        save_workspace_projection_to_path_unlocked(current_projection_path, &current)?;
    }
    Ok(report)
}

/// #3065: repo-path wrapper for [`repair_resume_owner_bleed_paths`] resolving
/// the canonical home-projection paths.
pub fn repair_resume_owner_bleed_for_repo(
    repo_path: &Path,
    now: UtcTimestamp,
) -> Result<ResumeOwnerBleedRepairReport> {
    let work_items_path = gwt_workspace_work_items_path_for_repo_path(repo_path);
    let current_path = gwt_workspace_projection_path_for_repo_path(repo_path);
    repair_resume_owner_bleed_paths(&work_items_path, &current_path, now)
}

/// SPEC-2359 Phase W-12 Slice 5a (FR-350): record a `Pause` work event so a
/// Work whose owning agent session stopped is retained in the work history
/// (and on the Work surface) until the user explicitly closes it. `work_item_id`
/// is the session-derived canonical Work id (`work-session-<session_id>`), which
/// matches the live-agent grouping id so a later resume dedupes to one row.
/// Idempotent for already-closed (Done) Work: the `apply_event` Done-preservation
/// keeps a terminal Work terminal because the Pause event carries no explicit
/// `status_category`.
#[allow(clippy::too_many_arguments)]
pub fn record_workspace_work_paused_event_paths(
    work_items_path: &Path,
    events_path: &Path,
    work_item_id: &str,
    title: Option<&str>,
    summary: Option<&str>,
    owner: Option<&str>,
    board_refs: &[String],
    execution_container: Option<WorkspaceExecutionContainerRef>,
    agent_session_id: Option<&str>,
    updated_at: UtcTimestamp,
) -> Result<()> {
    let mut event = WorkEvent::new(WorkEventKind::Pause, work_item_id, updated_at);
    event.title = non_empty_clone(title);
    event.summary = non_empty_clone(summary);
    event.owner = non_empty_clone(owner);
    event.agent_session_id = non_empty_clone(agent_session_id);
    event.execution_container = execution_container;
    // Pause must not regress a terminal Work, so leave status_category implicit;
    // record the board refs (if any) so the retained row keeps its provenance.
    // A Work retains only its newest refs, and those it already holds were
    // recorded by an earlier event: rewriting the whole list on every stop
    // grew the close log by hundreds of rows per Pause (Issue #8121).
    let board_refs = board_refs
        .iter()
        .filter_map(|board_ref| non_empty_clone(Some(board_ref.as_str())))
        .collect::<Vec<_>>();
    let retained_from = board_refs
        .len()
        .saturating_sub(super::work_items::MAX_WORK_BOARD_REFS);
    with_workspace_work_items_lock(work_items_path, || {
        let mut projection = load_workspace_work_items_from_path(work_items_path)?
            .unwrap_or_else(|| WorkItemsProjection::empty(updated_at));
        let held = projection
            .work_items
            .iter()
            .find(|item| item.id == work_item_id)
            .map(|item| item.board_refs.as_slice())
            .unwrap_or_default();
        let mut events = board_refs[retained_from..]
            .iter()
            .filter(|board_ref| !held.contains(board_ref))
            .map(|board_ref| {
                let mut ref_event = WorkEvent::new(WorkEventKind::Update, work_item_id, updated_at);
                ref_event.board_entry_id = Some(board_ref.clone());
                ref_event
            })
            .collect::<Vec<_>>();
        events.push(event);
        persist_workspace_work_events_locked(
            work_items_path,
            events_path,
            &mut projection,
            events,
        )?;
        Ok(())
    })
}

/// SPEC-2359 Phase W-12 Slice 5a (FR-350): convenience wrapper resolving the
/// project-scoped work_items and close-event paths from `repo_path` and
/// invoking [`record_workspace_work_paused_event_paths`].
///
/// SPEC-2359 Phase W-15 (FR-384): Pause is a close-kind event, so it is
/// home-persisted only (`work-events-closed.jsonl`) and never enters the
/// git-tracked repo-local log.
#[allow(clippy::too_many_arguments)]
pub fn record_workspace_work_paused_event(
    repo_path: &Path,
    work_item_id: &str,
    title: Option<&str>,
    summary: Option<&str>,
    owner: Option<&str>,
    board_refs: &[String],
    execution_container: Option<WorkspaceExecutionContainerRef>,
    agent_session_id: Option<&str>,
    updated_at: UtcTimestamp,
) -> Result<()> {
    let work_items_path = gwt_workspace_work_items_path_for_repo_path(repo_path);
    let events_path = gwt_workspace_work_events_closed_path_for_repo_path(repo_path);
    record_workspace_work_paused_event_paths(
        &work_items_path,
        &events_path,
        work_item_id,
        title,
        summary,
        owner,
        board_refs,
        execution_container,
        agent_session_id,
        updated_at,
    )
}

/// SPEC-2359 US-37 / FR-117..FR-120: Emit a single Done `WorkEvent`
/// for `work_item_id` iff its current projection is not terminal. This is the
/// canonical write path for auto-done emission from PR merge detection,
/// user-confirmed cleanup, and startup retroactive migration. A Work that was
/// explicitly reopened after an earlier Done may receive a new Done event;
/// retries while it remains terminal are idempotent noops.
pub fn emit_workspace_done_event_if_absent_paths(
    work_items_path: &Path,
    events_path: &Path,
    work_item_id: &str,
    updated_at: UtcTimestamp,
) -> Result<bool> {
    let mut event = WorkEvent::new(WorkEventKind::Done, work_item_id, updated_at);
    event.status_category = Some(WorkspaceStatusCategory::Done);
    emit_workspace_terminal_event_if_absent_paths(work_items_path, events_path, event)
}

/// SPEC-2359 US-37 / FR-117..FR-120: Convenience wrapper resolving the
/// project-scoped work_items and work_events paths from `repo_path` and
/// invoking [`emit_workspace_done_event_if_absent_paths`].
/// SPEC-2359 Phase W-15 (FR-384): Done is a close-kind event — home-persisted
/// only, never written to the git-tracked repo-local log.
pub fn emit_workspace_done_event_if_absent(
    repo_path: &Path,
    work_item_id: &str,
    updated_at: UtcTimestamp,
) -> Result<bool> {
    emit_workspace_done_event_if_absent_paths(
        &gwt_workspace_work_items_path_for_repo_path(repo_path),
        &gwt_workspace_work_events_closed_path_for_repo_path(repo_path),
        work_item_id,
        updated_at,
    )
}

/// SPEC-2359 Phase W-12 Slice 4 (FR-352): Emit a single Discard
/// `WorkEvent` for `work_item_id` iff the Work is not already
/// terminal (Done or already Discarded). This is the canonical write path for a
/// user-initiated Discard close from the Work surface. Returns `Ok(true)` when
/// a new Discard event was appended, `Ok(false)` when the Work was already
/// terminal (idempotent noop so a re-close does nothing).
pub fn emit_workspace_discard_event_if_absent_paths(
    work_items_path: &Path,
    events_path: &Path,
    work_item_id: &str,
    updated_at: UtcTimestamp,
) -> Result<bool> {
    let event = WorkEvent::new(WorkEventKind::Discard, work_item_id, updated_at);
    emit_workspace_terminal_event_if_absent_paths(work_items_path, events_path, event)
}

/// SPEC-2359 Phase W-12 Slice 4 (FR-352): Convenience wrapper resolving the
/// project-scoped work_items and work_events paths from `repo_path` and
/// invoking [`emit_workspace_discard_event_if_absent_paths`].
/// SPEC-2359 Phase W-15 (FR-384): Discard is a close-kind event —
/// home-persisted only, never written to the git-tracked repo-local log.
pub fn emit_workspace_discard_event_if_absent(
    repo_path: &Path,
    work_item_id: &str,
    updated_at: UtcTimestamp,
) -> Result<bool> {
    emit_workspace_discard_event_if_absent_paths(
        &gwt_workspace_work_items_path_for_repo_path(repo_path),
        &gwt_workspace_work_events_closed_path_for_repo_path(repo_path),
        work_item_id,
        updated_at,
    )
}

/// Resolve the latest Session assignment and emit Done while holding the
/// Work projection transaction lock. `legacy_work_item_id` is used only when
/// no Session row exists; an explicit Unassigned row disables fallback.
#[allow(clippy::too_many_arguments)]
pub fn emit_workspace_done_event_for_session_paths(
    current_path: &Path,
    work_items_path: &Path,
    events_path: &Path,
    session_id: &str,
    legacy_work_item_id: &str,
    updated_at: UtcTimestamp,
) -> Result<bool> {
    Ok(matches!(
        emit_workspace_done_event_for_session_outcome_paths(
            current_path,
            work_items_path,
            events_path,
            session_id,
            legacy_work_item_id,
            updated_at,
        )?,
        WorkspaceTerminalEventOutcome::Emitted
    ))
}

#[allow(clippy::too_many_arguments)]
pub fn emit_workspace_done_event_for_session_outcome_paths(
    current_path: &Path,
    work_items_path: &Path,
    events_path: &Path,
    session_id: &str,
    legacy_work_item_id: &str,
    updated_at: UtcTimestamp,
) -> Result<WorkspaceTerminalEventOutcome> {
    let mut event = WorkEvent::new(WorkEventKind::Done, legacy_work_item_id, updated_at);
    event.status_category = Some(WorkspaceStatusCategory::Done);
    emit_workspace_terminal_event_for_session_paths(
        current_path,
        work_items_path,
        events_path,
        session_id,
        legacy_work_item_id,
        event,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn emit_workspace_discard_event_for_session_paths(
    current_path: &Path,
    work_items_path: &Path,
    events_path: &Path,
    session_id: &str,
    legacy_work_item_id: &str,
    updated_at: UtcTimestamp,
) -> Result<bool> {
    Ok(matches!(
        emit_workspace_discard_event_for_session_outcome_paths(
            current_path,
            work_items_path,
            events_path,
            session_id,
            legacy_work_item_id,
            updated_at,
        )?,
        WorkspaceTerminalEventOutcome::Emitted
    ))
}

#[allow(clippy::too_many_arguments)]
pub fn emit_workspace_discard_event_for_session_outcome_paths(
    current_path: &Path,
    work_items_path: &Path,
    events_path: &Path,
    session_id: &str,
    legacy_work_item_id: &str,
    updated_at: UtcTimestamp,
) -> Result<WorkspaceTerminalEventOutcome> {
    let event = WorkEvent::new(WorkEventKind::Discard, legacy_work_item_id, updated_at);
    emit_workspace_terminal_event_for_session_paths(
        current_path,
        work_items_path,
        events_path,
        session_id,
        legacy_work_item_id,
        event,
    )
}

pub fn emit_workspace_done_event_for_session(
    project_state_root: &Path,
    work_event_root: &Path,
    session_id: &str,
    legacy_work_item_id: &str,
    updated_at: UtcTimestamp,
) -> Result<bool> {
    Ok(matches!(
        emit_workspace_done_event_for_session_outcome(
            project_state_root,
            work_event_root,
            session_id,
            legacy_work_item_id,
            updated_at,
        )?,
        WorkspaceTerminalEventOutcome::Emitted
    ))
}

pub fn emit_workspace_done_event_for_session_outcome(
    project_state_root: &Path,
    _work_event_root: &Path,
    session_id: &str,
    legacy_work_item_id: &str,
    updated_at: UtcTimestamp,
) -> Result<WorkspaceTerminalEventOutcome> {
    let current_path = gwt_workspace_projection_path_for_repo_path(project_state_root);
    let work_items_path = gwt_workspace_work_items_path_for_repo_path(project_state_root);
    emit_workspace_done_event_for_session_outcome_paths(
        &current_path,
        &work_items_path,
        &gwt_workspace_work_events_closed_path_for_repo_path(project_state_root),
        session_id,
        legacy_work_item_id,
        updated_at,
    )
}

pub fn emit_workspace_discard_event_for_session(
    project_state_root: &Path,
    work_event_root: &Path,
    session_id: &str,
    legacy_work_item_id: &str,
    updated_at: UtcTimestamp,
) -> Result<bool> {
    Ok(matches!(
        emit_workspace_discard_event_for_session_outcome(
            project_state_root,
            work_event_root,
            session_id,
            legacy_work_item_id,
            updated_at,
        )?,
        WorkspaceTerminalEventOutcome::Emitted
    ))
}

pub fn emit_workspace_discard_event_for_session_outcome(
    project_state_root: &Path,
    _work_event_root: &Path,
    session_id: &str,
    legacy_work_item_id: &str,
    updated_at: UtcTimestamp,
) -> Result<WorkspaceTerminalEventOutcome> {
    let current_path = gwt_workspace_projection_path_for_repo_path(project_state_root);
    let work_items_path = gwt_workspace_work_items_path_for_repo_path(project_state_root);
    emit_workspace_discard_event_for_session_outcome_paths(
        &current_path,
        &work_items_path,
        &gwt_workspace_work_events_closed_path_for_repo_path(project_state_root),
        session_id,
        legacy_work_item_id,
        updated_at,
    )
}

/// Legacy target selection with additive, nonsecret terminal provenance.
pub fn emit_workspace_terminal_event_for_session_with_provenance(
    project_state_root: &Path,
    session_id: &str,
    legacy_work_item_id: &str,
    close_kind: WorkCloseKind,
    updated_at: UtcTimestamp,
    provenance: WorkTerminalProvenance,
) -> Result<WorkspaceTerminalEventOutcome> {
    let kind = match close_kind {
        WorkCloseKind::Done => WorkEventKind::Done,
        WorkCloseKind::Discarded => WorkEventKind::Discard,
    };
    let mut event = WorkEvent::new(kind, legacy_work_item_id, updated_at);
    if kind == WorkEventKind::Done {
        event.status_category = Some(WorkspaceStatusCategory::Done);
    }
    provenance.apply_to(&mut event);
    emit_workspace_terminal_event_for_session_paths(
        &gwt_workspace_projection_path_for_repo_path(project_state_root),
        &gwt_workspace_work_items_path_for_repo_path(project_state_root),
        &gwt_workspace_work_events_closed_path_for_repo_path(project_state_root),
        session_id,
        legacy_work_item_id,
        event,
    )
}

fn emit_workspace_terminal_event_for_session_paths(
    current_path: &Path,
    work_items_path: &Path,
    events_path: &Path,
    session_id: &str,
    legacy_work_item_id: &str,
    mut event: WorkEvent,
) -> Result<WorkspaceTerminalEventOutcome> {
    with_workspace_current_and_work_items_lock(current_path, work_items_path, || {
        let assignment = load_workspace_projection_from_path(current_path)?
            .as_ref()
            .map(|projection| workspace_assignment_for_session(projection, session_id))
            .unwrap_or(WorkspaceSessionAssignment::Missing);
        let (target, assigned_target) = match assignment {
            WorkspaceSessionAssignment::Assigned(work_id) => (work_id, true),
            WorkspaceSessionAssignment::Unassigned => {
                return Ok(WorkspaceTerminalEventOutcome::NoTarget)
            }
            WorkspaceSessionAssignment::Missing => (legacy_work_item_id.to_string(), false),
        };
        event.work_item_id = target;
        emit_workspace_terminal_event_outcome_locked(
            work_items_path,
            events_path,
            event,
            assigned_target,
            false,
        )
    })
}

/// SPEC-2359 Phase W-12 Slice 4 (FR-352): true when `work_item_id` is already
/// in a terminal close state (Done or discarded) in the saved projection. Used
/// to make Done / Discard close emission idempotent.
fn emit_workspace_terminal_event_if_absent_paths(
    work_items_path: &Path,
    events_path: &Path,
    event: WorkEvent,
) -> Result<bool> {
    emit_workspace_terminal_event_if_absent_paths_inner(work_items_path, events_path, event, false)
}

fn emit_workspace_terminal_event_if_absent_paths_inner(
    work_items_path: &Path,
    events_path: &Path,
    event: WorkEvent,
    allow_missing_target: bool,
) -> Result<bool> {
    with_workspace_work_items_lock(work_items_path, || {
        emit_workspace_terminal_event_if_absent_locked(
            work_items_path,
            events_path,
            event,
            allow_missing_target,
        )
    })
}

fn emit_workspace_terminal_event_if_absent_locked(
    work_items_path: &Path,
    events_path: &Path,
    event: WorkEvent,
    allow_missing_target: bool,
) -> Result<bool> {
    Ok(matches!(
        emit_workspace_terminal_event_outcome_locked(
            work_items_path,
            events_path,
            event,
            false,
            allow_missing_target,
        )?,
        WorkspaceTerminalEventOutcome::Emitted
    ))
}

fn emit_workspace_terminal_event_outcome_locked(
    work_items_path: &Path,
    events_path: &Path,
    event: WorkEvent,
    assigned_target: bool,
    allow_missing_target: bool,
) -> Result<WorkspaceTerminalEventOutcome> {
    let mut projection = load_workspace_work_items_from_path(work_items_path)?
        .unwrap_or_else(|| WorkItemsProjection::empty(event.updated_at));
    let recovered = recover_unprojected_workspace_work_events_locked(
        &mut projection,
        work_items_path,
        events_path,
    )?;
    let item = projection
        .work_items
        .iter()
        .find(|item| item.id == event.work_item_id);
    if item.is_none() && !allow_missing_target {
        if recovered {
            save_workspace_work_items_projection_to_path(work_items_path, &projection)?;
        }
        return Ok(if assigned_target {
            WorkspaceTerminalEventOutcome::AssignedWorkMissing(event.work_item_id)
        } else {
            WorkspaceTerminalEventOutcome::NoTarget
        });
    }
    let outcome = item.and_then(|item| terminal_outcome_for_item(item, &event.kind));
    if let Some(outcome) = outcome {
        if recovered {
            save_workspace_work_items_projection_to_path(work_items_path, &projection)?;
        }
        return Ok(outcome);
    }
    persist_workspace_work_events_locked(
        work_items_path,
        events_path,
        &mut projection,
        vec![event],
    )?;
    Ok(WorkspaceTerminalEventOutcome::Emitted)
}

fn terminal_outcome_for_item(
    item: &WorkItem,
    requested_kind: &WorkEventKind,
) -> Option<WorkspaceTerminalEventOutcome> {
    if item.status_category == WorkspaceStatusCategory::Done && item.discarded {
        return Some(WorkspaceTerminalEventOutcome::AmbiguousTerminal);
    }
    let matches_requested_terminal = match requested_kind {
        WorkEventKind::Done => {
            item.status_category == WorkspaceStatusCategory::Done && !item.discarded
        }
        WorkEventKind::Discard => item.discarded,
        _ => false,
    };
    if matches_requested_terminal {
        Some(WorkspaceTerminalEventOutcome::AlreadyMatching)
    } else if item.is_terminal() {
        Some(WorkspaceTerminalEventOutcome::WrongTerminal)
    } else {
        None
    }
}

// Cache only positions, never the ledger or its decoded payloads. A busy project
// may have hundreds of thousands of already projected records and few candidates.
const MAX_CACHED_CLOSE_CANDIDATES: usize = 4096;

#[path = "close_recovery_index.rs"]
mod close_recovery_index;

#[path = "works_overlay.rs"]
mod works_overlay;
pub use works_overlay::{
    apply_stored_workspace_work_items_overlay, enable_work_items_overlay_writes,
    enable_work_items_shared_reads, workspace_work_items_overlay_path,
};

struct LocalCloseCandidateOffsets {
    works_path: PathBuf,
    events_path: PathBuf,
    ledger_hash: [u8; 32],
    filter_hash: [u8; 32],
    offsets: Arc<[Range<usize>]>,
}

struct LocalCloseRecoveryFilter<'a> {
    seen: HashSet<&'a str>,
    compacted: HashMap<&'a str, UtcTimestamp>,
    terminal: HashMap<&'a str, UtcTimestamp>,
    digest: [u8; 32],
}

impl<'a> LocalCloseRecoveryFilter<'a> {
    fn new(projection: &'a WorkItemsProjection) -> Result<Self> {
        let mut seen = HashSet::new();
        let mut compacted = HashMap::new();
        let mut terminal = HashMap::new();
        let mut hash = Sha256::new();
        for item in &projection.work_items {
            let id = item.id.as_str();
            let through = item.events_compacted_through();
            let closed = crate::work_events_intake::terminal_close_time(item);
            let ids: Vec<_> = item.events.iter().map(|event| event.id.as_str()).collect();
            // Each JSON tuple is self-delimiting. Hash precisely the inputs to
            // includes(), before map insertion, including duplicate item IDs.
            serde_json::to_writer(&mut hash, &(id, through, closed, &ids)).map_err(|error| {
                GwtError::Other(format!("local close recovery filter: {error}"))
            })?;
            seen.extend(ids);
            if let Some(through) = through {
                compacted.insert(id, through);
            }
            if let Some(closed) = closed {
                terminal.insert(id, closed);
            }
        }
        Ok(Self {
            seen,
            compacted,
            terminal,
            digest: hash.finalize().into(),
        })
    }

    fn predates_compaction(&self, event: &WorkEvent) -> bool {
        self.compacted
            .get(event.work_item_id.as_str())
            .is_some_and(|through| event.updated_at <= *through)
    }

    fn may_include(&self, work_id: &str, lifecycle: bool, latest: UtcTimestamp) -> bool {
        self.terminal
            .get(work_id)
            .is_none_or(|closed| latest > *closed)
            && (lifecycle
                || self
                    .compacted
                    .get(work_id)
                    .is_none_or(|through| latest > *through))
    }

    fn includes(&self, event: &WorkEvent) -> bool {
        !self.seen.contains(event.id.as_str())
            && self.may_include(
                &event.work_item_id,
                close_recovery_index::is_close_kind(&event.kind),
                event.updated_at,
            )
    }

    #[cfg(test)]
    fn select(
        &self,
        works_path: &Path,
        events_path: &Path,
        bytes: &[u8],
        cache: &Mutex<Option<LocalCloseCandidateOffsets>>,
        decode: impl FnMut(&[u8]) -> Result<WorkEvent>,
    ) -> Result<Vec<WorkEvent>> {
        let ledger_hash = Sha256::digest(bytes).into();
        self.select_hashed(works_path, events_path, (bytes, ledger_hash), cache, decode)
    }

    /// Select the recovery candidates of a ledger whose SHA-256 the caller
    /// already holds.
    fn select_hashed(
        &self,
        works_path: &Path,
        events_path: &Path,
        (bytes, ledger_hash): (&[u8], [u8; 32]),
        cache: &Mutex<Option<LocalCloseCandidateOffsets>>,
        mut decode: impl FnMut(&[u8]) -> Result<WorkEvent>,
    ) -> Result<Vec<WorkEvent>> {
        let hit = cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .filter(|old| {
                old.works_path == works_path
                    && old.events_path == events_path
                    && old.ledger_hash == ledger_hash
                    && old.filter_hash == self.digest
            })
            .map(|old| Arc::clone(&old.offsets));
        if let Some(offsets) = hit {
            return offsets
                .iter()
                .map(|range| decode(&bytes[range.clone()]))
                .collect();
        }

        let mut selected = Vec::new();
        let mut offsets = Vec::new();
        close_recovery_index::visit(
            self,
            (works_path, events_path),
            bytes,
            ledger_hash,
            decode,
            |range, event| {
                if self.includes(&event) {
                    if selected.len() < MAX_CACHED_CLOSE_CANDIDATES {
                        offsets.push(range);
                    }
                    selected.push(event);
                }
            },
        )?;
        // Every omitted line has already passed strict decoding against these exact ledger bytes.
        if selected.len() <= MAX_CACHED_CLOSE_CANDIDATES {
            *cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some(LocalCloseCandidateOffsets {
                    works_path: works_path.to_owned(),
                    events_path: events_path.to_owned(),
                    ledger_hash,
                    filter_hash: self.digest,
                    offsets: offsets.into(),
                });
        }
        Ok(selected)
    }
}

fn recover_unprojected_workspace_work_events_locked(
    projection: &mut WorkItemsProjection,
    work_items_path: &Path,
    events_path: &Path,
) -> Result<bool> {
    static LAST_SELECTION: Mutex<Option<LocalCloseCandidateOffsets>> = Mutex::new(None);
    repair_jsonl_tail(events_path)?;
    let (bytes, ledger_hash) = match super::read_close_log(events_path) {
        Ok((bytes, hash)) if !bytes.is_empty() => (bytes, hash),
        Ok(_) => return Ok(false),
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    let filter = LocalCloseRecoveryFilter::new(projection)?;
    let durable_events = filter.select_hashed(
        work_items_path,
        events_path,
        (&bytes, ledger_hash),
        &LAST_SELECTION,
        decode_machine_local_close_event,
    )?;
    drop(bytes);
    // Pause and terminal events can arrive before the compaction boundary.
    // Only proof bound to the current Works bytes can rule out recovery.
    // If any event needs recovery, replay the entire original candidate set:
    // the chronological fold also needs earlier compacted lifecycle events.
    if durable_events.is_empty() {
        return Ok(false);
    }
    // `None`: no proof is bound to the current Works bytes. Otherwise the
    // candidates that proof does not hold with the same digest.
    let mut unproven = None;
    if durable_events
        .iter()
        .all(|event| filter.predates_compaction(event))
    {
        if let Some(snapshot) = load_matching_close_projection_snapshot(work_items_path)
            .ok()
            .flatten()
        {
            // Issue #8111: the root proof lists only the identities the Work's
            // base store does not hold; the binding it carries vouches for the
            // rest. Each base store is read at most once per recovery.
            let mut bases = HashMap::new();
            let mut missing = 0usize;
            for event in &durable_events {
                let proven = snapshot.get(&event.work_item_id);
                let Ok(digest) = close_event_projection_digest(event) else {
                    missing += 1;
                    continue;
                };
                if proven.and_then(|events| events.get(&event.id)) == Some(&digest) {
                    continue;
                }
                let base = bases.entry(event.work_item_id.as_str()).or_insert_with(|| {
                    proven
                        .and_then(|events| events.get(CLOSE_PROOF_BASE_BINDING))
                        .and_then(|binding| CloseProofBaseBinding::parse(binding))
                        .and_then(|binding| {
                            read_close_proof_base(
                                &workspace_close_proof_base_path(
                                    work_items_path,
                                    &event.work_item_id,
                                ),
                                &binding,
                            )
                            .ok()
                            .flatten()
                        })
                });
                if base.as_ref().and_then(|base| base.get(&event.id)) != Some(&digest) {
                    missing += 1;
                }
            }
            if missing == 0 {
                return Ok(false);
            }
            unproven = Some(missing);
        }
    }

    let started = std::time::Instant::now();
    let candidates = durable_events.len();
    let past_compaction = durable_events
        .iter()
        .filter(|event| !filter.predates_compaction(event))
        .count();
    let mut rebuilt =
        crate::work_events_intake::refold_work_events_projection(projection, durable_events)?;
    apply_workspace_container_detachments(work_items_path, &mut rebuilt)?;
    let changed = rebuilt.work_items != projection.work_items;
    // Issue #8121: how often the whole history is folded again, why, and
    // whether the fold found anything the projection lacked.
    tracing::info!(
        candidates,
        past_compaction,
        proof_bound = unproven.is_some(),
        unproven = unproven.unwrap_or(0),
        changed,
        elapsed_ms = started.elapsed().as_millis() as u64,
        "work close recovery refolded the projection"
    );
    if changed {
        *projection = rebuilt;
    }
    Ok(changed)
}

/// SPEC-2359 US-37 / FR-119: Scan WorkItems and the current Workspace
/// projection and emit a Done event for each eligible target that is still
/// incomplete and not yet recorded as Done.
///
/// Two eligibility sources are consulted:
///
/// 1. Each WorkItem in `work_items.json`: at least one
///    [`WorkspaceExecutionContainerRef`] whose `branch` starts with `"work/"`
///    and whose `pr_state` matches `"merged"` case-insensitively, unless the
///    Work was resumed after that merge was recorded.
/// 2. The current Workspace projection at `current_path`: `git_details.branch`
///    starts with `"work/"`, `pr_state` matches `"merged"` case-insensitively,
///    and `created_by_start_work` is true. This only speaks for a Work that
///    `work_items.json` does not hold; a recorded Work is judged by source 1,
///    because the shared Git details may describe another Work's branch.
///
/// Emission is delegated to [`emit_workspace_done_event_if_absent_paths`] so
/// repeated invocations are idempotent. Returns the number of WorkItems that
/// were newly Done'd. Missing files (`work_items.json`, `current.json`) skip
/// silently without surfacing an error.
pub fn retroactive_auto_done_scan_paths(
    current_path: &Path,
    work_items_path: &Path,
    events_path: &Path,
    now: UtcTimestamp,
) -> Result<usize> {
    let mut emitted = 0;
    let mut recorded = HashSet::new();

    if let Some(work_items_projection) = load_workspace_work_items_from_path(work_items_path)? {
        recorded.extend(
            work_items_projection
                .work_items
                .iter()
                .map(|item| item.id.clone()),
        );
        let candidates: Vec<String> = work_items_projection
            .work_items
            .iter()
            .filter(|item| item.is_incomplete())
            .filter(|item| work_item_is_eligible_for_auto_done(item))
            .map(|item| item.id.clone())
            .collect();
        for work_item_id in candidates {
            if emit_workspace_done_event_if_absent_paths(
                work_items_path,
                events_path,
                &work_item_id,
                now,
            )? {
                emitted += 1;
            }
        }
    }

    if let Some(current) = load_workspace_projection_from_path(current_path)? {
        if !recorded.contains(&current.id)
            && workspace_projection_is_eligible_for_auto_done(&current)
        {
            let mut event = WorkEvent::new(WorkEventKind::Done, &current.id, now);
            event.status_category = Some(WorkspaceStatusCategory::Done);
            if emit_workspace_terminal_event_if_absent_paths_inner(
                work_items_path,
                events_path,
                event,
                true,
            )? {
                emitted += 1;
            }
        }
    }

    Ok(emitted)
}

/// SPEC-2359 US-37: Schema version recorded in `work_items.migration.json`.
/// Bumping this value forces [`rebuild_work_items_from_events_paths`] and
/// [`rebuild_work_items_from_events_for_repo`] to re-run on existing data.
/// Version 1 corresponds to the terminal-Done apply_event fix; prior
/// projections may show stale non-Done status_category for items whose
/// latest event regressed Done.
/// Version 2 adds the immutable shard sources. A v1 marker only proves that
/// the legacy monolith was replayed and must not suppress shard recovery.
pub const WORK_ITEMS_REBUILD_VERSION: u32 = 2;

/// SPEC-2359 US-37: Outcome of the work_items.json rebuild migration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkItemsRebuildOutcome {
    /// `work_events.jsonl` does not exist. Nothing to rebuild.
    Missing,
    /// Marker already records the current rebuild version. Skip silently.
    AlreadyMigrated,
    /// Rebuilt `work_items.json` from the event log and wrote the marker.
    Applied,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct WorkItemsRebuildMarker {
    version: u32,
    #[serde(default)]
    migrated_at: Option<UtcTimestamp>,
}

/// SPEC-2359 US-37: Rebuild `work_items.json` by replaying every event in
/// `work_events.jsonl` through the (fixed) apply_event semantics. This
/// recovers historical Done state that the legacy apply_event regressed
/// when subsequent heartbeat update events arrived after the Done event.
/// The rebuild is idempotent across daemon restarts: a marker file records
/// the current schema version.
pub fn rebuild_work_items_from_events_paths(
    work_items_path: &Path,
    events_path: &Path,
    marker_path: &Path,
) -> Result<WorkItemsRebuildOutcome> {
    if rebuild_marker_at_or_above(marker_path, WORK_ITEMS_REBUILD_VERSION)? {
        return Ok(WorkItemsRebuildOutcome::AlreadyMigrated);
    }
    if !events_path.exists() {
        return Ok(WorkItemsRebuildOutcome::Missing);
    }
    let records = read_workspace_work_event_records_from_path(events_path)?;
    rebuild_work_items_from_event_records(work_items_path, marker_path, records)
}

fn rebuild_work_items_from_event_records(
    work_items_path: &Path,
    marker_path: &Path,
    records: Vec<WorkEventLogRecord>,
) -> Result<WorkItemsRebuildOutcome> {
    let mut events = records
        .into_iter()
        .filter_map(WorkEventLogRecord::into_known_event)
        .collect::<Vec<_>>();
    events.sort_by_key(|event| event.updated_at);
    let mut seen_event_ids = HashSet::new();
    events.retain(|event| seen_event_ids.insert(event.id.clone()));
    let initial_updated_at = events
        .first()
        .map(|event| event.updated_at)
        .unwrap_or_else(UtcTimestamp::now);
    let mut projection = WorkItemsProjection::empty(initial_updated_at);
    for event in events {
        projection.apply_event(event);
    }
    projection.updated_at = UtcTimestamp::now();
    save_workspace_work_items_projection_after_rebuild(work_items_path, &projection)?;
    write_rebuild_marker(marker_path)?;
    Ok(WorkItemsRebuildOutcome::Applied)
}

/// SPEC-2359 US-37 — SUPERSEDED by the W-16 intake consumer
/// (`work_events_intake` + the gwt-side `work_events_ingest` orchestrator).
/// The bootstrap no longer calls this; the permanently-installed idempotent
/// intake covers the same repo-local source plus worktree filesystems and
/// fetched `origin/*` refs. The `work_items.migration.json` marker file is
/// no longer read but is intentionally left on disk. Kept for tests and as
/// a manual recovery tool.
///
/// SPEC-2359 Phase W-15 (FR-384) caveat: close-kind events recorded after
/// W-15 live only in the home close log (`work-events-closed.jsonl`). A
/// replay of solely the repo-local log would resurrect closed Work — any
/// such replay must also merge the home close log.
pub fn rebuild_work_items_from_events_for_repo(
    repo_path: &Path,
) -> Result<WorkItemsRebuildOutcome> {
    let work_items_path = gwt_workspace_work_items_path_for_repo_path(repo_path);
    let events_path = gwt_repo_local_work_events_path(repo_path);
    let events_dir = gwt_repo_local_work_events_dir(repo_path);
    let marker_path = work_items_path
        .parent()
        .map(|dir| dir.join("work_items.migration.json"))
        .unwrap_or_else(|| PathBuf::from("work_items.migration.json"));
    if rebuild_marker_at_or_above(&marker_path, WORK_ITEMS_REBUILD_VERSION)? {
        return Ok(WorkItemsRebuildOutcome::AlreadyMigrated);
    }

    // Validate every effective event source into memory before migrations can
    // publish WorkItems, the compatibility monolith, or `.gitattributes`.
    let shards_exist = validate_workspace_work_event_store_path(&events_dir)?;
    let legacy_source = if events_path.exists() {
        Some(events_path.clone())
    } else {
        let primary = gwt_workspace_work_events_path_for_repo_path(repo_path);
        if primary.is_file() {
            Some(primary)
        } else {
            let fallback = legacy_workspace_work_events_path_for_repo_path(repo_path);
            fallback.is_file().then_some(fallback)
        }
    };
    if legacy_source.is_none() && !shards_exist {
        return Ok(WorkItemsRebuildOutcome::Missing);
    }
    let mut records = match legacy_source.as_deref() {
        Some(path) => read_workspace_work_event_records_from_path(path)?,
        None => Vec::new(),
    };
    if shards_exist {
        records.extend(read_workspace_work_event_shard_records_from_dir(
            &events_dir,
        )?);
    }
    let source_root = dunce::canonicalize(repo_path).unwrap_or_else(|_| repo_path.to_path_buf());
    let source_branch = crate::repo_hash::resolve_git_dir(repo_path)
        .and_then(|git_dir| fs::read_to_string(git_dir.join("HEAD")).ok())
        .and_then(|head| {
            head.trim()
                .strip_prefix("ref: refs/heads/")
                .map(str::to_owned)
        });
    for record in &mut records {
        if let WorkEventLogRecord::Known { event, .. } = record {
            resolve_workspace_work_event_container(
                event,
                Some(&source_root),
                source_branch.as_deref(),
            );
        }
    }
    if records.is_empty() {
        // An existing but empty store is still an empty input. In particular,
        // never replace an already useful projection or advance its migration
        // marker merely because `.gwt/work/events/` was materialized.
        return Ok(WorkItemsRebuildOutcome::Missing);
    }

    let _ = repo_local_work_events_path_with_migration(repo_path)?;
    rebuild_work_items_from_event_records(&work_items_path, &marker_path, records)
}

fn rebuild_marker_at_or_above(path: &Path, required: u32) -> Result<bool> {
    if !path.exists() {
        return Ok(false);
    }
    let body = fs::read_to_string(path)?;
    Ok(serde_json::from_str::<WorkItemsRebuildMarker>(&body)
        .map(|marker| marker.version >= required)
        .unwrap_or(false))
}

fn write_rebuild_marker(path: &Path) -> Result<()> {
    let marker = WorkItemsRebuildMarker {
        version: WORK_ITEMS_REBUILD_VERSION,
        migrated_at: Some(UtcTimestamp::now()),
    };
    let body = serde_json::to_vec_pretty(&marker)
        .map_err(|error| GwtError::Other(format!("work items migration marker: {error}")))?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    write_atomic(path, &body)
}

/// SPEC-2359 US-37 / FR-119: Convenience wrapper resolving the project-scoped
/// current, work_items, and work_events paths from `repo_path` and invoking
/// [`retroactive_auto_done_scan_paths`].
/// SPEC-2359 Phase W-15 (FR-384): the emitted Done events are close-kind, so
/// they go to the home close log, never to the git-tracked repo-local log.
pub fn retroactive_auto_done_scan(repo_path: &Path, now: UtcTimestamp) -> Result<usize> {
    let current_path = gwt_workspace_projection_path_for_repo_path(repo_path);
    let work_items_path = gwt_workspace_work_items_path_for_repo_path(repo_path);
    let events_path = gwt_workspace_work_events_closed_path_for_repo_path(repo_path);
    retroactive_auto_done_scan_paths(&current_path, &work_items_path, &events_path, now)
}

fn work_item_is_eligible_for_auto_done(item: &WorkItem) -> bool {
    item.execution_containers.iter().any(|container| {
        let branch_starts_with_work = container
            .branch
            .as_deref()
            .is_some_and(|branch| branch.starts_with("work/"));
        branch_starts_with_work
            && container_pr_is_merged(container)
            && !work_item_continued_after_merge(item, container)
    })
}

fn container_pr_is_merged(container: &WorkspaceExecutionContainerRef) -> bool {
    container
        .pr_state
        .as_deref()
        .is_some_and(|state| state.eq_ignore_ascii_case("merged"))
}

/// The container keeps its merged PR after `workspace.reopen`, so the merge
/// alone cannot close a Work again. The history may no longer hold the merge;
/// then it cannot prove that nothing followed it. Eventless legacy rows have
/// no history to ask.
fn work_item_continued_after_merge(
    item: &WorkItem,
    merged: &WorkspaceExecutionContainerRef,
) -> bool {
    if item.events.is_empty() {
        return false;
    }
    let recorded_at = item.events.iter().position(|event| {
        event.execution_container.as_ref().is_some_and(|container| {
            container_pr_is_merged(container)
                && container.pr_number == merged.pr_number
                && workspace_execution_container_same(container, merged)
        })
    });
    recorded_at.is_none_or(|index| {
        item.events[index + 1..].iter().any(|event| {
            event.kind == WorkEventKind::Resume
                && event
                    .status_category
                    .is_some_and(|status| status != WorkspaceStatusCategory::Done)
        })
    })
}

fn workspace_projection_is_eligible_for_auto_done(projection: &WorkspaceProjection) -> bool {
    let Some(details) = projection.git_details.as_ref() else {
        return false;
    };
    let branch_starts_with_work = details
        .branch
        .as_deref()
        .is_some_and(|branch| branch.starts_with("work/"));
    let pr_state_merged = details
        .pr_state
        .as_deref()
        .is_some_and(|state| state.eq_ignore_ascii_case("merged"));
    branch_starts_with_work && pr_state_merged && details.created_by_start_work
}

/// SPEC-2359 US-37 / FR-118: Emit a Done WorkEvent for the Workspace
/// WorkItem currently associated with `branch`. The function loads the current
/// projection at `current_path` and emits Done iff
/// `projection.git_details.branch` matches `branch` and the Work is not
/// recorded on other branches only. Used by user-confirmed
/// cleanup to mark the matching Workspace as completed after worktree/branch
/// deletion succeeds. Idempotent per `work_item_id` via
/// [`emit_workspace_done_event_if_absent_paths`].
pub fn emit_workspace_done_event_for_branch_paths(
    current_path: &Path,
    work_items_path: &Path,
    events_path: &Path,
    branch: &str,
    now: UtcTimestamp,
) -> Result<bool> {
    let Some(projection) = load_workspace_projection_from_path(current_path)? else {
        return Ok(false);
    };
    let matches = projection
        .git_details
        .as_ref()
        .and_then(|details| details.branch.as_deref())
        .is_some_and(|stored_branch| stored_branch == branch);
    if !matches {
        return Ok(false);
    }
    // The Git details are shared per repository and may still name the branch
    // of the Work that was current before this one.
    let recorded_elsewhere = load_workspace_work_items_from_path(work_items_path)?
        .and_then(|works| {
            works
                .work_items
                .into_iter()
                .find(|item| item.id == projection.id)
        })
        .is_some_and(|item| {
            let mut recorded = item
                .execution_containers
                .iter()
                .filter_map(|container| container.branch.as_deref())
                .peekable();
            recorded.peek().is_some()
                && !recorded.any(|known| super::identity::same_work_branch(known, branch))
        });
    if recorded_elsewhere {
        return Ok(false);
    }
    emit_workspace_done_event_if_absent_paths(work_items_path, events_path, &projection.id, now)
}

/// SPEC-2359 US-37 / FR-118: Convenience wrapper resolving project-scoped
/// paths from `repo_path` and invoking
/// [`emit_workspace_done_event_for_branch_paths`].
pub fn emit_workspace_done_event_for_branch(
    repo_path: &Path,
    branch: &str,
    now: UtcTimestamp,
) -> Result<bool> {
    emit_workspace_done_event_for_branch_paths(
        &gwt_workspace_projection_path_for_repo_path(repo_path),
        &gwt_workspace_work_items_path_for_repo_path(repo_path),
        &gwt_workspace_work_events_closed_path_for_repo_path(repo_path),
        branch,
        now,
    )
}

pub fn load_or_default_workspace_projection_from_path(
    path: &Path,
    project_root: &Path,
) -> Result<WorkspaceProjection> {
    Ok(load_workspace_projection_from_path(path)?
        .unwrap_or_else(|| WorkspaceProjection::default_for_project(project_root)))
}

pub fn save_workspace_projection_to_path(
    path: &Path,
    projection: &WorkspaceProjection,
) -> Result<()> {
    let work_items_path = path.with_file_name("works.json");
    with_workspace_work_items_lock(&work_items_path, || {
        save_workspace_projection_to_path_unlocked(path, projection)
    })
}

fn save_workspace_projection_to_path_unlocked(
    path: &Path,
    projection: &WorkspaceProjection,
) -> Result<()> {
    ensure_supported_workspace_layout(path)?;
    validate_existing_workspace_state::<WorkspaceProjection>(path)?;
    let bytes = serde_json::to_vec_pretty(projection)
        .map_err(|error| GwtError::Other(format!("workspace projection json: {error}")))?;
    write_atomic(path, &bytes)
}

fn validate_existing_workspace_state<T: serde::de::DeserializeOwned>(path: &Path) -> Result<()> {
    match fs::read(path) {
        Ok(bytes) => {
            serde_json::from_slice::<T>(&bytes)
                .map_err(|error| WorkspaceStateLoadError::json(path, error))?;
            Ok(())
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(WorkspaceStateLoadError::io(path, error).into()),
    }
}

pub fn update_workspace_projection_with_journal_paths(
    current_path: &Path,
    journal_path: &Path,
    project_root: &Path,
    update: WorkspaceProjectionUpdate,
) -> Result<WorkspaceJournalEntry> {
    update_workspace_projection_with_journal_paths_at(
        current_path,
        journal_path,
        project_root,
        update,
        UtcTimestamp::now(),
    )
}

pub fn update_workspace_projection_with_journal_paths_at(
    current_path: &Path,
    journal_path: &Path,
    project_root: &Path,
    update: WorkspaceProjectionUpdate,
    updated_at: UtcTimestamp,
) -> Result<WorkspaceJournalEntry> {
    let work_items_path = current_path.with_file_name("works.json");
    with_workspace_current_and_work_items_lock(current_path, &work_items_path, || {
        let current_precondition = workspace_state_file_fingerprint(current_path)?;
        let work_items_precondition = workspace_state_file_fingerprint(&work_items_path)?;
        let mut projection =
            load_or_default_workspace_projection_from_path(current_path, project_root)?;
        projection.project_root = project_root.to_path_buf();
        let entry = projection.apply_update(update, updated_at);
        let transaction = PendingWorkspaceStateTransaction {
            work_items_delta: None,
            version: WORKSPACE_STATE_TRANSACTION_VERSION,
            transaction_id: Some(Uuid::new_v4().to_string()),
            current_path: current_path.to_path_buf(),
            work_items_path: work_items_path.clone(),
            current_precondition: Some(current_precondition),
            work_items_precondition: Some(work_items_precondition),
            projection,
            work_items: None,
            events_path: None,
            events: Vec::new(),
            journal_path: Some(journal_path.to_path_buf()),
            journal_entries: vec![entry.clone()],
            external_commit: None,
        };
        persist_workspace_state_transaction_locked(current_path, &transaction)?;
        Ok(entry)
    })
}

pub fn mark_workspace_agent_stopped_at(
    current_path: &Path,
    project_root: &Path,
    session_id: &str,
    window_id: Option<&str>,
    updated_at: UtcTimestamp,
) -> Result<bool> {
    let work_items_path = current_path.with_file_name("works.json");
    with_workspace_work_items_lock(&work_items_path, || {
        let Some(mut projection) = load_workspace_projection_from_path(current_path)? else {
            return Ok(false);
        };
        projection.project_root = project_root.to_path_buf();
        let changed = projection.remove_agent_session(session_id, window_id, updated_at);
        if changed {
            save_workspace_projection_to_path_unlocked(current_path, &projection)?;
        }
        Ok(changed)
    })
}

pub fn append_workspace_journal_entry_to_path(
    path: &Path,
    entry: &WorkspaceJournalEntry,
) -> Result<()> {
    ensure_supported_workspace_layout(path)?;
    if let Some(parent) = path.parent() {
        create_dir_all_durable(parent)?;
    }
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    serde_json::to_writer(&mut file, entry)
        .map_err(|error| GwtError::Other(format!("workspace journal json: {error}")))?;
    file.write_all(b"\n")?;
    sync_file(&file, path)?;
    if let Some(parent) = path.parent() {
        sync_directory(parent)?;
    }
    Ok(())
}

pub fn append_workspace_work_event_to_path(path: &Path, event: &WorkEvent) -> Result<()> {
    append_workspace_work_events_to_path(path, std::slice::from_ref(event))
}

/// Preserve existing history in the reader-visible immutable shard store.
///
/// Unlike a typed event writer, this copies the original JSON line, including
/// future kinds and additive fields. Every record and destination is checked
/// before publication starts. Existing identical shards are accepted; a
/// conflicting identity is never overwritten. The source remains untouched,
/// including when only part of the batch could be durably published. Callers
/// must separately serialize and verify any later relocation of the source.
pub fn preserve_workspace_work_event_log_as_shards(
    source: &Path,
    events_dir: &Path,
) -> Result<Vec<PathBuf>> {
    validate_work_event_preservation_source(source)?;
    let original = fs::read(source)?;
    let records = original
        .split(|byte| *byte == b'\n')
        .filter(|line| !trim_ascii_json_line(line).is_empty())
        .map(decode_workspace_work_event_record)
        .collect::<Result<Vec<_>>>()?;
    let mut prepared = Vec::with_capacity(records.len());
    let mut bytes_by_id = HashMap::with_capacity(records.len());
    for record in records {
        let (event_id, mut bytes) = match record {
            WorkEventLogRecord::Known {
                event,
                original_line: Some(line),
            } => (event.id, line),
            WorkEventLogRecord::Opaque { original_line } => {
                // The decoder already validated the identity schema, even
                // for kinds this release can only preserve opaquely.
                let value: serde_json::Value =
                    serde_json::from_slice(&original_line).map_err(|error| {
                        GwtError::Other(format!("workspace work event json: {error}"))
                    })?;
                let event_id = value["id"].as_str().ok_or_else(|| {
                    GwtError::Other("workspace work event id must be a string".to_string())
                })?;
                (event_id.to_string(), original_line)
            }
            WorkEventLogRecord::Known {
                original_line: None,
                ..
            } => {
                return Err(GwtError::Other(
                    "preserved Work event is missing its original bytes".to_string(),
                ));
            }
        };
        bytes.push(b'\n');
        let path = gwt_work_event_shard_path(events_dir, &event_id);
        if let Some(existing) = bytes_by_id.get(&event_id) {
            if existing != &bytes {
                return Err(divergent_workspace_work_event_shard_error(&event_id, &path));
            }
            continue;
        }
        bytes_by_id.insert(event_id.clone(), bytes.clone());
        prepared.push((event_id, path, bytes));
    }

    validate_work_event_preservation_store(events_dir)?;
    for (event_id, path, bytes) in &prepared {
        validate_work_event_preservation_node(path.parent().expect("shard bucket"), true, true)?;
        if validate_work_event_preservation_node(path, false, true)? && fs::read(path)? != *bytes {
            return Err(divergent_workspace_work_event_shard_error(event_id, path));
        }
    }
    validate_work_event_preservation_source(source)?;
    if fs::read(source)? != original {
        return Err(GwtError::Other(format!(
            "Work event preservation source changed before publication: {}",
            source.display()
        )));
    }
    for (event_id, path, bytes) in &prepared {
        validate_work_event_preservation_store(events_dir)?;
        validate_work_event_preservation_node(path.parent().expect("shard bucket"), true, true)?;
        validate_work_event_preservation_node(path, false, true)?;
        write_workspace_work_event_shard_bytes(event_id, events_dir, path, bytes, None)?;
    }
    for (event_id, path, bytes) in &prepared {
        validate_work_event_preservation_store(events_dir)?;
        let bucket = path.parent().expect("shard bucket");
        validate_work_event_preservation_node(bucket, true, false)?;
        validate_work_event_preservation_node(path, false, false)?;
        read_workspace_work_event_shard_record(
            path,
            bucket.file_name().and_then(|name| name.to_str()),
        )?;
        if fs::read(path)? != *bytes {
            return Err(divergent_workspace_work_event_shard_error(event_id, path));
        }
        sync_directory(bucket)?;
    }
    Ok(prepared.into_iter().map(|(_, path, _)| path).collect())
}

fn validate_work_event_preservation_source(source: &Path) -> Result<()> {
    validate_work_event_preservation_node(source, false, false)?;
    let managed_root = source
        .ancestors()
        .find(|path| path.file_name().is_some_and(|name| name == ".gwt"));
    let parent = source
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    for path in parent.ancestors() {
        validate_work_event_preservation_node(path, true, false)?;
        if managed_root.is_none() || managed_root == Some(path) {
            break;
        }
    }
    Ok(())
}

fn validate_work_event_preservation_store(events_dir: &Path) -> Result<()> {
    // Keep the existing store boundary: a repository root may legitimately
    // be reached through an OS alias, but its managed tail must be real.
    for path in events_dir.ancestors().take(3) {
        validate_work_event_preservation_node(path, true, true)?;
    }
    Ok(())
}

fn validate_work_event_preservation_node(
    path: &Path,
    directory: bool,
    missing_allowed: bool,
) -> Result<bool> {
    if path
        .components()
        .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return Err(GwtError::Other(format!(
            "Work event preservation path contains a parent traversal: {}",
            path.display()
        )));
    }
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == ErrorKind::NotFound && missing_allowed => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    #[cfg(windows)]
    let indirect = {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x0400 != 0
    };
    #[cfg(not(windows))]
    let indirect = metadata.file_type().is_symlink();
    let expected_kind = if directory { "directory" } else { "file" };
    if indirect
        || if directory {
            !metadata.is_dir()
        } else {
            !metadata.is_file()
        }
    {
        return Err(GwtError::Other(format!(
            "Work event preservation {expected_kind} must be a real {expected_kind}: {}",
            path.display()
        )));
    }
    Ok(true)
}

/// Release A is reader-first: future event kinds can only enter this binary as
/// opaque records read from an existing log. Production writers remain typed
/// by the closed [`WorkEventKind`] enum until the release-B reader floor is
/// established.
#[cfg(test)]
const WORK_EVENT_CORRECTION_WRITER_ENABLED: bool = false;

/// Release-A view of one direct Work-event log line. Unknown event kinds are
/// intentionally opaque, while known kinds expose only the current typed
/// fields after additive top-level fields have been ignored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodedWorkspaceWorkEvent {
    Known(Box<WorkEvent>),
    Opaque,
}

/// A portable owning-root marker has meaning only in its explicit source
/// worktree. A named branch requires matching checkout evidence. Preserve
/// historical absolute paths without normalization.
pub(crate) fn resolve_workspace_work_event_container(
    event: &mut WorkEvent,
    source_root: Option<&Path>,
    source_branch: Option<&str>,
) {
    let Some(container) = event.execution_container.as_mut() else {
        return;
    };
    if container.worktree_path.as_deref() != Some(Path::new(".")) {
        return;
    }
    container.worktree_path = container
        .work_event_source_root(source_root, source_branch)
        .map(Path::to_path_buf);
}

impl WorkspaceExecutionContainerRef {
    /// Resolve an owning-root marker only against a checkout of the event's branch.
    pub(crate) fn work_event_source_root<'a>(
        &self,
        source_root: Option<&'a Path>,
        source_branch: Option<&str>,
    ) -> Option<&'a Path> {
        source_root.filter(|_| {
            self.branch.as_deref().is_none_or(|event| {
                source_branch.is_some_and(|source| {
                    canonical_work_branch_identity(source) == canonical_work_branch_identity(event)
                })
            })
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum WorkEventLogRecord {
    Known {
        event: Box<WorkEvent>,
        original_line: Option<Vec<u8>>,
    },
    Opaque {
        original_line: Vec<u8>,
    },
}

impl WorkEventLogRecord {
    fn from_local_event(event: WorkEvent) -> Self {
        Self::Known {
            event: Box::new(event),
            original_line: None,
        }
    }

    fn into_known_event(self) -> Option<WorkEvent> {
        match self {
            Self::Known { event, .. } => Some(*event),
            Self::Opaque { .. } => None,
        }
    }
}

fn work_event_field_is_known(field: &str) -> bool {
    matches!(
        field,
        "id" | "work_item_id"
            | "kind"
            | "title"
            | "intent"
            | "summary"
            | "progress_summary"
            | "status_category"
            | "owner"
            | "next_action"
            | "agent_session_id"
            | "agent_id"
            | "display_name"
            | "board_entry_id"
            | "execution_container"
            | "related_work_item_id"
            | "source_operation"
            | "authority_class"
            | "execution_generation"
            | "recovery"
            | "updated_at"
    )
}

fn trim_ascii_json_line(mut line: &[u8]) -> &[u8] {
    while line.first().is_some_and(u8::is_ascii_whitespace) {
        line = &line[1..];
    }
    while line.last().is_some_and(u8::is_ascii_whitespace) {
        line = &line[..line.len() - 1];
    }
    line
}

pub fn decode_workspace_work_event_line(line: &[u8]) -> Result<DecodedWorkspaceWorkEvent> {
    let json_line = trim_ascii_json_line(line);
    let value: serde_json::Value = serde_json::from_slice(json_line)
        .map_err(|error| GwtError::Other(format!("workspace work event json: {error}")))?;
    let serde_json::Value::Object(mut compatible) = value else {
        return Err(GwtError::Other(
            "workspace work event json: expected an object".into(),
        ));
    };
    let kind = compatible
        .get("kind")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| {
            GwtError::Other("workspace work event json: kind must be a string".to_string())
        })?;
    let known_kind =
        serde_json::from_value::<WorkEventKind>(serde_json::Value::String(kind.to_string())).ok();

    // Only the event object's top-level extension surface is opaque. Strip
    // those additive fields for the release-A projection view, but keep all
    // known identity/container fields so their existing strict decoders still
    // fail closed on an incompatible schema.
    compatible.retain(|field, _| work_event_field_is_known(field));
    if known_kind.is_none() {
        compatible.insert(
            "kind".to_string(),
            serde_json::Value::String("update".to_string()),
        );
    }
    let event: WorkEvent = serde_json::from_value(serde_json::Value::Object(compatible))
        .map_err(|error| GwtError::Other(format!("workspace work event json: {error}")))?;

    match known_kind {
        Some(_) => Ok(DecodedWorkspaceWorkEvent::Known(Box::new(event))),
        None => Ok(DecodedWorkspaceWorkEvent::Opaque),
    }
}

fn decode_workspace_work_event_record(line: &[u8]) -> Result<WorkEventLogRecord> {
    match decode_workspace_work_event_line(line)? {
        DecodedWorkspaceWorkEvent::Known(event) => Ok(WorkEventLogRecord::Known {
            event,
            original_line: Some(line.to_vec()),
        }),
        DecodedWorkspaceWorkEvent::Opaque => Ok(WorkEventLogRecord::Opaque {
            original_line: line.to_vec(),
        }),
    }
}

// Shared/tracked history is an immutable rebuild input. Unknown release-B
// records stay opaque, while an incomplete tail fails without repairing or
// truncating the source file.
fn read_workspace_work_event_records_from_path(path: &Path) -> Result<Vec<WorkEventLogRecord>> {
    let content = match fs::read(path) {
        Ok(content) => content,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    content
        .split(|byte| *byte == b'\n')
        .filter(|line| !trim_ascii_json_line(line).is_empty())
        .map(decode_workspace_work_event_record)
        .collect()
}

fn read_workspace_work_event_shard_records_from_dir(
    events_dir: &Path,
) -> Result<Vec<WorkEventLogRecord>> {
    if !validate_workspace_work_event_store_path(events_dir)? {
        return Ok(Vec::new());
    }
    let entries = match fs::read_dir(events_dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let mut paths = entries
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    paths.sort();

    let mut records = Vec::new();
    for path in paths {
        if is_ignorable_workspace_work_event_entry(&path) {
            if fs::symlink_metadata(&path)?.file_type().is_file() {
                continue;
            }
            return Err(GwtError::Other(format!(
                "workspace Work event shard temp residue has an invalid file type: {}",
                path.display()
            )));
        }
        let metadata = fs::symlink_metadata(&path)?;
        if metadata.file_type().is_file() {
            // W-33 shipped flat immutable shards. They remain a read-only
            // compatibility source, but no writer creates another one.
            records.push(read_workspace_work_event_shard_record(&path, None)?);
            continue;
        }
        if !metadata.file_type().is_dir() {
            return Err(GwtError::Other(format!(
                "workspace Work event shard entry has an invalid file type: {}",
                path.display()
            )));
        }

        let bucket = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| {
                GwtError::Other(format!(
                    "workspace Work event shard bucket has an invalid name: {}",
                    path.display()
                ))
            })?;
        if !is_lowercase_hex_bucket(bucket) {
            return Err(GwtError::Other(format!(
                "workspace Work event shard bucket has an invalid name: {}",
                path.display()
            )));
        }

        let mut bucket_paths = fs::read_dir(&path)?
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<std::io::Result<Vec<_>>>()?;
        bucket_paths.sort();
        for shard_path in bucket_paths {
            if is_ignorable_workspace_work_event_entry(&shard_path) {
                if fs::symlink_metadata(&shard_path)?.file_type().is_file() {
                    continue;
                }
                return Err(GwtError::Other(format!(
                    "workspace Work event shard temp residue has an invalid file type: {}",
                    shard_path.display()
                )));
            }
            if !fs::symlink_metadata(&shard_path)?.file_type().is_file() {
                return Err(GwtError::Other(format!(
                    "workspace Work event shard has an invalid file type: {}",
                    shard_path.display()
                )));
            }
            records.push(read_workspace_work_event_shard_record(
                &shard_path,
                Some(bucket),
            )?);
        }
    }
    Ok(records)
}

fn read_workspace_work_event_shard_record(
    path: &Path,
    expected_bucket: Option<&str>,
) -> Result<WorkEventLogRecord> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            GwtError::Other(format!(
                "workspace Work event shard has an invalid filename: {}",
                path.display()
            ))
        })?;
    let Some(hash) = name.strip_suffix(".jsonl") else {
        return Err(GwtError::Other(format!(
            "workspace Work event shard has an invalid filename: {}",
            path.display()
        )));
    };
    if !is_lowercase_sha256_hex(hash) {
        return Err(GwtError::Other(format!(
            "workspace Work event shard has an invalid filename: {}",
            path.display()
        )));
    }
    if expected_bucket.is_some_and(|bucket| bucket != &hash[..2]) {
        return Err(GwtError::Other(format!(
            "workspace Work event shard bucket does not match its filename: {}",
            path.display()
        )));
    }

    let content = fs::read(path)?;
    if content.last() != Some(&b'\n') || content.iter().filter(|byte| **byte == b'\n').count() != 1
    {
        return Err(GwtError::Other(format!(
            "workspace Work event shard must contain exactly one newline-terminated event: {}",
            path.display()
        )));
    }
    let payload = &content[..content.len() - 1];
    let record = decode_workspace_work_event_record(payload)?;
    let value: serde_json::Value = serde_json::from_slice(payload).map_err(|error| {
        GwtError::Other(format!(
            "workspace Work event shard json {}: {error}",
            path.display()
        ))
    })?;
    let event_id = value
        .as_object()
        .and_then(|object| object.get("id"))
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| {
            GwtError::Other(format!(
                "workspace Work event shard payload has no string id: {}",
                path.display()
            ))
        })?;
    let expected_hash = format!("{:x}", Sha256::digest(event_id.as_bytes()));
    if hash != expected_hash {
        return Err(GwtError::Other(format!(
            "workspace Work event shard filename does not match payload id: {}",
            path.display()
        )));
    }
    Ok(record)
}

fn is_lowercase_hex_bucket(value: &str) -> bool {
    value.len() == 2
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn is_lowercase_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// A writer's own temporary file, or a file manager's marker.
fn is_ignorable_workspace_work_event_entry(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    if matches!(name, ".DS_Store" | "Thumbs.db") {
        return true;
    }
    let Some(rest) = name.strip_prefix('.') else {
        return false;
    };
    let Some((hash, suffix)) = rest.split_once(".jsonl.create-") else {
        return false;
    };
    is_lowercase_sha256_hex(hash) && !suffix.is_empty()
}

// Confirm-only authority readback must validate the writer-owned ledger
// without repairing its tail or otherwise changing durable bytes.
pub fn read_machine_local_workspace_work_events_from_path_read_only(
    path: &Path,
) -> Result<Vec<WorkEvent>> {
    let _io = io_profile::span(ProjectionIoPhase::CloseStreamLoad);
    let content = match fs::read(path) {
        Ok(content) => content,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    content
        .split(|byte| *byte == b'\n')
        .filter(|line| !trim_ascii_json_line(line).is_empty())
        .map(decode_machine_local_close_event)
        .collect()
}

// The machine-local close log owns lifecycle truth, so recovery must reject
// every schema that this release cannot apply. Tail repair remains local to
// this writer-owned log and never runs for shared/tracked rebuild input.
//
/// The close log's events whose id is one of `ids`, in log order (Issue
/// #8121). Publishing a close only needs to know whether the log already
/// holds that event, yet decoding every row cost about half a second of CPU
/// per close on a busy host. Rows an earlier pass decoded strictly are decoded
/// again only when they can name such an id; later rows are still decoded
/// strictly, and are then recorded as validated.
fn read_machine_local_close_events_with_ids(path: &Path, ids: &[&str]) -> Result<Vec<WorkEvent>> {
    repair_jsonl_tail(path)?;
    let _io = io_profile::span(ProjectionIoPhase::CloseStreamLoad);
    let content = match super::read_close_log(path) {
        Ok((content, _)) => content,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let validated = super::validated_close_log_prefix(path, content.len());
    let events = machine_local_close_events_with_ids(&content, validated, ids)?;
    super::record_close_log_validated(path, &content);
    Ok(events)
}

/// [`read_machine_local_close_events_with_ids`] over the log's bytes, of which
/// `content[..validated]` holds rows that already decoded strictly.
pub(super) fn machine_local_close_events_with_ids(
    content: &[u8],
    validated: usize,
    ids: &[&str],
) -> Result<Vec<WorkEvent>> {
    let at_line_end = validated == 0 || content.get(validated - 1) == Some(&b'\n');
    let (prefix, rest) = content.split_at(if at_line_end { validated } else { 0 });
    // A validated row names an id either the way serde_json writes it or
    // through an escape that only `\u` and `\/` can spell differently.
    let mut needles = vec![br"\u".to_vec(), br"\/".to_vec()];
    for id in ids {
        needles.push(
            serde_json::to_vec(id)
                .map_err(|error| GwtError::Other(format!("close event id json: {error}")))?,
        );
    }
    let mut candidates = BTreeSet::new();
    for needle in &needles {
        for hit in memchr::memmem::find_iter(prefix, needle) {
            candidates.insert(memchr::memrchr(b'\n', &prefix[..hit]).map_or(0, |end| end + 1));
        }
    }
    let mut events = Vec::new();
    let candidates = candidates.into_iter().map(|start| {
        let end = memchr::memchr(b'\n', &prefix[start..]).map_or(prefix.len(), |end| start + end);
        &prefix[start..end]
    });
    let rest = rest
        .split(|byte| *byte == b'\n')
        .filter(|line| !trim_ascii_json_line(line).is_empty());
    for line in candidates.chain(rest) {
        let event = decode_machine_local_close_event(line)?;
        if ids.contains(&event.id.as_str()) {
            events.push(event);
        }
    }
    Ok(events)
}

fn decode_machine_local_close_event(line: &[u8]) -> Result<WorkEvent> {
    serde_json::from_slice(trim_ascii_json_line(line))
        .map_err(|error| GwtError::Other(format!("machine-local close event json: {error}")))
}

pub(crate) fn machine_local_close_event_matches_projected_lifecycle(
    durable: &WorkEvent,
    projected: &WorkEvent,
) -> bool {
    // Resume-owner repair may sanitize the descriptive identity fields, and
    // legacy mega-item decomposition may re-key work_item_id. Neither repair
    // may change the lifecycle identity or terminal semantics below.
    durable.kind == projected.kind
        && durable.progress_summary == projected.progress_summary
        && durable.status_category == projected.status_category
        && durable.agent_session_id == projected.agent_session_id
        && durable.agent_id == projected.agent_id
        && durable.display_name == projected.display_name
        && durable.board_entry_id == projected.board_entry_id
        && durable.execution_container == projected.execution_container
        && durable.related_work_item_id == projected.related_work_item_id
        && durable.updated_at == projected.updated_at
}

// Keep proof outside works.json: its older readers reject unknown fields.
// Each snapshot authenticates exact accepted close identities for one byte-exact
// projection. A watermark or a raw event shard never establishes acceptance.
type ProjectedCloseEvents = BTreeMap<String, BTreeMap<String, String>>;

/// Inspect whether compacted local closes need a complete-source proof rebuild.
/// This never recovers transactions, creates locks, or changes persisted bytes.
pub fn workspace_close_projection_needs_rebuild(
    works_path: &Path,
    close_path: &Path,
) -> Result<bool> {
    ensure_supported_workspace_layout(works_path)?;
    validate_workspace_local_close_path(works_path)?;
    validate_workspace_local_close_path(close_path)?;
    let proofs_path = workspace_close_projection_proofs_path(works_path);
    validate_workspace_local_close_path(&proofs_path)?;
    let previous = read_intake_snapshot_file(works_path)?;
    let proofs = read_intake_snapshot_file(&proofs_path)?;
    if has_matching_close_projection_snapshot(previous.as_deref(), proofs.as_deref()) {
        return Ok(false);
    }
    let (Some(previous), Some(closes)) = (previous, read_intake_snapshot_file(close_path)?) else {
        return Ok(false);
    };
    let close_content = std::str::from_utf8(&closes).map_err(|error| {
        GwtError::Other(format!("work events local lifecycle is not UTF-8: {error}"))
    })?;
    let projection = decode_workspace_work_items(
        works_path,
        &previous,
        &load_container_detachments(works_path)?,
    )?;
    has_compacted_machine_local_closes(&projection, close_content)
}

fn has_compacted_machine_local_closes(
    projection: &WorkItemsProjection,
    close_content: &str,
) -> Result<bool> {
    let inline_ids = projection
        .work_items
        .iter()
        .map(|item| {
            (
                item.id.as_str(),
                item.events
                    .iter()
                    .map(|event| event.id.as_str())
                    .collect::<HashSet<_>>(),
            )
        })
        .collect::<HashMap<_, _>>();
    let mut needs_rebuild = false;
    for line in close_content
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
    {
        let event: WorkEvent = serde_json::from_str(line)
            .map_err(|error| GwtError::Other(format!("machine-local close event json: {error}")))?;
        if matches!(
            event.kind,
            WorkEventKind::Pause
                | WorkEventKind::Done
                | WorkEventKind::Discard
                | WorkEventKind::Update
        ) && inline_ids
            .get(event.work_item_id.as_str())
            .is_some_and(|ids| !ids.contains(event.id.as_str()))
        {
            needs_rebuild = true;
        }
    }
    Ok(needs_rebuild)
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CloseProjectionSnapshot {
    projection_hash: String,
    events: ProjectedCloseEvents,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CloseProjectionProofs {
    version: u32,
    snapshots: Vec<CloseProjectionSnapshot>,
}

pub(crate) struct PreparedWorkItemsPublication {
    projection: Vec<u8>,
    proofs: Vec<u8>,
    /// Base-store promotions the root proof in `proofs` already binds.
    base_appends: Vec<CloseProofBaseAppend>,
}

#[cfg(test)]
thread_local! {
    /// Issue #8111: how often this thread strictly decoded a projection that a
    /// publication replaces, and how many proof snapshots it materialized.
    pub(super) static PUBLICATION_DECODE_COUNTS: std::cell::Cell<(u32, u32)> =
        const { std::cell::Cell::new((0, 0)) };
}

fn count_replaced_projection_decode() {
    #[cfg(test)]
    PUBLICATION_DECODE_COUNTS.with(|counts| {
        let (projections, snapshots) = counts.get();
        counts.set((projections + 1, snapshots));
    });
}

fn count_materialized_proof_snapshots(_materialized: usize) {
    #[cfg(test)]
    PUBLICATION_DECODE_COUNTS.with(|counts| {
        let (projections, snapshots) = counts.get();
        counts.set((projections, snapshots + _materialized as u32));
    });
}

fn workspace_close_projection_proofs_path(works_path: &Path) -> PathBuf {
    works_path.with_extension("close-proofs.json")
}

#[cfg(test)]
thread_local! {
    /// The longest input this thread has hashed for a close proof.
    static CLOSE_PROJECTION_LONGEST_HASHED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn close_projection_hash(bytes: &[u8]) -> String {
    #[cfg(test)]
    CLOSE_PROJECTION_LONGEST_HASHED.with(|longest| longest.set(longest.get().max(bytes.len())));
    format!("{:x}", Sha256::digest(bytes))
}

fn close_event_projection_digest(event: &WorkEvent) -> Result<String> {
    // Match machine_local_close_event_matches_projected_lifecycle exactly.
    // Work re-keying and descriptive identity sanitization remain compatible.
    let bytes = serde_json::to_vec(&(
        event.kind,
        &event.progress_summary,
        event.status_category,
        &event.agent_session_id,
        &event.agent_id,
        &event.display_name,
        &event.board_entry_id,
        &event.execution_container,
        &event.related_work_item_id,
        event.updated_at,
    ))
    .map_err(|error| GwtError::Other(format!("close projection digest: {error}")))?;
    Ok(close_projection_hash(&bytes))
}

#[cfg(test)]
fn matching_close_projection_snapshot(
    projection: Option<&[u8]>,
    proofs: Option<&[u8]>,
) -> Result<Option<CloseProjectionSnapshot>> {
    let (Some(projection), Some(proofs)) = (projection, proofs) else {
        return Ok(None);
    };
    close_projection_snapshot_for_hash(&close_projection_hash(projection), proofs)
}

/// A proof snapshot whose accepted identities are still undecoded text.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UndecodedCloseProjectionSnapshot<'a> {
    projection_hash: String,
    #[serde(borrow)]
    events: &'a serde_json::value::RawValue,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UndecodedCloseProjectionProofs<'a> {
    version: u32,
    #[serde(borrow)]
    snapshots: Vec<UndecodedCloseProjectionSnapshot<'a>>,
}

/// Type-checks accepted identities without keeping them.
struct CloseProjectionEventsShape;

impl<'de> Deserialize<'de> for CloseProjectionEventsShape {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        struct Shape<const NESTED: bool>;
        struct Text;
        impl serde::de::Visitor<'_> for Text {
            type Value = ();
            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a string")
            }
            fn visit_str<E>(self, _: &str) -> std::result::Result<(), E> {
                Ok(())
            }
        }
        impl<'de> serde::de::DeserializeSeed<'de> for Text {
            type Value = ();
            fn deserialize<D: serde::Deserializer<'de>>(
                self,
                deserializer: D,
            ) -> std::result::Result<(), D::Error> {
                deserializer.deserialize_str(self)
            }
        }
        impl<'de, const NESTED: bool> serde::de::DeserializeSeed<'de> for Shape<NESTED> {
            type Value = ();
            fn deserialize<D: serde::Deserializer<'de>>(
                self,
                deserializer: D,
            ) -> std::result::Result<(), D::Error> {
                deserializer.deserialize_map(self)
            }
        }
        impl<'de, const NESTED: bool> serde::de::Visitor<'de> for Shape<NESTED> {
            type Value = ();
            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a map")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<(), A::Error> {
                while map.next_key_seed(Text)?.is_some() {
                    if NESTED {
                        map.next_value_seed(Shape::<false>)?;
                    } else {
                        map.next_value_seed(Text)?;
                    }
                }
                Ok(())
            }
        }
        deserializer.deserialize_map(Shape::<true>).map(|()| Self)
    }
}

/// Issue #8111: the proof file holds every accepted close identity of two
/// projections, so it grows with the Work history. Only the snapshot that
/// authenticates `hash` is materialized; the other one is type-checked in
/// place, which keeps a malformed file as refused as a full decode would.
fn close_projection_snapshot_for_hash(
    hash: &str,
    proofs: &[u8],
) -> Result<Option<CloseProjectionSnapshot>> {
    let malformed = |error: serde_json::Error| {
        GwtError::Other(format!("malformed close projection proof: {error}; inspect execution.status for available recoveries; restoring proof requires a canonical complete Work event rebuild"))
    };
    let proofs: UndecodedCloseProjectionProofs<'_> =
        serde_json::from_slice(proofs).map_err(malformed)?;
    let mut matching = Vec::new();
    for snapshot in &proofs.snapshots {
        if snapshot.projection_hash == hash {
            count_materialized_proof_snapshots(1);
            matching.push(
                serde_json::from_str::<ProjectedCloseEvents>(snapshot.events.get())
                    .map_err(malformed)?,
            );
        } else {
            serde_json::from_str::<CloseProjectionEventsShape>(snapshot.events.get())
                .map_err(malformed)?;
        }
    }
    if proofs.version != 1 || proofs.snapshots.len() > 2 {
        return Err(GwtError::Other("unsupported close projection proof; inspect execution.status for available recoveries; restoring proof requires a canonical complete Work event rebuild".into()));
    }
    let mut matching = matching.into_iter();
    let found = matching.next();
    if matching.next().is_some() {
        return Err(GwtError::Other("ambiguous close projection proof; inspect execution.status for available recoveries; restoring proof requires a canonical complete Work event rebuild".into()));
    }
    Ok(found.map(|events| CloseProjectionSnapshot {
        projection_hash: hash.to_string(),
        events,
    }))
}

/// The publication a save replaces, decoded once (Issue #8111). The
/// projection and its proof both grow with the Work history, so every
/// additional decode of either is paid again on each Work update.
struct ReplacedWorkItemsPublication {
    hash: String,
    /// The strictly decoded bytes with the close identities they project (or
    /// why those are refused); `None` when the bytes are not a projection.
    raw: Option<(
        WorkItemsProjection,
        std::result::Result<ProjectedCloseEvents, String>,
    )>,
    /// The usable proof snapshot that authenticates exactly these bytes.
    proof: Option<CloseProjectionSnapshot>,
}

impl ReplacedWorkItemsPublication {
    fn decode_projection(bytes: &[u8]) -> Option<WorkItemsProjection> {
        count_replaced_projection_decode();
        serde_json::from_slice(bytes).ok()
    }

    /// The publication a save replaces as its readers saw it: the stored
    /// bytes with the overlay records that extend them (Issue #8121).
    fn logical(
        works_path: &Path,
        bytes: &[u8],
        mut raw: Option<WorkItemsProjection>,
        proofs: Option<&[u8]>,
        overlay: Option<&[u8]>,
    ) -> Result<Self> {
        let overrides = match raw.as_mut() {
            Some(raw) => works_overlay::apply_to_raw(works_path, bytes, overlay, raw)?,
            None => works_overlay::ProofOverrides::new(),
        };
        let mut replaced = Self::new(bytes, raw, proofs);
        if let Some(proof) = replaced.proof.as_mut() {
            works_overlay::apply_proof_overrides(&mut proof.events, overrides);
        }
        Ok(replaced)
    }

    fn new(bytes: &[u8], raw: Option<WorkItemsProjection>, proofs: Option<&[u8]>) -> Self {
        let hash = close_projection_hash(bytes);
        let proof = proofs.and_then(|proofs| {
            close_projection_snapshot_for_hash(&hash, proofs)
                .ok()
                .flatten()
        });
        Self::with_hash(hash, raw, proof)
    }

    fn with_hash(
        hash: String,
        raw: Option<WorkItemsProjection>,
        proof: Option<CloseProjectionSnapshot>,
    ) -> Self {
        let raw = raw.map(|raw| {
            let mut events = BTreeMap::new();
            let events = collect_projected_close_events(&raw, &mut events)
                .map(|()| events)
                .map_err(|error| match error {
                    GwtError::Other(message) => message,
                    other => other.to_string(),
                });
            (raw, events)
        });
        Self { hash, raw, proof }
    }
}

/// Whether exactly one proof snapshot is bound to these Works bytes.
///
/// Callers that only ask this question do not need the snapshots' events,
/// which are most of a proof file that reaches hundreds of megabytes; reading
/// just each snapshot's hash keeps the version, count and ambiguity checks of
/// [`close_projection_snapshot_for_hash`] (Issue #8121).
fn has_matching_close_projection_snapshot(
    projection: Option<&[u8]>,
    proofs: Option<&[u8]>,
) -> bool {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Snapshot {
        projection_hash: String,
        #[serde(rename = "events")]
        _events: serde::de::IgnoredAny,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Proofs {
        version: u32,
        snapshots: Vec<Snapshot>,
    }
    let (Some(projection), Some(proofs)) = (projection, proofs) else {
        return false;
    };
    let Ok(proofs) = serde_json::from_slice::<Proofs>(proofs) else {
        return false;
    };
    let hash = close_projection_hash(projection);
    proofs.version == 1
        && proofs.snapshots.len() <= 2
        && proofs
            .snapshots
            .iter()
            .filter(|snapshot| snapshot.projection_hash == hash)
            .count()
            == 1
}

fn load_matching_close_projection_snapshot(
    works_path: &Path,
) -> Result<Option<works_overlay::CloseProof>> {
    if works_overlay::reads_enabled() {
        // Issue #8121: a host already holds these Works and their proof.
        return works_overlay::held_close_proof(works_path);
    }
    let proofs_path = workspace_close_projection_proofs_path(works_path);
    validate_workspace_local_close_path(&proofs_path)?;
    let bytes = read_intake_snapshot_file(works_path)?;
    let proofs = read_intake_snapshot_file(&proofs_path)?;
    let (Some(bytes), Some(proofs)) = (bytes, proofs) else {
        return Ok(None);
    };
    let Some(snapshot) =
        close_projection_snapshot_for_hash(&close_projection_hash(&bytes), &proofs)?
    else {
        return Ok(None);
    };
    Ok(Some(works_overlay::CloseProof::new(
        snapshot.events,
        works_overlay::proof_overrides(works_path, &bytes)?,
    )))
}

fn collect_projected_close_events(
    projection: &WorkItemsProjection,
    accepted: &mut ProjectedCloseEvents,
) -> Result<()> {
    for item in &projection.work_items {
        let mut ids = HashMap::new();
        for event in &item.events {
            if let Some(previous) = ids.insert(event.id.as_str(), event) {
                if previous != event {
                    return Err(GwtError::Other(format!("close projection proof refuses divergent duplicate projected event IDs in Work {}; inspect execution.status for available recoveries; restoring proof requires a canonical complete Work event rebuild", item.id)));
                }
            }
        }
        for event in &item.events {
            // Board-reference Updates share the local lifecycle log. Preserve
            // their accepted identities before inline compaction drops them.
            if matches!(
                event.kind,
                WorkEventKind::Pause
                    | WorkEventKind::Done
                    | WorkEventKind::Discard
                    | WorkEventKind::Update
            ) {
                accepted
                    .entry(item.id.clone())
                    .or_default()
                    .insert(event.id.clone(), close_event_projection_digest(event)?);
            }
        }
    }
    Ok(())
}

/// Issue #8111 (SPEC #2359 FR-8111): the root proof entry of a Work that
/// authenticates its base store. The key is not an event identity, so a
/// binary that predates the base store carries it like any inherited identity
/// and drops it exactly when it drops that Work's inherited proof.
const CLOSE_PROOF_BASE_BINDING: &str = "~base";

/// FR-8111-6 (stage 2): the root proof lists only the identities the base
/// store does not hold yet. A binary that predates the base store reader then
/// fails exact terminal confirmation closed, so this ships only in a release
/// after the one that carries the reader (FR-8111-5, stage 1, wrote `true`).
const ROOT_PROOF_RETAINS_BASE_IDENTITIES: bool = false;

#[cfg(test)]
thread_local! {
    pub(super) static ROOT_PROOF_RETAINS_BASE_IDENTITIES_OVERRIDE: std::cell::Cell<Option<bool>> =
        const { std::cell::Cell::new(None) };
}

fn root_proof_retains_base_identities() -> bool {
    #[cfg(test)]
    if let Some(retains) = ROOT_PROOF_RETAINS_BASE_IDENTITIES_OVERRIDE.with(std::cell::Cell::get) {
        return retains;
    }
    ROOT_PROOF_RETAINS_BASE_IDENTITIES
}

/// Work id -> identities the published projection no longer replays.
type PromotableCloseIdentities = BTreeMap<String, BTreeSet<String>>;

/// The state of one Work's base store that a root-proof snapshot vouches for:
/// its first `count` identities, whose running digest is `chain`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CloseProofBaseBinding {
    count: u64,
    chain: String,
    /// Whether the snapshot that carries this binding also lists the base
    /// identities themselves.
    root_retains: bool,
}

impl CloseProofBaseBinding {
    fn parse(value: &str) -> Option<Self> {
        let mut parts = value.split(':');
        let count = parts.next()?.parse().ok()?;
        let chain = parts.next()?;
        let root_retains = match parts.next()? {
            "full" => true,
            "pruned" => false,
            _ => return None,
        };
        (parts.next().is_none() && chain.len() == 64).then(|| Self {
            count,
            chain: chain.to_string(),
            root_retains,
        })
    }

    fn encode(&self) -> String {
        format!(
            "{}:{}:{}",
            self.count,
            self.chain,
            if self.root_retains { "full" } else { "pruned" }
        )
    }
}

fn close_proof_base_chain(previous: &str, event_id: &str, digest: &str) -> String {
    close_projection_hash(format!("{previous}\n{event_id}\n{digest}").as_bytes())
}

fn close_proof_base_chain_start() -> String {
    close_projection_hash(b"")
}

fn workspace_close_proof_base_path(works_path: &Path, work_id: &str) -> PathBuf {
    works_path.with_extension("close-proofs.base").join(format!(
        "{}.jsonl",
        close_projection_hash(work_id.as_bytes())
    ))
}

fn close_proof_base_line(event_id: &str, digest: &str) -> Result<Vec<u8>> {
    let mut line = serde_json::to_vec(&(event_id, digest))
        .map_err(|error| GwtError::Other(format!("close proof base json: {error}")))?;
    line.push(b'\n');
    Ok(line)
}

/// The identities `binding` vouches for, or `None` when the file does not hold
/// exactly that prefix. A longer file is fine: its tail belongs to a
/// publication that was interrupted, or to the other root-proof snapshot.
fn read_close_proof_base(
    path: &Path,
    binding: &CloseProofBaseBinding,
) -> Result<Option<BTreeMap<String, String>>> {
    validate_workspace_local_close_path(path)?;
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(WorkspaceStateLoadError::io(path, error).into()),
    };
    let mut identities = BTreeMap::new();
    let mut chain = close_proof_base_chain_start();
    let mut lines = bytes.split_inclusive(|byte| *byte == b'\n');
    for _ in 0..binding.count {
        let Some((event_id, digest)) = lines
            .next()
            .filter(|line| line.ends_with(b"\n"))
            .and_then(|line| serde_json::from_slice::<(String, String)>(line).ok())
        else {
            return Ok(None);
        };
        chain = close_proof_base_chain(&chain, &event_id, &digest);
        identities.insert(event_id, digest);
    }
    Ok((chain == binding.chain).then_some(identities))
}

/// Identities to add to one Work's base store behind its first `keep` lines.
pub(crate) struct CloseProofBaseAppend {
    path: PathBuf,
    keep: u64,
    lines: Vec<u8>,
}

/// Move promotable identities into the base store and bind it in `accepted`.
///
/// Nothing is written here: the caller may still lose its compare-and-swap,
/// so the appends travel with the prepared publication. A Work whose root
/// proof already lists exactly its base identities costs one comparison.
fn plan_close_proof_base(
    works_path: &Path,
    accepted: &mut ProjectedCloseEvents,
    promotable: PromotableCloseIdentities,
) -> Result<Vec<CloseProofBaseAppend>> {
    let root_retains = root_proof_retains_base_identities();
    let mut appends = Vec::new();
    for (work_id, identities) in promotable {
        let Some(events) = accepted.get_mut(&work_id) else {
            continue;
        };
        let path = workspace_close_proof_base_path(works_path, &work_id);
        let bound = match events.get(CLOSE_PROOF_BASE_BINDING) {
            Some(binding) => match CloseProofBaseBinding::parse(binding) {
                Some(bound) => Some(bound),
                // An accepted event carries the binding key as its identity.
                // Its digest is proof, so this Work stays in the root proof.
                None => continue,
            },
            None => None,
        };
        // A root proof that already dropped its base identities cannot claim
        // to list them again: the binding only ever moves from full to pruned.
        let root_retains = root_retains && bound.as_ref().is_none_or(|bound| bound.root_retains);
        let (mut count, mut chain, based) = match bound {
            // The root proof lists the base identities, so equal counts mean
            // equal sets and the base store is not read at all.
            Some(binding) if binding.root_retains => {
                if binding.count == identities.len() as u64 {
                    (binding.count, binding.chain, Some(identities.clone()))
                } else {
                    match read_close_proof_base(&path, &binding)? {
                        Some(base) => (
                            binding.count,
                            binding.chain,
                            Some(base.into_keys().collect::<BTreeSet<_>>()),
                        ),
                        None => (0, close_proof_base_chain_start(), None),
                    }
                }
            }
            // The root proof lists none of them: everything here is new.
            Some(binding) => (binding.count, binding.chain, None),
            None => (0, close_proof_base_chain_start(), None),
        };
        let keep = count;
        let mut lines = Vec::new();
        for event_id in &identities {
            if based.as_ref().is_some_and(|based| based.contains(event_id)) {
                continue;
            }
            let Some(digest) = events.get(event_id) else {
                continue;
            };
            lines.extend(close_proof_base_line(event_id, digest)?);
            chain = close_proof_base_chain(&chain, event_id, digest);
            count += 1;
        }
        if !lines.is_empty() {
            appends.push(CloseProofBaseAppend { path, keep, lines });
        }
        if !root_retains {
            for event_id in &identities {
                events.remove(event_id);
            }
        }
        events.insert(
            CLOSE_PROOF_BASE_BINDING.to_string(),
            CloseProofBaseBinding {
                count,
                chain,
                root_retains,
            }
            .encode(),
        );
    }
    Ok(appends)
}

/// Durably extend one Work's base store, discarding any unbound tail first.
fn append_close_proof_base(append: &CloseProofBaseAppend) -> Result<()> {
    validate_workspace_local_close_path(&append.path)?;
    let existing = match fs::read(&append.path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(WorkspaceStateLoadError::io(&append.path, error).into()),
    };
    let mut kept = 0usize;
    let mut lines = existing.split_inclusive(|byte| *byte == b'\n');
    for _ in 0..append.keep {
        match lines.next().filter(|line| line.ends_with(b"\n")) {
            Some(line) => kept += line.len(),
            None => {
                return Err(GwtError::Other(format!(
                    "close proof base store {} is shorter than its root proof binding; inspect execution.status for available recoveries; restoring proof requires a canonical complete Work event rebuild",
                    append.path.display()
                )))
            }
        }
    }
    let mut bytes = existing;
    bytes.truncate(kept);
    bytes.extend_from_slice(&append.lines);
    write_atomic(&append.path, &bytes)
}

fn projected_close_events_for_publication(
    projection: &WorkItemsProjection,
    replaced: Option<&ReplacedWorkItemsPublication>,
    inherit: bool,
) -> Result<(ProjectedCloseEvents, PromotableCloseIdentities)> {
    // Replayed inline events may lose acceptance during chronological refold.
    // Only an explicitly preserved compacted base can retain older proof; all
    // replayable close identities are regenerated from the resulting fold.
    let mut accepted = BTreeMap::new();
    // Identities the published projection no longer replays. They, and only
    // they, were accepted by a projection that is known to be published.
    let mut promotable = PromotableCloseIdentities::new();
    if let Some((replaced, (raw, raw_close_events))) = replaced
        .filter(|_| inherit)
        .and_then(|replaced| Some((replaced, replaced.raw.as_ref()?)))
    {
        let raw_close_events = raw_close_events
            .as_ref()
            .map_err(|message| GwtError::Other(message.clone()))?;
        let old_proof = replaced.proof.as_ref().map(|snapshot| &snapshot.events);
        let mut decoded = raw.clone();
        decoded.compact_inline_events();
        for old in &decoded.work_items {
            let Some(boundary) = old.events_compacted_through() else {
                continue;
            };
            let Some(current) = projection.work_items.iter().find(|item| item.id == old.id) else {
                continue;
            };
            if current.events_compacted_through() != Some(boundary) {
                continue;
            }
            let replayable = old
                .events
                .iter()
                .map(|event| event.id.as_str())
                .collect::<HashSet<_>>();
            let inherited = accepted.entry(old.id.clone()).or_insert_with(BTreeMap::new);
            if let Some(proven) = old_proof.and_then(|proof| proof.get(&old.id)) {
                inherited.extend(
                    proven
                        .iter()
                        .filter(|(id, _)| !replayable.contains(id.as_str()))
                        .map(|(id, digest)| (id.clone(), digest.clone())),
                );
            }
            // Raw persisted history may predate read-time compaction.
            // Capture only the actual folded prefix that decode drops.
            if let Some(raw_events) = raw_close_events.get(&old.id) {
                inherited.extend(
                    raw_events
                        .iter()
                        .filter(|(id, _)| !replayable.contains(id.as_str()))
                        .map(|(id, digest)| (id.clone(), digest.clone())),
                );
            }
            // A close the replaced projection replayed and this fold dropped
            // is no longer accepted. The root proof forgets it below; the base
            // store may still list it from before it returned to the inline
            // history, so the base store stops vouching for this Work.
            let folded = current
                .events
                .iter()
                .map(|event| event.id.as_str())
                .collect::<HashSet<_>>();
            if raw_close_events.get(&old.id).is_some_and(|raw_events| {
                raw_events
                    .keys()
                    .any(|id| replayable.contains(id.as_str()) && !folded.contains(id.as_str()))
            }) {
                inherited.remove(CLOSE_PROOF_BASE_BINDING);
                continue;
            }
            let identities = inherited
                .keys()
                .filter(|id| id.as_str() != CLOSE_PROOF_BASE_BINDING)
                .cloned()
                .collect::<BTreeSet<_>>();
            if !identities.is_empty() {
                promotable.insert(old.id.clone(), identities);
            }
        }
    }
    collect_projected_close_events(projection, &mut accepted)?;
    Ok((accepted, promotable))
}

fn prepare_work_items_publication(
    projection: Vec<u8>,
    accepted: ProjectedCloseEvents,
    replaced: Option<ReplacedWorkItemsPublication>,
    base_appends: Vec<CloseProofBaseAppend>,
) -> Result<PreparedWorkItemsPublication> {
    let next = CloseProjectionSnapshot {
        projection_hash: close_projection_hash(&projection),
        events: accepted,
    };
    let mut snapshots = Vec::new();
    if let Some(replaced) = replaced.filter(|replaced| replaced.hash != next.projection_hash) {
        let mut old = replaced.proof.unwrap_or(CloseProjectionSnapshot {
            projection_hash: replaced.hash,
            events: BTreeMap::new(),
        });
        match replaced.raw.map(|(_, raw_close_events)| raw_close_events) {
            Some(Ok(raw_close_events)) => {
                for (work_id, events) in raw_close_events {
                    old.events.entry(work_id).or_default().extend(events);
                }
            }
            Some(Err(_)) => old.events.clear(),
            None => {}
        }
        snapshots.push(old);
    }
    snapshots.push(next);
    let proofs = serde_json::to_vec_pretty(&CloseProjectionProofs {
        version: 1,
        snapshots,
    })
    .map_err(|error| GwtError::Other(format!("close projection proof json: {error}")))?;
    Ok(PreparedWorkItemsPublication {
        projection,
        proofs,
        base_appends,
    })
}

fn publish_work_items_with_close_proofs(
    path: &Path,
    prepared: &PreparedWorkItemsPublication,
) -> Result<()> {
    let _io = io_profile::span(ProjectionIoPhase::Save);
    let proofs_path = workspace_close_projection_proofs_path(path);
    validate_workspace_local_close_path(&proofs_path)?;
    // The root proof binds the base store, so the base store is durable first.
    // An interrupted publication leaves only an unbound tail behind it.
    for append in &prepared.base_appends {
        append_close_proof_base(append)?;
    }
    // Preserve both current and next proof before publishing Works. A failed
    // Works write leaves current evidence usable; a completed write selects
    // next evidence. Existing transaction recovery needs no new wire fields.
    write_atomic(&proofs_path, &prepared.proofs)?;
    write_atomic(path, &prepared.projection)?;
    // Issue #8121: the publication holds every overlay record. One that
    // outlives a failed removal names the replaced bytes and is ignored.
    works_overlay::discard(path)
}

fn validate_exact_work_machine_local_close_events_read_only(
    item: &WorkItem,
    works_path: &Path,
    path: &Path,
) -> Result<()> {
    let mut projected_events = HashMap::new();
    for event in &item.events {
        if let Some(previous) = projected_events.insert(event.id.as_str(), event) {
            if previous != event {
                return Err(GwtError::Other(format!(
                    "exact Work terminal confirmation found divergent duplicate projected event {}",
                    event.id
                )));
            }
        }
    }
    let mut compacted_proof = None;
    let mut compacted_base = None;
    for durable_event in read_machine_local_workspace_work_events_from_path_read_only(path)? {
        let projected_event = projected_events.get(durable_event.id.as_str());
        if projected_event.is_none() && durable_event.work_item_id != item.id {
            continue;
        }
        let Some(projected_event) = projected_event else {
            if compacted_proof.is_none() {
                compacted_proof = Some(load_matching_close_projection_snapshot(works_path)?);
            }
            let proven = compacted_proof
                .as_ref()
                .and_then(Option::as_ref)
                .and_then(|snapshot| snapshot.get(&item.id));
            let digest = close_event_projection_digest(&durable_event)?;
            if proven.and_then(|events| events.get(&durable_event.id)) == Some(&digest) {
                continue;
            }
            if compacted_base.is_none() {
                compacted_base = Some(
                    match proven
                        .and_then(|events| events.get(CLOSE_PROOF_BASE_BINDING))
                        .and_then(|binding| CloseProofBaseBinding::parse(binding))
                    {
                        Some(binding) => read_close_proof_base(
                            &workspace_close_proof_base_path(works_path, &item.id),
                            &binding,
                        )?,
                        None => None,
                    },
                );
            }
            if compacted_base
                .as_ref()
                .and_then(Option::as_ref)
                .and_then(|base| base.get(&durable_event.id))
                == Some(&digest)
            {
                continue;
            }
            return Err(GwtError::Other(format!(
                "exact Work terminal confirmation found unprojected machine-local close event {} (missing, stale, or divergent close projection proof); inspect execution.status for available recoveries; restoring proof requires a canonical complete Work event rebuild",
                durable_event.id
            )));
        };
        if !machine_local_close_event_matches_projected_lifecycle(&durable_event, projected_event) {
            return Err(GwtError::Other(format!(
                "exact Work terminal confirmation found divergent machine-local close event {}",
                durable_event.id
            )));
        }
    }
    Ok(())
}

fn append_workspace_work_events_to_path(path: &Path, events: &[WorkEvent]) -> Result<()> {
    let records = events
        .iter()
        .cloned()
        .map(WorkEventLogRecord::from_local_event)
        .collect::<Vec<_>>();
    append_workspace_work_event_records_to_path(path, &records)
}

fn serialized_workspace_work_event_bytes(event: &WorkEvent) -> Result<Vec<u8>> {
    let mut canonical = serde_json::to_vec(event)
        .map_err(|error| GwtError::Other(format!("workspace work event json: {error}")))?;
    canonical.push(b'\n');
    Ok(canonical)
}

/// Canonical tracked-shard bytes, also used by delivery certificates. Runtime
/// events keep local paths; their portable wire identity is serialized here.
pub fn canonical_workspace_work_event_bytes(
    event: &WorkEvent,
    repo_path: &Path,
) -> Result<Vec<u8>> {
    let mut portable = event.clone();
    if let Some(container) = portable.execution_container.as_mut() {
        if let Some(path) = container.worktree_path.as_deref() {
            if path
                .components()
                .any(|component| matches!(component, std::path::Component::ParentDir))
                || (path != Path::new(".")
                    && canonical_worktree_identity(path) != canonical_worktree_identity(repo_path))
            {
                return Err(GwtError::Other(format!(
                    "workspace Work event worktree path is outside its owning root: {}",
                    path.display()
                )));
            }
            container.worktree_path = Some(PathBuf::from("."));
        }
    }
    // Historical path-bound audits authenticate the absolute path too. Keep
    // their payload intact rather than publishing a shard with an invalid ID.
    if event.is_successor_supersession() && !portable.is_successor_supersession() {
        return serialized_workspace_work_event_bytes(event);
    }
    serialized_workspace_work_event_bytes(&portable)
}

/// Read-only proof of an exact immutable source event. Refuse redirected
/// managed directories just as the canonical shard writer does.
pub fn workspace_work_event_shard_matches(repo_path: &Path, event: &WorkEvent) -> Result<bool> {
    let events_dir = gwt_repo_local_work_events_dir(repo_path);
    if !validate_workspace_work_event_store_path(&events_dir)? {
        return Ok(false);
    }
    let shard = gwt_work_event_shard_path(&events_dir, &event.id);
    let bucket = shard
        .parent()
        .ok_or_else(|| GwtError::Other("Work event shard has no bucket directory".to_string()))?;
    if !validate_workspace_work_event_bucket_path(&events_dir, bucket)? {
        return Ok(false);
    }
    match fs::symlink_metadata(&shard) {
        Ok(metadata) if metadata.file_type().is_file() => {
            let bytes = fs::read(shard)?;
            Ok(bytes == serialized_workspace_work_event_bytes(event)?
                || bytes == canonical_workspace_work_event_bytes(event, repo_path)?)
        }
        Ok(_) => Ok(false),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

#[cfg(all(test, unix))]
#[test]
fn receipt_source_proof_refuses_redirected_bucket() {
    let repo = tempfile::tempdir().unwrap();
    let events = gwt_repo_local_work_events_dir(repo.path());
    let event = WorkEvent::new(WorkEventKind::Update, "receipt-work", UtcTimestamp::now());
    write_workspace_work_event_shards_to_dir(&events, std::slice::from_ref(&event)).unwrap();
    assert!(workspace_work_event_shard_matches(repo.path(), &event).unwrap());
    let shard = gwt_work_event_shard_path(&events, &event.id);
    let bucket = shard.parent().unwrap();
    let redirected = repo.path().join("redirected-source");
    fs::rename(bucket, &redirected).unwrap();
    std::os::unix::fs::symlink(&redirected, bucket).unwrap();
    let before = fs::read(redirected.join(shard.file_name().unwrap())).unwrap();
    assert!(workspace_work_event_shard_matches(repo.path(), &event).is_err());
    assert_eq!(
        fs::read(redirected.join(shard.file_name().unwrap())).unwrap(),
        before
    );
}

fn divergent_workspace_work_event_shard_error(event_id: &str, shard_path: &Path) -> GwtError {
    GwtError::Other(format!(
        "divergent Work event shard for event {} at {}",
        event_id,
        shard_path.display()
    ))
}

/// Reject symlinks and other non-directory nodes in the repo-managed tail of
/// `.gwt/work/events`. The repository root itself may legitimately have been
/// reached through a symlink, so only the store and its two managed parents
/// are inspected without following links.
fn validate_workspace_work_event_store_path(events_dir: &Path) -> Result<bool> {
    let mut store_exists = false;
    for (index, path) in events_dir.ancestors().take(3).enumerate() {
        match fs::symlink_metadata(path) {
            Ok(metadata) if metadata.file_type().is_dir() => {
                if index == 0 {
                    store_exists = true;
                }
            }
            Ok(_) => {
                return Err(std::io::Error::new(
                    ErrorKind::InvalidData,
                    format!(
                        "workspace Work event store path is not a real directory: {}",
                        path.display()
                    ),
                )
                .into())
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(store_exists)
}

fn validate_workspace_work_event_bucket_path(events_dir: &Path, bucket_dir: &Path) -> Result<bool> {
    let bucket = bucket_dir
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| is_lowercase_hex_bucket(name));
    if bucket.is_none() || bucket_dir.parent() != Some(events_dir) {
        return Err(GwtError::Other(format!(
            "workspace Work event shard bucket path is not canonical: {}",
            bucket_dir.display()
        )));
    }
    match fs::symlink_metadata(bucket_dir) {
        Ok(metadata) if metadata.file_type().is_dir() => Ok(true),
        Ok(_) => Err(std::io::Error::new(
            ErrorKind::InvalidData,
            format!(
                "workspace Work event shard bucket is not a real directory: {}",
                bucket_dir.display()
            ),
        )
        .into()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn write_workspace_work_event_shards_to_dir(events_dir: &Path, events: &[WorkEvent]) -> Result<()> {
    write_workspace_work_event_shards_to_dir_inner(events_dir, events, false)
}

struct PreparedWorkspaceWorkEventShard<'a> {
    event_id: &'a str,
    path: PathBuf,
    canonical: Vec<u8>,
    original: Vec<u8>,
}

fn prepare_workspace_work_event_shards<'a>(
    events_dir: &Path,
    events: &'a [WorkEvent],
    recover_legacy_transaction: bool,
) -> Result<Vec<PreparedWorkspaceWorkEventShard<'a>>> {
    validate_workspace_work_event_store_path(events_dir)?;
    let mut candidates = Vec::with_capacity(events.len());
    let mut originals_by_id = HashMap::with_capacity(events.len());
    let repo_path = events_dir.ancestors().nth(3).unwrap_or(events_dir);
    for event in events {
        let original = serialized_workspace_work_event_bytes(event)?;
        let shard_path = gwt_work_event_shard_path(events_dir, &event.id);
        if let Some(existing) = originals_by_id.get(&event.id) {
            if existing != &original {
                return Err(divergent_workspace_work_event_shard_error(
                    &event.id,
                    &shard_path,
                ));
            }
            continue;
        }
        originals_by_id.insert(event.id.clone(), original.clone());
        candidates.push((event, shard_path, original));
    }

    // Refuse a known divergent identity before publishing any member of this
    // transaction batch. A concurrent create is checked again below.
    let mut prepared = Vec::with_capacity(candidates.len());
    for (event, shard_path, original) in candidates {
        let bucket_dir = shard_path.parent().ok_or_else(|| {
            GwtError::Other("Work event shard path has no bucket directory".to_string())
        })?;
        validate_workspace_work_event_bucket_path(events_dir, bucket_dir)?;
        let existing = match fs::symlink_metadata(&shard_path) {
            Ok(metadata) if !metadata.file_type().is_file() => {
                return Err(GwtError::Other(format!(
                    "workspace Work event shard is not a regular file: {}",
                    shard_path.display()
                )))
            }
            Ok(_) => Some(fs::read(&shard_path)?),
            Err(error) if error.kind() == ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        // Old absolute-path shards remain immutable, readable, and replayable.
        // Only publication of a new shard requires the portable writer contract.
        if existing.as_ref() == Some(&original) {
            continue;
        }
        let canonical = match canonical_workspace_work_event_bytes(event, repo_path) {
            Ok(canonical) => canonical,
            Err(_) if recover_legacy_transaction => original.clone(),
            Err(error) => return Err(error),
        };
        if existing
            .as_ref()
            .is_some_and(|existing| *existing != canonical)
        {
            return Err(divergent_workspace_work_event_shard_error(
                &event.id,
                &shard_path,
            ));
        }
        prepared.push(PreparedWorkspaceWorkEventShard {
            event_id: &event.id,
            path: shard_path,
            canonical,
            original,
        });
    }
    Ok(prepared)
}

fn write_workspace_work_event_shards_to_dir_inner(
    events_dir: &Path,
    events: &[WorkEvent],
    recover_legacy_transaction: bool,
) -> Result<()> {
    for shard in
        prepare_workspace_work_event_shards(events_dir, events, recover_legacy_transaction)?
    {
        write_workspace_work_event_shard_bytes(
            shard.event_id,
            events_dir,
            &shard.path,
            &shard.canonical,
            Some(&shard.original),
        )?;
    }
    Ok(())
}

/// Publish one fully-written canonical event at its immutable shard path.
fn write_workspace_work_event_shard_bytes(
    event_id: &str,
    events_dir: &Path,
    shard_path: &Path,
    canonical: &[u8],
    legacy: Option<&[u8]>,
) -> Result<()> {
    let parent = shard_path.parent().ok_or_else(|| {
        GwtError::Other("Work event shard path has no parent directory".to_string())
    })?;
    if !validate_workspace_work_event_bucket_path(events_dir, parent)? {
        create_dir_all_durable(parent)?;
        validate_workspace_work_event_bucket_path(events_dir, parent)?;
    }

    let file_name = shard_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("work-event.jsonl");
    let temp_path = shard_path.with_file_name(format!(
        ".{file_name}.create-{}-{}",
        std::process::id(),
        Uuid::new_v4()
    ));
    {
        let mut temp = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&temp_path)?;
        temp.write_all(canonical)?;
        sync_file(&temp, shard_path)?;
    }

    match fs::hard_link(&temp_path, shard_path) {
        Ok(()) => {
            fs::remove_file(&temp_path)?;
            sync_directory(parent)?;
            Ok(())
        }
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
            fs::remove_file(&temp_path)?;
            if !fs::symlink_metadata(shard_path)?.file_type().is_file() {
                return Err(GwtError::Other(format!(
                    "workspace Work event shard is not a regular file: {}",
                    shard_path.display()
                )));
            }
            let existing = fs::read(shard_path)?;
            if existing == canonical || legacy.is_some_and(|bytes| existing == bytes) {
                Ok(())
            } else {
                Err(divergent_workspace_work_event_shard_error(
                    event_id, shard_path,
                ))
            }
        }
        Err(error) => {
            let _ = fs::remove_file(&temp_path);
            Err(error.into())
        }
    }
}

fn append_workspace_work_event_records_to_path(
    path: &Path,
    records: &[WorkEventLogRecord],
) -> Result<()> {
    if records.is_empty() {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        create_dir_all_durable(parent)?;
    }
    let mut bytes = Vec::new();
    for record in records {
        match record {
            WorkEventLogRecord::Known {
                original_line: Some(original_line),
                ..
            }
            | WorkEventLogRecord::Opaque { original_line } => {
                bytes.extend_from_slice(original_line);
            }
            WorkEventLogRecord::Known {
                event,
                original_line: None,
            } => {
                serde_json::to_writer(&mut bytes, event).map_err(|error| {
                    GwtError::Other(format!("workspace work event json: {error}"))
                })?;
            }
        }
        bytes.push(b'\n');
    }
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    file.write_all(&bytes)?;
    sync_file(&file, path)?;
    if let Some(parent) = path.parent() {
        sync_directory(parent)?;
    }
    Ok(())
}

pub fn load_recent_workspace_journal_entries(
    repo_path: &Path,
    limit: usize,
) -> Result<Vec<WorkspaceJournalEntry>> {
    load_recent_workspace_journal_entries_from_path(
        &gwt_workspace_journal_path_for_repo_path(repo_path),
        limit,
    )
}

pub fn load_recent_workspace_journal_entries_from_path(
    path: &Path,
    limit: usize,
) -> Result<Vec<WorkspaceJournalEntry>> {
    ensure_supported_workspace_layout(path)?;
    if limit == 0 || !path.exists() {
        return Ok(Vec::new());
    }
    let content = fs::read_to_string(path)?;
    let mut entries = content
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            serde_json::from_str::<WorkspaceJournalEntry>(line)
                .map_err(|error| GwtError::Other(format!("workspace journal json: {error}")))
        })
        .collect::<Result<Vec<_>>>()?;
    entries.sort_by_key(|entry| std::cmp::Reverse(entry.updated_at));
    entries.truncate(limit);
    Ok(entries)
}

fn synthesize_workspace_work_items_from_legacy_paths(
    current_path: &Path,
    journal_path: &Path,
    project_root: &Path,
) -> Result<WorkItemsProjection> {
    let projection = load_workspace_projection_from_path(current_path)?;
    let mut journal_entries =
        load_recent_workspace_journal_entries_from_path(journal_path, usize::MAX)?;
    journal_entries.sort_by_key(|entry| entry.updated_at);
    let updated_at = projection
        .as_ref()
        .map(|projection| projection.updated_at)
        .or_else(|| journal_entries.last().map(|entry| entry.updated_at))
        .unwrap_or_else(UtcTimestamp::now);
    let Some(item) = synthesize_workspace_work_item_from_legacy(
        projection.as_ref(),
        &journal_entries,
        project_root,
    ) else {
        return Ok(WorkItemsProjection::empty(updated_at));
    };
    Ok(WorkItemsProjection {
        updated_at: item.updated_at,
        work_items: vec![item],
    })
}

fn synthesize_workspace_work_item_from_legacy(
    projection: Option<&WorkspaceProjection>,
    journal_entries: &[WorkspaceJournalEntry],
    _project_root: &Path,
) -> Option<WorkItem> {
    // The shared projection keeps other Works' Session assignments, but a
    // legacy WorkItem must only inherit the selected Work's agents/status.
    let scoped_projection = projection.map(|projection| {
        let mut scoped = projection.clone();
        scoped.agents = projection
            .latest_agents()
            .filter(|agent| {
                agent
                    .workspace_id
                    .as_deref()
                    .is_none_or(|id| id == scoped.id)
            })
            .cloned()
            .collect();
        scoped
    });
    let projection = scoped_projection.as_ref();
    if projection.is_none() && journal_entries.is_empty() {
        return None;
    }
    if let Some(projection) = projection {
        let has_workspace_identity = projection.assigned_agents().next().is_some()
            || projection.git_details.is_some()
            || !projection.board_refs.is_empty()
            || projection.status_category != WorkspaceStatusCategory::Unknown;
        if journal_entries.is_empty() && !has_workspace_identity {
            return None;
        }
    }
    let first_entry = journal_entries.first();
    let last_entry = journal_entries.last();
    let id = projection
        .map(|projection| projection.id.clone())
        .or_else(|| first_entry.map(|entry| format!("legacy-{}", entry.id)))?;
    let title = projection
        .map(|projection| projection.title.clone())
        .or_else(|| {
            first_entry.and_then(|entry| {
                non_empty_clone(entry.title.as_deref())
                    .or_else(|| non_empty_clone(entry.agent_title_summary.as_deref()))
                    .or_else(|| non_empty_clone(entry.summary.as_deref()))
            })
        })
        .unwrap_or_else(|| "Work history".to_string());
    let status_category = projection
        .map(WorkspaceProjection::effective_status_category)
        .or_else(|| last_entry.and_then(|entry| entry.status_category))
        .unwrap_or(WorkspaceStatusCategory::Unknown);
    let summary = projection
        .and_then(|projection| projection.summary.clone())
        .or_else(|| last_entry.and_then(|entry| entry.summary.clone()))
        .or_else(|| last_entry.and_then(|entry| entry.status_text.clone()));
    let progress_summary = projection
        .and_then(|projection| projection.progress_summary.clone())
        .or_else(|| last_entry.and_then(|entry| entry.progress_summary.clone()));
    let owner = projection
        .and_then(|projection| projection.owner.clone())
        .or_else(|| last_entry.and_then(|entry| entry.owner.clone()));
    let created_at = first_entry
        .map(|entry| entry.updated_at)
        .or_else(|| projection.map(|projection| projection.updated_at))
        .unwrap_or_else(UtcTimestamp::now);
    let updated_at = projection
        .map(|projection| projection.updated_at)
        .or_else(|| last_entry.map(|entry| entry.updated_at))
        .unwrap_or(created_at);
    let completed_at = (status_category == WorkspaceStatusCategory::Done).then_some(updated_at);
    let mut item = WorkItem {
        id: id.clone(),
        title,
        intent: summary.clone(),
        summary,
        progress_summary,
        status_category,
        owner,
        created_at,
        updated_at,
        completed_at,
        agents: Vec::new(),
        execution_containers: Vec::new(),
        board_refs: projection
            .map(|projection| projection.board_refs.clone())
            .unwrap_or_default(),
        related_work_item_ids: Vec::new(),
        events: Vec::new(),
        legacy_metadata_snapshot: None,
        legacy_metadata_authoritative: false,
        legacy_metadata_snapshot_at: None,
        duplicate_event_containers: Default::default(),
        discarded: false,
        discarded_at: None,
    };
    if let Some(projection) = projection {
        item.agents
            .extend(projection.assigned_agents().map(|agent| WorkAgentRef {
                session_id: agent.session_id.clone(),
                agent_id: Some(agent.agent_id.clone()),
                display_name: Some(agent.display_name.clone()),
                updated_at: agent.updated_at,
                // Synthesized from the projection, not from a work event.
                attached_by: None,
            }));
        if let Some(details) = projection.git_details.as_ref() {
            item.execution_containers
                .push(WorkspaceExecutionContainerRef {
                    branch: details.branch.clone(),
                    worktree_path: details.worktree_path.clone(),
                    pr_number: details.pr_number,
                    pr_url: details.pr_url.clone(),
                    pr_state: details.pr_state.clone(),
                });
        }
    }
    for (index, entry) in journal_entries.iter().enumerate() {
        let mut event = WorkEvent::new(
            workspace_work_event_kind_from_journal(index, entry),
            id.clone(),
            entry.updated_at,
        );
        event.id = format!("legacy-journal-{}", entry.id);
        event.title = entry
            .title
            .clone()
            .or_else(|| entry.agent_title_summary.clone());
        event.intent = entry
            .agent_current_focus
            .clone()
            .or_else(|| entry.summary.clone());
        event.summary = entry.summary.clone().or_else(|| entry.status_text.clone());
        event.progress_summary = entry.progress_summary.clone();
        event.status_category = entry.status_category;
        event.owner = entry.owner.clone();
        event.next_action = entry.next_action.clone();
        event.agent_session_id = entry.agent_session_id.clone();
        if let Some(session_id) = non_empty_clone(entry.agent_session_id.as_deref()) {
            if !item
                .agents
                .iter()
                .any(|agent| agent.session_id == session_id)
            {
                item.agents.push(WorkAgentRef {
                    session_id,
                    agent_id: None,
                    display_name: entry.agent_title_summary.clone(),
                    updated_at: entry.updated_at,
                    // Synthesized from a legacy journal entry, not a work event.
                    attached_by: None,
                });
            }
        }
        item.events.push(event);
    }
    if item.events.is_empty() {
        let mut event = WorkEvent::new(
            workspace_work_event_kind_from_status(status_category, 0),
            id,
            updated_at,
        );
        event.title = Some(item.title.clone());
        event.summary = item.summary.clone();
        event.progress_summary = item.progress_summary.clone();
        event.status_category = Some(status_category);
        event.owner = item.owner.clone();
        item.events.push(event);
    }
    item.events.sort_by_key(|event| event.updated_at);
    Some(item)
}

#[cfg(test)]
fn workspace_work_event_from_journal_entry(
    projection: &WorkspaceProjection,
    entry: &WorkspaceJournalEntry,
) -> WorkEvent {
    workspace_work_event_from_journal_entry_for_root(projection, entry, &projection.project_root)
}

fn workspace_work_event_from_journal_entry_for_root(
    projection: &WorkspaceProjection,
    entry: &WorkspaceJournalEntry,
    work_event_root: &Path,
) -> WorkEvent {
    let (work_item_id, execution_container) = workspace_work_event_target_from_projection(
        projection,
        entry.agent_session_id.as_deref(),
        work_event_root,
    );
    // The projection is shared per repository. What it says fills in for its own
    // Work, never for the one another agent reports on.
    let own = (work_item_id == projection.id).then_some(projection);
    let status = entry.status_category.unwrap_or_else(|| match own {
        Some(own) => own.status_category,
        None => (entry.agent_session_id.as_deref())
            .and_then(|session| projection.latest_agent_for_session(session))
            .map_or(WorkspaceStatusCategory::Active, |agent| {
                agent.status_category
            }),
    });
    let mut event = WorkEvent::new(
        workspace_work_event_kind_from_status(status, 1),
        work_item_id,
        entry.updated_at,
    );
    event.title = entry
        .title
        .clone()
        .or_else(|| entry.agent_title_summary.clone())
        .or_else(|| own.map(|own| own.title.clone()));
    event.intent = entry
        .agent_current_focus
        .clone()
        .or_else(|| entry.summary.clone())
        .or_else(|| own?.summary.clone());
    event.summary = entry.summary.clone().or_else(|| entry.status_text.clone());
    event.progress_summary = entry
        .progress_summary
        .clone()
        .or_else(|| own?.progress_summary.clone());
    event.status_category = Some(status);
    event.owner = entry.owner.clone().or_else(|| own?.owner.clone());
    event.next_action = entry.next_action.clone();
    event.agent_session_id = entry.agent_session_id.clone();
    if let Some(session_id) = entry.agent_session_id.as_deref() {
        if let Some(agent) = projection.latest_agent_for_session(session_id) {
            event.agent_id = Some(agent.agent_id.clone());
            event.display_name = Some(agent.display_name.clone());
        }
    }
    event.execution_container = execution_container;
    event
}

pub fn workspace_work_event_from_board_entry(
    projection: &WorkspaceProjection,
    entry: &BoardEntry,
) -> WorkEvent {
    let (work_item_id, execution_container) = workspace_work_event_target_from_projection(
        projection,
        entry.origin_session_id.as_deref(),
        &projection.project_root,
    );
    let mut event = WorkEvent::new(
        workspace_work_event_kind_from_board_entry(entry),
        work_item_id,
        entry.updated_at,
    );
    // SPEC-3075 FR-003/FR-004: a Board post body is the Work *status*
    // (a point-in-time snapshot), never its *purpose* (identity). The identity
    // comes from the agent-declared `title_summary`; if absent, the existing
    // Work title is preserved (the body must not become the title). The body is
    // retained only as `summary`. This stops "the summary is a status snapshot,
    // not what the Work is".
    // The history is a tracked file of the repository.
    let title_summary = entry
        .title_summary
        .as_deref()
        .map(crate::public_identity::hide_private_places);
    event.title = title_summary
        .clone()
        .or_else(|| Some(projection.title.clone()));
    event.intent = title_summary;
    event.summary = Some(crate::public_identity::hide_private_places(&entry.body));
    event.status_category = Some(match entry.kind {
        BoardEntryKind::Blocked => WorkspaceStatusCategory::Blocked,
        BoardEntryKind::Next
        | BoardEntryKind::Status
        | BoardEntryKind::Claim
        | BoardEntryKind::Handoff
        | BoardEntryKind::Decision => WorkspaceStatusCategory::Active,
        BoardEntryKind::Request | BoardEntryKind::Impact | BoardEntryKind::Question => {
            projection.status_category
        }
    });
    event.owner = entry
        .related_owners
        .first()
        .cloned()
        .or_else(|| projection.owner.clone());
    event.agent_session_id = entry.origin_session_id.clone();
    event.agent_id = entry.origin_agent_id.clone();
    event.board_entry_id = Some(entry.id.clone());
    event.execution_container = execution_container;
    event
}

/// Resolve a Board entry to one existing, current Session-owned Work.
///
/// Board history is independently durable, so an unverifiable origin is a
/// normal `None`: callers keep the Board entry but must not mutate current or
/// append a Work event. The returned event derives Work identity and Agent
/// metadata only from the locked projections; untrusted origin Agent metadata
/// from the Board payload never enters the tracked Work log.
pub fn resolve_workspace_work_event_from_board_entry(
    projection: &WorkspaceProjection,
    work_items: &WorkItemsProjection,
    entry: &BoardEntry,
) -> Option<WorkEvent> {
    let session_id = entry
        .origin_session_id
        .as_deref()
        .map(str::trim)
        .filter(|session_id| board_origin_session_id_is_safe(session_id))?;
    let agent = projection
        .latest_agent_for_session(session_id)
        .filter(|agent| {
            agent.affiliation_status == WorkspaceAgentAffiliationStatus::Assigned
                && entry.updated_at >= agent.updated_at
        })?;
    let work_item_id = agent
        .workspace_id
        .as_deref()
        .map(str::trim)
        .filter(|work_item_id| !work_item_id.is_empty())?;

    if let Some(origin_branch) = entry
        .origin_branch
        .as_deref()
        .map(canonical_session_bound_branch)
        .filter(|branch| !branch.is_empty())
    {
        let assigned_branch =
            canonical_session_bound_branch(agent.branch.as_deref().unwrap_or_default());
        if assigned_branch.is_empty() || origin_branch != assigned_branch {
            return None;
        }
    }

    let mut target_matches = work_items
        .work_items
        .iter()
        .filter(|item| item.id == work_item_id);
    let target = target_matches.next()?;
    if target_matches.next().is_some()
        || target.is_terminal()
        || entry.updated_at < target.updated_at
    {
        return None;
    }

    let mut session_targets = work_items.work_items.iter().filter(|item| {
        !item.is_terminal()
            && item
                .agents
                .iter()
                .any(|work_agent| work_agent.session_id == session_id)
    });
    if session_targets.next().map(|item| item.id.as_str()) != Some(work_item_id)
        || session_targets.next().is_some()
    {
        return None;
    }

    let execution_container = resolve_board_target_execution_container(target, agent)?;
    let mut event = WorkEvent::new(
        workspace_work_event_kind_from_board_entry(entry),
        work_item_id,
        entry.updated_at,
    );
    let title_summary = entry
        .title_summary
        .as_deref()
        .map(crate::public_identity::hide_private_places);
    event.title = non_empty_clone(title_summary.as_deref());
    event.intent = event.title.clone();
    event.summary = non_empty_clone(Some(
        crate::public_identity::hide_private_places(&entry.body).as_str(),
    ));
    event.status_category = Some(match entry.kind {
        BoardEntryKind::Blocked => WorkspaceStatusCategory::Blocked,
        BoardEntryKind::Next
        | BoardEntryKind::Status
        | BoardEntryKind::Claim
        | BoardEntryKind::Handoff
        | BoardEntryKind::Decision => WorkspaceStatusCategory::Active,
        BoardEntryKind::Request | BoardEntryKind::Impact | BoardEntryKind::Question => {
            target.status_category
        }
    });
    event.owner = target.owner.clone();
    event.agent_session_id = Some(agent.session_id.clone());
    event.agent_id = non_empty_clone(Some(agent.agent_id.as_str()));
    event.display_name = non_empty_clone(Some(agent.display_name.as_str()));
    event.board_entry_id = Some(entry.id.clone());
    event.execution_container = Some(execution_container);
    // A Board refresh is not new Work activity. Ignore the generated UUID
    // when recognizing a revision already reflected in the locked Work.
    if target
        .events
        .iter()
        .filter(|previous| {
            previous.board_entry_id == event.board_entry_id
                && previous.updated_at == event.updated_at
        })
        .any(|previous| {
            let mut candidate = event.clone();
            candidate.id.clone_from(&previous.id);
            candidate == *previous
        })
    {
        return None;
    }
    Some(event)
}

fn board_origin_session_id_is_safe(session_id: &str) -> bool {
    let bytes = session_id.as_bytes();
    !session_id.is_empty()
        && !matches!(session_id, "." | "..")
        && !session_id.contains('/')
        && !session_id.contains('\\')
        && !session_id.contains('\0')
        && !(bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
}

fn resolve_board_target_execution_container(
    target: &WorkItem,
    agent: &WorkspaceAgentSummary,
) -> Option<WorkspaceExecutionContainerRef> {
    if target.execution_containers.is_empty() {
        return None;
    }

    let assigned_branch =
        canonical_session_bound_branch(agent.branch.as_deref().unwrap_or_default());
    let assigned_worktree = agent.worktree_path.as_deref();
    if assigned_branch.is_empty() && assigned_worktree.is_none() {
        return None;
    }

    let mut matches = target.execution_containers.iter().filter(|container| {
        let branch_matches = assigned_branch.is_empty()
            || canonical_session_bound_branch(container.branch.as_deref().unwrap_or_default())
                == assigned_branch;
        let worktree_matches = assigned_worktree
            .is_none_or(|worktree| container.worktree_path.as_deref() == Some(worktree));
        branch_matches && worktree_matches
    });
    let container = matches.next()?.clone();
    matches.next().is_none().then_some(container)
}

fn workspace_work_event_kind_from_board_entry(entry: &BoardEntry) -> WorkEventKind {
    match entry.kind {
        BoardEntryKind::Claim => WorkEventKind::Claim,
        BoardEntryKind::Blocked => WorkEventKind::Blocked,
        BoardEntryKind::Handoff => WorkEventKind::Handoff,
        BoardEntryKind::Next
        | BoardEntryKind::Status
        | BoardEntryKind::Decision
        | BoardEntryKind::Request
        | BoardEntryKind::Impact
        | BoardEntryKind::Question => WorkEventKind::Update,
    }
}

fn workspace_work_event_kind_from_journal(
    index: usize,
    entry: &WorkspaceJournalEntry,
) -> WorkEventKind {
    workspace_work_event_kind_from_status(
        entry
            .status_category
            .unwrap_or(WorkspaceStatusCategory::Unknown),
        index,
    )
}

fn workspace_work_event_kind_from_status(
    status_category: WorkspaceStatusCategory,
    index: usize,
) -> WorkEventKind {
    match status_category {
        WorkspaceStatusCategory::Done => WorkEventKind::Done,
        WorkspaceStatusCategory::Blocked => WorkEventKind::Blocked,
        _ if index == 0 => WorkEventKind::Start,
        _ => WorkEventKind::Update,
    }
}

fn workspace_execution_container_from_projection(
    projection: &WorkspaceProjection,
) -> Option<WorkspaceExecutionContainerRef> {
    projection
        .git_details
        .as_ref()
        .map(|details| WorkspaceExecutionContainerRef {
            branch: details.branch.clone(),
            worktree_path: details.worktree_path.clone(),
            pr_number: details.pr_number,
            pr_url: details.pr_url.clone(),
            pr_state: details.pr_state.clone(),
        })
}

fn workspace_work_event_target_from_projection(
    projection: &WorkspaceProjection,
    agent_session_id: Option<&str>,
    work_event_root: &Path,
) -> (String, Option<WorkspaceExecutionContainerRef>) {
    if let Some(agent) = agent_session_id
        .and_then(|session_id| latest_workspace_agent_for_session(projection, session_id))
    {
        let container = workspace_execution_container_from_agent(agent);
        let assigned_work_id = (!agent.is_unassigned())
            .then(|| agent.workspace_id.clone())
            .flatten();
        let work_item_id = assigned_work_id
            .or_else(|| {
                container.as_ref().and_then(|container| {
                    canonical_work_id(
                        work_event_root,
                        container.branch.as_deref(),
                        container.worktree_path.as_deref(),
                    )
                })
            })
            .unwrap_or_else(|| projection.id.clone());
        return (work_item_id, container);
    }

    (
        projection.id.clone(),
        workspace_execution_container_from_projection(projection),
    )
}

fn workspace_execution_container_from_agent(
    agent: &WorkspaceAgentSummary,
) -> Option<WorkspaceExecutionContainerRef> {
    let branch = non_empty_clone(agent.branch.as_deref());
    let worktree_path = agent.worktree_path.clone();
    if branch.is_none() && worktree_path.is_none() {
        return None;
    }
    Some(WorkspaceExecutionContainerRef {
        branch,
        worktree_path,
        pr_number: None,
        pr_url: None,
        pr_state: None,
    })
}

/// Sweep only scratch files from interrupted Work and transaction publications.
/// A live or unobservable writer may still rename its file into place.
pub fn prune_interrupted_project_writes(projects: &Path, alive: impl Fn(u32) -> Option<bool>) {
    fn plain_dir(path: &Path) -> bool {
        fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir())
    }

    if !plain_dir(projects) {
        return;
    }
    let Ok(entries) = fs::read_dir(projects) else {
        return;
    };
    for project in entries.flatten() {
        if crate::repo_hash::RepoHash::parse(&project.file_name().to_string_lossy()).is_err()
            || !project.file_type().is_ok_and(|kind| kind.is_dir())
        {
            continue;
        }
        let state = project.path().join("project-state");
        if !plain_dir(&state) {
            continue;
        }
        let Ok(files) = fs::read_dir(state) else {
            continue;
        };
        for file in files.flatten() {
            let Some(pid) = file.file_name().to_str().and_then(project_write_pid) else {
                continue;
            };
            if !file.file_type().is_ok_and(|kind| kind.is_file()) || alive(pid) != Some(false) {
                continue;
            }
            if let Err(error) = fs::remove_file(file.path()) {
                if error.kind() != ErrorKind::NotFound {
                    tracing::warn!(%error, "Could not remove interrupted project write");
                }
            }
        }
    }
}

fn project_write_pid(name: &str) -> Option<u32> {
    let (pid, nonce) = name
        .strip_prefix(".works.json.tmp-")
        .or_else(|| name.strip_prefix(".pending-state-transaction.json.tmp-"))?
        .split_once('-')?;
    let owner = pid.parse::<u32>().ok()?;
    let id = Uuid::try_parse(nonce).ok()?;
    (owner != 0 && owner.to_string() == pid && id.get_version_num() == 4 && id.to_string() == nonce)
        .then_some(owner)
}

pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        create_dir_all_durable(parent)?;
    }
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("current.json");
    let tmp = path.with_file_name(format!(
        ".{file_name}.tmp-{}-{}",
        std::process::id(),
        Uuid::new_v4()
    ));
    let mut file = fs::File::create_new(&tmp)?;
    let publish = || -> Result<()> {
        file.write_all(bytes)?;
        match path.parent() {
            Some(_) => sync_file_before_rename(&file, path)?,
            None => sync_file(&file, path)?,
        }
        drop(file);
        fs::rename(&tmp, path)?;
        Ok(())
    };
    if let Err(error) = publish() {
        let _ = fs::remove_file(&tmp);
        return Err(error);
    }
    if let Some(parent) = path.parent() {
        sync_directory(parent)?;
    }
    Ok(())
}

fn create_dir_all_durable(path: &Path) -> Result<()> {
    if path.is_dir() {
        return Ok(());
    }
    let mut missing = Vec::new();
    let mut cursor = path;
    while !cursor.as_os_str().is_empty() && !cursor.exists() {
        missing.push(cursor.to_path_buf());
        let Some(parent) = cursor.parent() else {
            break;
        };
        cursor = parent;
    }
    fs::create_dir_all(path)?;
    for directory in missing.iter().rev() {
        sync_directory(directory)?;
        if let Some(parent) = directory
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            sync_directory(parent)?;
        }
    }
    Ok(())
}

/// Production always syncs; only this module's unit tests can override it.
fn sync_file(file: &fs::File, _path: &Path) -> Result<()> {
    #[cfg(test)]
    if tests::skip_test_sync(tests::SyncCall::File(_path.to_path_buf())) {
        return Ok(());
    }
    file.sync_all()?;
    Ok(())
}

/// Syncs a temp file that is about to be renamed into the same directory.
///
/// On macOS `F_BARRIERFSYNC` orders the data before the rename, and the
/// caller's following directory `sync_all` (`F_FULLFSYNC`) flushes the drive
/// cache, so the write is still durable when `write_atomic` returns. Other
/// platforms, and any barrier failure, keep the full file sync.
fn sync_file_before_rename(file: &fs::File, _path: &Path) -> Result<()> {
    #[cfg(test)]
    if tests::skip_test_sync(tests::SyncCall::FileBeforeRename(_path.to_path_buf())) {
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: fcntl only reads the open descriptor owned by `file`.
        if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_BARRIERFSYNC) } != -1 {
            return Ok(());
        }
    }
    file.sync_all()?;
    Ok(())
}

fn sync_directory(_path: &Path) -> Result<()> {
    #[cfg(test)]
    if tests::skip_test_sync(tests::SyncCall::Directory(_path.to_path_buf())) {
        return Ok(());
    }
    #[cfg(unix)]
    fs::File::open(_path)?.sync_all()?;
    Ok(())
}

/// SPEC-2359 US-41 (FR-151): classify a Workspace projection as stale based
/// on Git side-effect signals (worktree existence, linked PR state) and a
/// time threshold (`now - updated_at` > `config.archive_after_days`).
///
/// Returns `None` when no stale signal applies; returns the single matching
/// [`StaleReason`] when exactly one applies; returns [`StaleReason::Compound`]
/// when more than one applies so callers can prioritize compound evidence.
///
/// Network-free: PR state is read from `projection.linked_prs[].state` and
/// `git_details.pr_state`, which are populated by the existing GitHub Issue
/// cache via `gh` API (the caller keeps that cache fresh).
pub fn workspace_projection_stale_reason(
    projection: &WorkspaceProjection,
    config: &WorkspaceRetentionConfig,
    now: UtcTimestamp,
) -> Option<StaleReason> {
    let mut reasons: Vec<StaleReason> = Vec::with_capacity(3);

    if let Some(git) = &projection.git_details {
        if let Some(worktree_path) = &git.worktree_path {
            if !worktree_path.exists() {
                reasons.push(StaleReason::WorktreeMissing);
            }
        }
    }

    let mut pr_closed = projection
        .git_details
        .as_ref()
        .and_then(|git| git.pr_state.as_deref())
        .map(pr_state_is_closed)
        .unwrap_or(false);
    if !pr_closed {
        pr_closed = projection
            .linked_prs
            .iter()
            .any(|pr| pr.state.as_deref().map(pr_state_is_closed).unwrap_or(false));
    }
    if pr_closed {
        reasons.push(StaleReason::PrClosed);
    }

    let threshold = time::Duration::days(config.archive_after_days as i64);
    if now.signed_duration_since(projection.updated_at) > threshold {
        reasons.push(StaleReason::TimeThreshold);
    }

    match reasons.len() {
        0 => None,
        1 => Some(reasons[0]),
        _ => Some(StaleReason::Compound),
    }
}

fn pr_state_is_closed(state: &str) -> bool {
    matches!(state.to_ascii_lowercase().as_str(), "merged" | "closed")
}

/// SPEC-2359 US-41 (FR-155): why a Workspace projection is left untouched by
/// the pruner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PruneSkipReason {
    /// `workspace_projection_stale_reason()` returned `None`.
    NotStale,
    /// One or more agents on this Workspace are still affiliated or have a
    /// live window (FR-155).
    ActiveAgent,
    /// `lifecycle_stage = Archived` but `delete_after_archive_days` has not
    /// elapsed yet.
    ArchivedTooSoon,
}

/// SPEC-2359 US-41 (FR-154): action the pruner intends to take on a single
/// Workspace projection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum PruneAction {
    /// Leave the projection untouched.
    Skip { reason: PruneSkipReason },
    /// Transition `lifecycle_stage` from `Active` (or any non-Archived stage)
    /// to `Archived` and persist the change. The directory is preserved so
    /// users can recover it manually.
    Archive,
    /// Physically remove `~/.gwt/projects/<repo-hash>/workspace/` after the
    /// archive grace period.
    Delete,
}

/// SPEC-2359 US-41: a single Workspace projection classified by
/// [`classify_workspace_projections`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClassifiedProjection {
    pub workspace_id: String,
    pub project_root: PathBuf,
    pub workspace_dir: PathBuf,
    pub lifecycle_stage: WorkspaceLifecycleStage,
    pub updated_at: UtcTimestamp,
    pub stale_reason: Option<StaleReason>,
    pub action: PruneAction,
}

/// SPEC-2359 US-41 (FR-153): aggregate counts returned by [`apply_prune_plan`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PruneSummary {
    pub skipped: usize,
    pub archived: usize,
    pub deleted: usize,
}

/// SPEC-2359 US-41 (FR-153, FR-154, FR-155): walk `scan_root` (typically
/// `~/.gwt/projects/`), load each Workspace projection, and classify it as
/// `Skip` / `Archive` / `Delete`.
///
/// `is_active_session` lets the caller bridge in the live-window registry or
/// agent affiliation state held outside this crate, so the pruner stays
/// network-free and registry-free at the core layer.
pub fn classify_workspace_projections<F>(
    scan_root: &Path,
    config: &WorkspaceRetentionConfig,
    now: UtcTimestamp,
    is_active_session: F,
) -> Result<Vec<ClassifiedProjection>>
where
    F: Fn(&WorkspaceProjection) -> bool,
{
    let mut results = Vec::new();

    let entries = match fs::read_dir(scan_root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(results),
        Err(error) => return Err(WorkspaceStateLoadError::io(scan_root, error).into()),
    };

    for entry in entries {
        let entry = entry.map_err(|error| WorkspaceStateLoadError::io(scan_root, error))?;
        let project_dir = entry.path();
        if !fs::metadata(&project_dir)
            .map_err(|error| WorkspaceStateLoadError::io(&project_dir, error))?
            .is_dir()
        {
            continue;
        }
        let workspace_dir = project_dir.join("project-state");
        let Some(projection) =
            load_workspace_projection_from_path(&workspace_dir.join("current.json"))?
        else {
            continue;
        };

        let stale_reason = workspace_projection_stale_reason(&projection, config, now);

        let action = if is_active_session(&projection) {
            PruneAction::Skip {
                reason: PruneSkipReason::ActiveAgent,
            }
        } else if workspace_projection_is_empty_default(&projection) {
            PruneAction::Delete
        } else {
            match projection.lifecycle_stage {
                WorkspaceLifecycleStage::Archived => {
                    let elapsed = now.signed_duration_since(projection.updated_at);
                    let threshold = time::Duration::days(config.delete_after_archive_days as i64);
                    if elapsed > threshold {
                        PruneAction::Delete
                    } else {
                        PruneAction::Skip {
                            reason: PruneSkipReason::ArchivedTooSoon,
                        }
                    }
                }
                _ => match stale_reason {
                    Some(_) => PruneAction::Archive,
                    None => PruneAction::Skip {
                        reason: PruneSkipReason::NotStale,
                    },
                },
            }
        };

        results.push(ClassifiedProjection {
            workspace_id: projection.id.clone(),
            project_root: projection.project_root.clone(),
            workspace_dir,
            lifecycle_stage: projection.lifecycle_stage,
            updated_at: projection.updated_at,
            stale_reason: if workspace_projection_is_empty_default(&projection) {
                Some(StaleReason::EmptyProjection)
            } else {
                stale_reason
            },
            action,
        });
    }

    Ok(results)
}

fn workspace_projection_is_empty_default(projection: &WorkspaceProjection) -> bool {
    matches!(projection.title.as_str(), "Work" | "Workspace")
        && projection.status_category == WorkspaceStatusCategory::Unknown
        && matches!(projection.status_text.as_str(), "" | "No active work")
        && projection.summary.as_deref().is_none_or(str::is_empty)
        && projection
            .progress_summary
            .as_deref()
            .is_none_or(str::is_empty)
        && projection.owner.as_deref().is_none_or(str::is_empty)
        && projection.next_action.as_deref().is_none_or(str::is_empty)
        && projection.agents.iter().all(workspace_agent_is_empty_stub)
        && projection.git_details.is_none()
        && projection.board_refs.is_empty()
        && projection.lifecycle_stage == WorkspaceLifecycleStage::Planning
        && projection
            .blocked_reason
            .as_deref()
            .is_none_or(str::is_empty)
        && projection.linked_issues.is_empty()
        && projection.linked_prs.is_empty()
        && projection.tags.is_empty()
        && projection.progress_pct.is_none()
}

fn workspace_agent_is_empty_stub(agent: &WorkspaceAgentSummary) -> bool {
    agent.window_id.is_none()
        && agent.current_focus.as_deref().is_none_or(str::is_empty)
        && agent.title_summary.as_deref().is_none_or(str::is_empty)
        && agent.worktree_path.is_none()
        && agent.branch.as_deref().is_none_or(str::is_empty)
        && agent.last_board_entry_id.is_none()
        && agent.last_board_entry_kind.is_none()
        && agent.coordination_scope.is_none()
}

/// SPEC-2359 US-41 (FR-153, FR-154): apply a previously-classified plan.
///
/// When `dry_run` is `true`, the function counts the actions without touching
/// the filesystem so callers can preview the outcome. When `dry_run` is
/// `false`, `Archive` entries are persisted via `save_workspace_projection_to_path`
/// and `Delete` entries lose the projection files only. The same directory also
/// holds the scheduler queue, the PM registration, decisions and reports, and a
/// stale or empty projection says nothing about those.
pub fn apply_prune_plan(plan: &[ClassifiedProjection], dry_run: bool) -> Result<PruneSummary> {
    let mut summary = PruneSummary::default();
    for item in plan {
        let current_json = item.workspace_dir.join("current.json");
        let work_items_path =
            item.workspace_dir
                .join(if item.workspace_dir.ends_with("workspace") {
                    "work_items.json"
                } else {
                    "works.json"
                });
        match &item.action {
            PruneAction::Skip { .. } => {
                summary.skipped += 1;
            }
            PruneAction::Archive => {
                if !dry_run {
                    ensure_supported_workspace_layout(&current_json)?;
                    let lock_target = current_json.with_file_name("works.json");
                    with_workspace_work_items_lock(&lock_target, || {
                        validate_existing_workspace_state::<WorkItemsProjection>(&work_items_path)?;
                        if let Some(mut projection) =
                            load_workspace_projection_from_path(&current_json)?
                        {
                            projection.lifecycle_stage = WorkspaceLifecycleStage::Archived;
                            projection.updated_at = UtcTimestamp::now();
                            save_workspace_projection_to_path_unlocked(&current_json, &projection)?;
                        }
                        Ok(())
                    })?;
                }
                summary.archived += 1;
            }
            PruneAction::Delete => {
                if !dry_run {
                    ensure_supported_workspace_layout(&current_json)?;
                    // Validate immediately before removal. Holding works.lock
                    // inside this directory prevents its deletion on Windows.
                    validate_existing_workspace_state::<WorkspaceProjection>(&current_json)?;
                    let works = load_workspace_work_items_from_path(&work_items_path)?;
                    let has_works = works.is_some_and(|works| !works.work_items.is_empty());
                    remove_projection_files(&current_json, &work_items_path, has_works)?;
                }
                summary.deleted += 1;
            }
        }
    }
    Ok(summary)
}

fn remove_projection_files(current: &Path, works: &Path, has_works: bool) -> Result<()> {
    let mut files = vec![current.to_path_buf()];
    if !has_works {
        files.extend([
            works.to_path_buf(),
            works_overlay::overlay_path(works),
            workspace_close_projection_proofs_path(works),
        ]);
    }
    for path in files {
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => {
                return Err(GwtError::Other(format!(
                    "failed to remove workspace projection {}: {error}",
                    path.display()
                )))
            }
        }
    }
    let Some(directory) = current.parent() else {
        return Ok(());
    };
    // Lock files carry no data. Drop them only when nothing else is left, so
    // that an unused project directory still disappears.
    let leftovers = fs::read_dir(directory)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    if leftovers.iter().all(|path| {
        path.is_file()
            && path
                .extension()
                .is_some_and(|extension| extension == "lock")
    }) {
        for path in leftovers {
            let _ = fs::remove_file(path);
        }
        if fs::remove_dir(directory).is_ok() {
            if let Some(project_dir) = directory.parent() {
                let _ = fs::remove_dir(project_dir);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "persistence_tests.rs"]
mod tests;
