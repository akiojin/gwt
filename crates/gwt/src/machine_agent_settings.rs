//! Machine-wide agent admission preference and one-time project migration.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
    time::SystemTime,
};

use gwt_core::file_version::KeptReads;
use serde::{Deserialize, Serialize};

use crate::scheduler::{
    SchedulerMaxActiveChange, SchedulerMaxActiveChangeSource, SchedulerMaxActiveMode,
    SchedulerPrefs,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Policy {
    pub mode: SchedulerMaxActiveMode,
    pub manual_limit: Option<usize>,
    pub last_change: Option<SchedulerMaxActiveChange>,
    /// How much work runs at once on this computer (work-slots FR-004), also
    /// while Auto may lower it. Unset until [`settle_worker_count`] decided it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_count: Option<usize>,
}

/// How much work a new computer does at once (work-slots FR-007).
pub const NEW_COMPUTER_WORKERS: usize = 2;

impl Policy {
    /// "Do less while this computer is busy" (work-slots FR-005).
    pub fn lowers_when_busy(&self) -> bool {
        self.mode == SchedulerMaxActiveMode::Auto
    }

    /// gui-gwtd-operation-parity FR-021: without the person's approval this computer may only
    /// do less at once. `None` asks for "do less while this computer is busy",
    /// which keeps the number.
    fn check_does_no_more(&self, count: Option<usize>) -> io::Result<()> {
        let refuse = |reason: String| Err(io::Error::new(io::ErrorKind::PermissionDenied, reason));
        let Some(now) = self.manual_limit.or(self.worker_count) else {
            return refuse(
                "gwt has not read yet how many tasks run at once; open every project once, then ask again"
                    .into(),
            );
        };
        match count {
            Some(count) if count > now => refuse(format!(
                "more tasks at once need the person's approval: this computer runs {now}, and \
                 scheduler.config.set only lowers it. Ask with settings.machine.set {{worker_count: {count}}}"
            )),
            None if self.worker_count.is_none() => refuse(
                "the automatic limit may be more than the number now; ask with settings.machine.set {lower_when_busy: true}"
                    .into(),
            ),
            _ => Ok(()),
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct AppliedControl {
    change: SchedulerMaxActiveChange,
    previous_policy: Policy,
}

#[derive(Clone, Serialize, Deserialize)]
struct StoredPolicy {
    #[serde(flatten)]
    policy: Policy,
    // Actual control identities survive project receipt/ACK failures. These
    // rare operator writes cannot be identified by wall-clock timestamps.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    applied_controls: BTreeMap<String, AppliedControl>,
    /// Whether `worker_count` counts an agent that several projects share
    /// once. The first versions that kept a number counted it per project.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    shared_counted_once: bool,
}

pub fn path() -> PathBuf {
    gwt_core::paths::gwt_home().join("machine-state/agent-settings.json")
}

/// The copy every save leaves next to [`path`].
fn last_good_path() -> PathBuf {
    path().with_extension("last-good.json")
}

/// Read the authoritative preference without creating files or migrating.
pub fn load() -> io::Result<Option<Policy>> {
    load_stored().map(|stored| stored.map(|stored| stored.policy))
}

/// Read the established policy. Every project's scheduler settings depend on
/// this one file, so when its content is unreadable the last good copy answers
/// for it. Without a readable copy the error stays: an unknown limit is not
/// permission to launch.
fn load_stored() -> io::Result<Option<StoredPolicy>> {
    // Everything that reads a project's settings asks for this one file too.
    static KEPT: KeptReads<Option<StoredPolicy>> = KeptReads::new();
    let path = path();
    match KEPT.get(&path, || read_stored(&path)) {
        Err(error) if error.kind() == io::ErrorKind::InvalidData => {
            match read_stored(&last_good_path()) {
                Ok(Some(stored)) => {
                    tracing::warn!(%error, "machine agent settings are unreadable; using the last good copy");
                    Ok(Some(stored))
                }
                _ => Err(error),
            }
        }
        other => other,
    }
}

fn read_stored(path: &Path) -> io::Result<Option<StoredPolicy>> {
    let content = match fs::read_to_string(path) {
        Ok(content) => content,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let stored: StoredPolicy = serde_json::from_str(&content)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    match (stored.policy.mode, stored.policy.manual_limit) {
        (SchedulerMaxActiveMode::Auto, None) | (SchedulerMaxActiveMode::Manual, Some(1..)) => {
            Ok(Some(stored))
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid machine agent policy",
        )),
    }
}

/// Initialize once under the same cross-process lock used by explicit changes.
pub fn ensure_migrated() -> io::Result<Policy> {
    if let Some(policy) = load()? {
        return Ok(policy);
    }
    let _lock = lock()?;
    if let Some(policy) = load()? {
        return Ok(policy);
    }
    let policy = legacy_policy()?;
    save(&StoredPolicy {
        applied_controls: BTreeMap::new(),
        shared_counted_once: true,
        policy: policy.clone(),
    })?;
    Ok(policy)
}

pub fn set(
    max_active_agents_override: Option<usize>,
    source: SchedulerMaxActiveChangeSource,
    changed_at: &str,
) -> io::Result<Policy> {
    set_with_control_id(
        max_active_agents_override,
        source,
        changed_at,
        &uuid::Uuid::new_v4().to_string(),
    )
}

/// Apply a durable control once, even when a project receipt must be retried.
pub fn set_with_control_id(
    max_active_agents_override: Option<usize>,
    source: SchedulerMaxActiveChangeSource,
    changed_at: &str,
    control_id: &str,
) -> io::Result<Policy> {
    let change = SchedulerMaxActiveChange {
        changed_at: changed_at.to_string(),
        source,
        max_active_agents_override,
    };
    validate_change(&change)?;
    let _lock = lock()?;
    // This is the person's own choice, so it also replaces settings that
    // nothing could read. Refusing it would leave no way to repair them.
    let stored = match load_stored() {
        Err(error) if error.kind() == io::ErrorKind::InvalidData => {
            tracing::warn!(%error, "unreadable machine agent settings are replaced by an explicit change");
            None
        }
        other => other?,
    };
    let stored = stored.unwrap_or(StoredPolicy {
        policy: Policy {
            mode: SchedulerMaxActiveMode::Auto,
            manual_limit: None,
            last_change: None,
            worker_count: None,
        },
        applied_controls: BTreeMap::new(),
        shared_counted_once: true,
    });
    apply_unlocked(stored, &change, control_id, true)
}

/// Whether a control that nobody approved may change how much runs at once. One
/// that was applied before is only repeated.
pub(crate) fn check_unapproved(count: Option<usize>, control_id: Option<&str>) -> io::Result<()> {
    let policy = ensure_migrated()?;
    let repeated = control_id
        .map(|id| load_stored().map(|stored| (id, stored)))
        .transpose()?
        .and_then(|(id, stored)| Some(stored?.applied_controls.contains_key(id)));
    if repeated == Some(true) {
        return Ok(());
    }
    policy.check_does_no_more(count)
}

/// Check the observed project and machine configuration at the machine write
/// boundary. A replay uses its original machine inputs while retaining today's
/// machine policy; project inputs must still match that original observation.
pub(crate) fn checked_update(
    prefs: &SchedulerPrefs,
    expected_token: Option<&str>,
    change: Option<&SchedulerMaxActiveChange>,
    control_id: &str,
) -> io::Result<Policy> {
    if let Some(change) = change {
        validate_change(change)?;
    }
    ensure_migrated()?;
    // A read-only CAS observes one atomic settings snapshot. The write lock
    // was never held through the later project commit, so acquiring it here
    // adds no cross-file atomicity and couples unrelated controls to its budget.
    let _lock = change.map(|_| lock()).transpose()?;
    let stored = load_stored()?.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "machine agent settings disappeared",
        )
    })?;
    let mut observed = prefs.clone();
    let comparison_policy = if let Some(change) = change {
        if let Some(applied) = stored.applied_controls.get(control_id) {
            validate_replay(applied, change)?;
            &applied.previous_policy
        } else if prefs
            .last_control_receipt
            .as_ref()
            .is_some_and(|receipt| receipt.control_id == control_id)
        {
            // Older roster writers could commit only the project receipt.
            // Replaying it must not create a new shared-machine intent.
            tracing::warn!(control_id, "project receipt has no matching machine control; read current settings and submit a fresh explicit Max active change");
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                crate::scheduler::SCHEDULER_CONFIG_CONFLICT_ERROR,
            ));
        } else {
            &stored.policy
        }
    } else {
        &stored.policy
    };
    crate::scheduler::apply_machine_policy_to_prefs(&mut observed, comparison_policy);
    crate::scheduler::check_expected_scheduler_config_token(&observed, expected_token)?;
    if let Some(change) = change.filter(|_| !stored.applied_controls.contains_key(control_id)) {
        stored
            .policy
            .check_does_no_more(change.max_active_agents_override)?;
    }
    match change {
        Some(change) => apply_unlocked(stored, change, control_id, false),
        None => Ok(stored.policy),
    }
}

fn validate_change(change: &SchedulerMaxActiveChange) -> io::Result<()> {
    if change.max_active_agents_override == Some(0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "manual limit must be positive",
        ));
    }
    Ok(())
}

fn validate_replay(applied: &AppliedControl, change: &SchedulerMaxActiveChange) -> io::Result<()> {
    if applied.change != *change {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "machine agent control ID was already used for a different change",
        ));
    }
    Ok(())
}

fn apply_unlocked(
    mut stored: StoredPolicy,
    change: &SchedulerMaxActiveChange,
    control_id: &str,
    pressed_by_a_person: bool,
) -> io::Result<Policy> {
    if let Some(applied) = stored.applied_controls.get(control_id) {
        validate_replay(applied, change)?;
        // A prior rename may have succeeded before its directory sync failed.
        // Make the current policy durable before acknowledging that retry.
        save(&stored)?;
        return Ok(stored.policy);
    }
    stored.applied_controls.insert(
        control_id.to_string(),
        AppliedControl {
            change: change.clone(),
            previous_policy: stored.policy.clone(),
        },
    );
    // A number that no person pressed leaves "do less while busy" on: turning
    // it off lets more run.
    let fixed = change
        .max_active_agents_override
        .filter(|_| pressed_by_a_person || !stored.policy.lowers_when_busy());
    stored.policy = Policy {
        mode: if fixed.is_some() {
            SchedulerMaxActiveMode::Manual
        } else {
            SchedulerMaxActiveMode::Auto
        },
        manual_limit: fixed,
        last_change: Some(SchedulerMaxActiveChange {
            max_active_agents_override: fixed,
            ..change.clone()
        }),
        // Going back to Auto keeps the number.
        worker_count: change
            .max_active_agents_override
            .or(stored.policy.worker_count),
    };
    save(&stored)?;
    Ok(stored.policy)
}

/// Capture legacy preferences before canonical project saves remove their keys.
pub(crate) fn migration_before_project_save(project_path: &Path) -> io::Result<()> {
    if project_path
        .strip_prefix(gwt_core::paths::gwt_projects_dir())
        .is_ok_and(|relative| {
            relative.components().count() == 3
                && relative.ends_with("project-state/issue-monitor.json")
        })
    {
        ensure_migrated()?;
        let project = match fs::read_to_string(project_path) {
            Ok(content) => {
                serde_json::from_str::<BTreeMap<String, &serde_json::value::RawValue>>(&content)
                    .ok()
                    .map(|fields| {
                        // Inspect only the migration header; histories and launch
                        // ledgers need no allocation or deserialization on every save.
                        fields
                            .get("agent_roster")
                            .is_some_and(|roster| roster.get() != "null")
                            || (fields.get("max_active_agents").is_some_and(|value| {
                                serde_json::from_str::<u64>(value.get()).ok() == Some(1)
                            }) && fields.get("last_auto_max_active_agents").is_some_and(
                                |value| serde_json::from_str::<u64>(value.get()).is_ok(),
                            ) && !fields.contains_key("max_active_agents_mode")
                                && !fields.contains_key("max_active_last_change"))
                    })
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        // This shape is written only after the machine policy was made durable.
        // A roster keeps its own capacity keys and needs no recheck either.
        if project == Some(true) {
            return Ok(());
        }
        let _lock = lock()?;
        confirm_durable()?;
    }
    Ok(())
}

fn confirm_durable() -> io::Result<()> {
    let path = path();
    // A previous migration may have renamed successfully but failed its parent
    // sync. Confirm the current file under the policy lock before legacy keys
    // disappear, without changing its bytes or modification timestamp.
    fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)?
        .sync_all()?;
    #[cfg(test)]
    if gwt_core::env::var_os("GWT_TEST_FAIL_ISSUE_MONITOR_PREFS_PARENT_SYNC_ONCE")
        .is_some_and(|target| Path::new(&target) == path)
    {
        let fail_once = path.with_extension("parent-sync-fail-once");
        if fail_once.exists() {
            fs::remove_file(fail_once)?;
            return Err(io::Error::other(
                "injected machine agent settings parent sync failure",
            ));
        }
    }
    #[cfg(unix)]
    fs::File::open(path.parent().expect("machine settings parent"))?.sync_all()?;
    // Windows cannot open a directory with std::fs::File; the file itself is
    // synced above, matching the existing durable writer's compatibility path.
    Ok(())
}

fn lock() -> io::Result<gwt_core::operation_deadline::NamedFileLock> {
    let path = path();
    let lock_path = path.with_extension("lock");
    gwt_config::home::assert_test_path(&path);
    gwt_config::home::assert_test_path(&lock_path);
    fs::create_dir_all(path.parent().expect("machine settings parent"))?;
    gwt_core::operation_deadline::NamedFileLock::acquire(&lock_path, "machine agent settings")
        .map_err(|error| {
            if gwt_core::operation_deadline::is_deadline_expired(&error) {
                io::Error::new(
                    error.kind(),
                    format!("machine agent settings lock deadline: {error}"),
                )
            } else {
                error
            }
        })
}

fn save(stored: &StoredPolicy) -> io::Result<()> {
    let bytes = serde_json::to_vec_pretty(stored).map_err(io::Error::other)?;
    crate::scheduler::durable_atomic_write_siblings(&path(), &last_good_path(), &bytes)
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct LegacyPrefs {
    schema_version: Option<u32>,
    max_active_agents: Option<usize>,
    max_active_agents_mode: Option<SchedulerMaxActiveMode>,
    max_active_last_change: Option<serde_json::Value>,
}

fn legacy_policy() -> io::Result<Policy> {
    let entries = match fs::read_dir(gwt_core::paths::gwt_projects_dir()) {
        Ok(entries) => Some(entries),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let mut selected = None;
    for entry in entries.into_iter().flatten() {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let path = entry.path().join("project-state/issue-monitor.json");
        let Some((legacy, modified)) = legacy_project(&path)? else {
            continue;
        };
        if legacy.max_active_agents_mode.is_none() && legacy.max_active_agents.is_none() {
            continue;
        }
        let mode = legacy
            .max_active_agents_mode
            .unwrap_or(SchedulerMaxActiveMode::Manual);
        let changed_at = legacy
            .max_active_last_change
            .as_ref()
            .and_then(|change| change.get("changed_at")?.as_str())
            .and_then(|changed_at| {
                gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(changed_at).ok()
            })
            .unwrap_or_else(|| gwt_core::timestamp::UtcTimestamp::from(modified));
        let rank = (mode == SchedulerMaxActiveMode::Auto, changed_at, path);
        if selected.as_ref().is_none_or(|(current, _)| rank > *current) {
            selected = Some((
                rank,
                Policy {
                    mode,
                    manual_limit: (mode == SchedulerMaxActiveMode::Manual)
                        .then_some(legacy.max_active_agents.unwrap_or(1).max(1)),
                    last_change: legacy
                        .max_active_last_change
                        .and_then(|change| serde_json::from_value(change).ok()),
                    worker_count: None,
                },
            ));
        }
    }
    Ok(selected.map(|(_, policy)| policy).unwrap_or(Policy {
        mode: SchedulerMaxActiveMode::Auto,
        manual_limit: None,
        last_change: None,
        worker_count: None,
    }))
}

/// Decide once how much work runs at once here (work-slots FR-007): what this
/// computer could do before the number was one for all projects. Returns the
/// policy, still without a number while a project cannot be read.
pub fn settle_worker_count() -> io::Result<Policy> {
    let policy = ensure_migrated()?;
    let settled = |stored: &StoredPolicy| {
        stored.policy.worker_count.is_some()
            && (stored.shared_counted_once || !stored.count_may_be_repeated())
    };
    if load_stored()?.is_some_and(|stored| settled(&stored)) {
        return Ok(policy);
    }
    // Read before the settings lock is taken: a project's writer holds its own
    // lock while it waits for this one.
    let Some(before) = workers_before()? else {
        return Ok(policy);
    };
    let _lock = lock()?;
    let mut stored = load_stored()?.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "machine agent settings disappeared",
        )
    })?;
    if settled(&stored) {
        return Ok(stored.policy);
    }
    if let Some(count) = stored.policy.worker_count {
        if before.shared && before.workers < count {
            tracing::info!(
                from = count,
                to = before.workers,
                "agents that several projects share are counted once"
            );
            keep_before_recount()?;
            stored.policy.worker_count = Some(before.workers);
        }
    } else {
        // A fixed number stays the most there may be, and stays fixed.
        let count = stored
            .policy
            .manual_limit
            .map_or(before.workers, |limit| limit.min(before.workers));
        stored.policy.worker_count = Some(count);
        if stored.policy.manual_limit.is_some() {
            stored.policy.manual_limit = Some(count);
        }
    }
    stored.shared_counted_once = true;
    save(&stored)?;
    Ok(stored.policy)
}

/// The files as they were before the number was counted again and the places
/// that are too many go (work-slots FR-007). Putting both back while gwt is
/// not running returns to that state. One that is there is never replaced.
fn before_recount_paths() -> [(PathBuf, PathBuf); 2] {
    [path(), crate::agent_registry::path()].map(|file| {
        let kept = file.with_extension("before-recount.json");
        (file, kept)
    })
}

/// Without a copy nothing is changed; the next start tries again.
fn keep_before_recount() -> io::Result<()> {
    for (file, kept) in before_recount_paths() {
        if kept.try_exists()? {
            continue;
        }
        match fs::read(&file) {
            Ok(content) => crate::scheduler::durable_atomic_write(&kept, &content)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

impl StoredPolicy {
    /// Whether the number may be the one an earlier version counted, and not
    /// one that a person chose. A fixed number is always a person's.
    fn count_may_be_repeated(&self) -> bool {
        let Some(count) = self.policy.worker_count else {
            return false;
        };
        // Choosing a number on the screen is always the last change, and going
        // back to Auto by the older control keeps the fixed number before it.
        let chosen_on_screen = |policy: &Policy| {
            policy.worker_count == Some(count)
                && count <= crate::machine_settings::MAX_WORKERS
                && policy
                    .last_change
                    .as_ref()
                    .is_some_and(|change| change.source == SchedulerMaxActiveChangeSource::Gui)
        };
        self.policy.lowers_when_busy()
            && !chosen_on_screen(&self.policy)
            && !self.applied_controls.values().any(|applied| {
                applied.change.max_active_agents_override == Some(count)
                    || chosen_on_screen(&applied.previous_policy)
            })
    }
}

/// How many agents could work at once before the number was one for all
/// projects.
struct WorkersBefore {
    workers: usize,
    /// Whether an agent is on the list of more than one project.
    shared: bool,
}

/// Those of every project whose Issues start, or everybody registered here
/// when no project does. An agent that several projects share is one, and the
/// places gwt adds by itself ([`crate::agent_names::ensure_places`]) are none.
/// `None` while a project cannot be read.
fn workers_before() -> io::Result<Option<WorkersBefore>> {
    let Some(projects) = projects()? else {
        return Ok(None);
    };
    let workers_of = |prefs: &SchedulerPrefs| -> BTreeSet<String> {
        prefs
            .agent_roster
            .iter()
            .flat_map(|roster| roster.workers())
            .filter(|member| !member.place)
            .map(|member| member.agent_member_id.clone())
            .collect()
    };
    // Also in a project that starts nothing now: it may have when an earlier
    // version counted.
    let mut everybody = BTreeSet::new();
    let mut shared = false;
    let mut distinct = BTreeSet::new();
    // A project without a list could do one Issue at a time.
    let mut without_list = 0;
    for prefs in &projects {
        let workers = workers_of(prefs);
        shared |= !everybody.is_disjoint(&workers);
        if prefs.enabled {
            if prefs.agent_roster.is_none() {
                without_list += 1;
            }
            distinct.extend(workers.iter().cloned());
        }
        everybody.extend(workers);
    }
    let running = distinct.len() + without_list;
    if running > 0 {
        return Ok(Some(WorkersBefore {
            workers: running,
            shared,
        }));
    }
    let registered = crate::agent_registry::SessionMemberSnapshot::load()?
        .members()
        .iter()
        .filter(|member| {
            !member.holds_pm_role() && member.only_projects.is_empty() && !member.place
        })
        .count();
    Ok(Some(WorkersBefore {
        workers: match registered {
            0 if shared => everybody.len(),
            0 => NEW_COMPUTER_WORKERS,
            registered => registered,
        },
        shared,
    }))
}

/// The settings of every project of this computer, or `None` while one of
/// them cannot be read.
pub(crate) fn projects() -> io::Result<Option<Vec<SchedulerPrefs>>> {
    let entries = match fs::read_dir(gwt_core::paths::gwt_projects_dir()) {
        Ok(entries) => Some(entries),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let mut projects = Vec::new();
    for entry in entries.into_iter().flatten() {
        let path = entry?.path().join("project-state/issue-monitor.json");
        if !path.try_exists()? {
            continue;
        }
        match crate::load_scheduler_prefs(&path) {
            Ok(prefs) => projects.push(prefs),
            Err(error) => {
                tracing::warn!(%error, "what this computer takes over is decided once every project can be read");
                return Ok(None);
            }
        }
    }
    Ok(Some(projects))
}

/// Set how much work runs at once, whether a busy computer does less, or both.
/// What is `None` stays as it is.
pub fn set_workers(
    count: Option<usize>,
    lower_when_busy: Option<bool>,
    changed_at: &str,
) -> io::Result<Policy> {
    if count == Some(0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "at least one Issue must be able to run",
        ));
    }
    settle_worker_count()?;
    let _lock = lock()?;
    let mut stored = load_stored()?.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "machine agent settings disappeared",
        )
    })?;
    let count = count
        .or(stored.policy.worker_count)
        .or(stored.policy.manual_limit)
        .unwrap_or(NEW_COMPUTER_WORKERS);
    let lower = lower_when_busy.unwrap_or_else(|| stored.policy.lowers_when_busy());
    let manual_limit = (!lower).then_some(count);
    // Versions before this one read `mode` and `manual_limit` only.
    stored.policy = Policy {
        mode: if lower {
            SchedulerMaxActiveMode::Auto
        } else {
            SchedulerMaxActiveMode::Manual
        },
        manual_limit,
        last_change: Some(SchedulerMaxActiveChange {
            changed_at: changed_at.to_string(),
            source: SchedulerMaxActiveChangeSource::Gui,
            max_active_agents_override: manual_limit,
        }),
        worker_count: Some(count),
    };
    save(&stored)?;
    crate::agent_capacity::look_now();
    Ok(stored.policy)
}

fn legacy_project(path: &Path) -> io::Result<Option<(LegacyPrefs, SystemTime)>> {
    let committed = path.with_extension("committed.json");
    let content = match fs::read_to_string(path) {
        Ok(content) => content,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return read_legacy(&committed),
        Err(error) => return Err(error),
    };
    match serde_json::from_str::<LegacyPrefs>(&content) {
        Ok(prefs) if prefs.schema_version.is_some_and(|schema| schema != 1) => Ok(None),
        Ok(prefs) => Ok(Some((prefs, fs::metadata(path)?.modified()?))),
        Err(error) => read_legacy(&committed)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, error))
            .map(Some),
    }
}

fn read_legacy(path: &Path) -> io::Result<Option<(LegacyPrefs, SystemTime)>> {
    let content = match fs::read_to_string(path) {
        Ok(content) => content,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let prefs: LegacyPrefs = serde_json::from_str(&content)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    if prefs.schema_version.is_some_and(|schema| schema != 1) {
        return Ok(None);
    }
    Ok(Some((prefs, fs::metadata(path)?.modified()?)))
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        time::{Duration, SystemTime},
    };

    use serde_json::json;

    use super::*;

    fn legacy(project: &str, value: serde_json::Value) -> PathBuf {
        let path = gwt_core::paths::gwt_projects_dir()
            .join(project)
            .join("project-state/issue-monitor.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, value.to_string()).unwrap();
        path
    }

    /// Every project reads this file, so breaking it must not stop them all.
    #[test]
    fn unreadable_settings_answer_from_the_last_good_copy() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let source = SchedulerMaxActiveChangeSource::Gui;
        set(Some(3), source, "2026-12-24T00:00:00Z").unwrap();
        let project = gwt_core::paths::gwt_projects_dir()
            .join("one")
            .join("project-state/issue-monitor.json");
        crate::save_scheduler_prefs(&project, &SchedulerPrefs::default()).unwrap();

        for broken in [&b"{"[..], b"\xff", br#"{"mode":"manual","manual_limit":0}"#] {
            fs::write(path(), broken).unwrap();
            assert_eq!(load().unwrap().unwrap().manual_limit, Some(3));
            assert_eq!(
                crate::load_scheduler_prefs(&project)
                    .unwrap()
                    .max_active_agents,
                3
            );
        }

        // Nothing readable is left: the limit is unknown, until the person
        // sets it again.
        fs::write(last_good_path(), "{").unwrap();
        assert_eq!(load().unwrap_err().kind(), io::ErrorKind::InvalidData);
        assert!(ensure_migrated().is_err());
        set(Some(2), source, "2026-12-24T00:01:00Z").unwrap();
        assert_eq!(load().unwrap().unwrap().manual_limit, Some(2));
    }

    #[test]
    fn migration_prefers_any_auto_including_committed_partial_preferences() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        assert_eq!(load().unwrap(), None);
        assert!(!home.path().join("machine-state").exists());
        legacy(
            "manual",
            json!({
                "max_active_agents": 8,
                "max_active_last_change": {
                    "changed_at": "2099-01-01T00:00:00Z",
                    "source": "gui", "max_active_agents_override": 8
                }
            }),
        );
        let auto = legacy("auto", json!({"max_active_agents_mode": "auto"}));
        fs::rename(&auto, auto.with_extension("committed.json")).unwrap();
        fs::write(&auto, "{").unwrap();

        let policy = ensure_migrated().unwrap();
        assert_eq!(policy.mode, SchedulerMaxActiveMode::Auto);
        assert_eq!(policy.manual_limit, None);
        assert_eq!(policy.last_change, None);
        assert_eq!(load().unwrap(), Some(policy));
        assert_eq!(fs::read_to_string(auto).unwrap(), "{");
    }

    #[test]
    fn manual_migration_orders_parsed_timestamps_metadata_fallback_and_path_ties() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        for (project, limit, changed_at, modified_hour) in [
            ("a", 2, "2025-01-01T10:00:00+09:00", 9),
            ("b", 4, "2025-01-01T05:00:00Z", 9),
            ("c", 6, "invalid", 4),
            ("d", 7, "2025-01-01T05:00:00Z", 0),
        ] {
            let change = if project == "d" {
                json!({"changed_at": changed_at})
            } else {
                json!({
                    "changed_at": changed_at, "source": "json_operation",
                    "max_active_agents_override": limit
                })
            };
            let path = legacy(
                project,
                json!({
                    "max_active_agents": limit,
                    "max_active_agents_mode": "manual",
                    "max_active_last_change": change
                }),
            );
            let start =
                gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339("2025-01-01T00:00:00Z")
                    .unwrap()
                    .timestamp() as u64;
            fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_times(fs::FileTimes::new().set_modified(
                    SystemTime::UNIX_EPOCH + Duration::from_secs(start + modified_hour * 3600),
                ))
                .unwrap();
        }

        let policy = ensure_migrated().unwrap();
        assert_eq!(policy.mode, SchedulerMaxActiveMode::Manual);
        assert_eq!(policy.manual_limit, Some(7));
        assert_eq!(policy.last_change, None);
    }

    #[test]
    fn migrated_project_and_read_only_check_ignore_expired_settings_budget() {
        let _env = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let project =
            gwt_core::paths::gwt_projects_dir().join("a/project-state/issue-monitor.json");
        crate::save_scheduler_prefs(&project, &SchedulerPrefs::default()).unwrap();
        let prefs = crate::load_scheduler_prefs(&project).unwrap();
        let token = prefs.config_token();
        let policy = load().unwrap().unwrap();
        let before = fs::read(path()).unwrap();
        let _held = lock().unwrap();
        let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
            gwt_core::operation_deadline::now(),
        );

        migration_before_project_save(&project)
            .expect("completed migration needs no settings lock");
        assert_eq!(
            checked_update(&prefs, Some(&token), None, "read").unwrap(),
            policy
        );
        assert_eq!(fs::read(path()).unwrap(), before);
        let error = set(Some(2), SchedulerMaxActiveChangeSource::Gui, "now").unwrap_err();
        assert!(
            error.to_string().contains("settings lock deadline"),
            "{error}"
        );
    }

    #[test]
    fn established_policy_ignores_projects_and_records_explicit_shared_changes() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        migration_before_project_save(&home.path().join("custom/issue-monitor.json")).unwrap();
        assert_eq!(load().unwrap(), None);
        let first = legacy("first", json!({"max_active_agents": 2}));
        fs::create_dir_all(path().parent().unwrap()).unwrap();
        let _fault = gwt_core::test_support::ScopedEnvOverride::set(
            "GWT_TEST_FAIL_ISSUE_MONITOR_PREFS_PARENT_SYNC_ONCE",
            path(),
        );
        let fail_once = path().with_extension("parent-sync-fail-once");
        fs::write(&fail_once, "fail").unwrap();
        let error = migration_before_project_save(&first).unwrap_err();
        assert!(error.to_string().contains("parent sync failure"));
        fs::write(&fail_once, "fail").unwrap();
        let error = migration_before_project_save(&first).unwrap_err();
        assert!(error.to_string().contains("parent sync failure"));
        migration_before_project_save(&first).unwrap();
        assert_eq!(load().unwrap().unwrap().manual_limit, Some(2));
        fs::write(&first, "invalid legacy").unwrap();

        let changed = set(
            Some(4),
            SchedulerMaxActiveChangeSource::Gui,
            "verbatim timestamp",
        )
        .unwrap();
        let second = legacy("second", json!({"max_active_agents_mode": "auto"}));
        migration_before_project_save(&second).unwrap();
        assert_eq!(ensure_migrated().unwrap(), changed);
        assert_eq!(load().unwrap(), Some(changed));
        assert_eq!(
            load().unwrap().unwrap().last_change,
            Some(SchedulerMaxActiveChange {
                changed_at: "verbatim timestamp".to_string(),
                source: SchedulerMaxActiveChangeSource::Gui,
                max_active_agents_override: Some(4),
            })
        );
        let auto = set(None, SchedulerMaxActiveChangeSource::JsonOperation, "later").unwrap();
        assert_eq!(auto.mode, SchedulerMaxActiveMode::Auto);
        assert_eq!(auto.manual_limit, None);
        assert_eq!(auto.last_change.unwrap().max_active_agents_override, None);
        assert_eq!(
            set(Some(0), SchedulerMaxActiveChangeSource::Gui, "bad")
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
        fs::write(path(), "{}").unwrap();
        fs::write(last_good_path(), "{}").unwrap();
        assert_eq!(load().unwrap_err().kind(), io::ErrorKind::InvalidData);
        assert_eq!(
            ensure_migrated().unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    fn project(name: &str, enabled: bool, agents: usize) -> PathBuf {
        let mut prefs = serde_json::to_value(SchedulerPrefs::default()).unwrap();
        prefs["enabled"] = json!(enabled);
        let members: Vec<_> = (0..agents)
            .map(|index| {
                json!({
                    "agent_member_id": uuid::Uuid::new_v4().to_string(),
                    "name": format!("Agent {index}"), "created_at": "2026-10-01T00:00:00Z",
                })
            })
            .collect();
        prefs["agent_roster"] = json!({"schema_version": 1, "revision": 1, "members": members});
        legacy(name, prefs)
    }

    /// work-slots AC-005.
    #[test]
    fn the_first_number_is_what_could_run_before_and_stays() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let settled = |projects: &[(&str, bool, usize)], fixed: Option<usize>| {
            let home = tempfile::tempdir().unwrap();
            let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
            for (name, enabled, agents) in projects {
                project(name, *enabled, *agents);
            }
            if let Some(limit) = fixed {
                set(Some(limit), SchedulerMaxActiveChangeSource::Gui, "before").unwrap();
                // The version before this one kept no number of its own.
                let mut stored: serde_json::Value =
                    serde_json::from_slice(&fs::read(path()).unwrap()).unwrap();
                stored.as_object_mut().unwrap().remove("worker_count");
                fs::write(path(), stored.to_string()).unwrap();
            }
            let first = settle_worker_count().unwrap();
            project("later", true, 9);
            assert_eq!(settle_worker_count().unwrap(), first);
            assert_eq!(load().unwrap(), Some(first.clone()));
            (first.worker_count, first.lowers_when_busy())
        };
        let one = [("a", true, 4), ("off", false, 3)];
        assert_eq!(settled(&one, None), (Some(4), true));
        assert_eq!(settled(&one, Some(2)), (Some(2), false));
        assert_eq!(settled(&one, Some(8)), (Some(4), false));
        assert_eq!(
            settled(&[("a", true, 4), ("b", true, 4)], None),
            (Some(8), true)
        );
        assert_eq!(settled(&[], None), (Some(NEW_COMPUTER_WORKERS), true));
    }

    /// Several projects that use the same agents, with the ids `0..agents`;
    /// the last `places` of them were added by gwt.
    fn shared_projects(enabled: &[bool], agents: usize, places: usize) {
        for (index, enabled) in enabled.iter().enumerate() {
            let mut prefs = serde_json::to_value(SchedulerPrefs::default()).unwrap();
            prefs["enabled"] = json!(enabled);
            let members: Vec<_> = (0..agents)
                .map(|agent| {
                    json!({
                        "agent_member_id": format!("agent-{agent}"),
                        "name": format!("Agent {agent}"), "created_at": "2026-10-01T00:00:00Z",
                        "place": agent + places >= agents,
                    })
                })
                .collect();
            prefs["agent_roster"] = json!({"schema_version": 1, "revision": 1, "members": members});
            legacy(&format!("shared-{index}"), prefs);
        }
    }

    /// work-slots AC-005: an agent that every project uses is one agent.
    #[test]
    fn agents_that_projects_share_count_once() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for enabled in [vec![true; 8], vec![true, false, false], vec![true]] {
            let home = tempfile::tempdir().unwrap();
            let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
            shared_projects(&enabled, 9, 4);
            assert_eq!(settle_worker_count().unwrap().worker_count, Some(5));
        }
    }

    /// work-slots FR-007: a number that an earlier version counted once per
    /// project is put right once; a person's own number and separate lists
    /// are left alone.
    #[test]
    fn a_number_counted_per_project_is_put_right_once() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let earlier = |count: usize| {
            let mut stored: serde_json::Value =
                serde_json::from_slice(&fs::read(path()).unwrap()).unwrap();
            let stored_fields = stored.as_object_mut().unwrap();
            stored_fields.insert("worker_count".into(), json!(count));
            stored_fields.remove("shared_counted_once");
            fs::write(path(), stored.to_string()).unwrap();
        };
        let settled = || settle_worker_count().unwrap().worker_count;
        let source = SchedulerMaxActiveChangeSource::JsonOperation;
        let fresh_home = || {
            let home = tempfile::tempdir().unwrap();
            let guard = gwt_core::test_support::ScopedGwtHome::set(home.path());
            ensure_migrated().unwrap();
            (guard, home)
        };
        {
            let _home = fresh_home();
            shared_projects(&[true, false, false], 9, 4);
            set(None, source, "1").unwrap();
            earlier(40);
            let before = fs::read(path()).unwrap();
            assert_eq!(settled(), Some(5));
            let [(_, kept), _] = before_recount_paths();
            assert_eq!(fs::read(kept).unwrap(), before);
            // Once: what the person sets later stays.
            set_workers(Some(12), None, "2").unwrap();
            assert_eq!(settled(), Some(12));
        }
        {
            let _home = fresh_home();
            shared_projects(&[false, false], 9, 4);
            earlier(3);
            assert_eq!(settled(), Some(3));
            assert!(before_recount_paths()
                .iter()
                .all(|(_, kept)| !kept.exists()));
        }
        {
            let _home = fresh_home();
            shared_projects(&[true, true], 9, 4);
            set_workers(Some(12), None, "1").unwrap();
            earlier(12);
            assert_eq!(settled(), Some(12));
            // Asking for Auto afterwards keeps the number that was chosen.
            set_with_control_id(None, source, "2", "auto").unwrap();
            earlier(12);
            assert_eq!(settled(), Some(12));
        }
        {
            let _home = fresh_home();
            shared_projects(&[true, true], 9, 4);
            set(Some(20), source, "1").unwrap();
            earlier(20);
            assert_eq!(settled(), Some(20));
            set(None, source, "2").unwrap();
            earlier(20);
            assert_eq!(settled(), Some(20));
        }
        {
            let _home = fresh_home();
            project("a", true, 4);
            project("b", false, 4);
            earlier(8);
            assert_eq!(settled(), Some(8));
        }
    }

    #[test]
    fn the_first_state_before_a_recount_is_the_one_kept() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let files = before_recount_paths();
        let write = |text: &str| {
            for (file, _) in &files {
                fs::create_dir_all(file.parent().unwrap()).unwrap();
                fs::write(file, text).unwrap();
            }
        };
        write("before");
        keep_before_recount().unwrap();
        write("after");
        keep_before_recount().unwrap();
        for (_, kept) in &files {
            assert_eq!(fs::read_to_string(kept).unwrap(), "before");
        }
        // A list that cannot be read stops the recount.
        fs::remove_file(&files[1].0).unwrap();
        fs::remove_file(&files[1].1).unwrap();
        fs::create_dir(&files[1].0).unwrap();
        assert!(keep_before_recount().is_err());
    }

    #[test]
    fn a_project_that_cannot_be_read_puts_the_first_number_off() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        ensure_migrated().unwrap();
        let broken = project("a", true, 4);
        fs::write(&broken, "{").unwrap();
        assert_eq!(settle_worker_count().unwrap().worker_count, None);
        fs::remove_file(&broken).unwrap();
        project("a", true, 4);
        assert_eq!(settle_worker_count().unwrap().worker_count, Some(4));
    }

    /// work-slots FR-004 and FR-005: the number and the switch are separate,
    /// and a version that knows only the old fields reads the same choice.
    #[test]
    fn the_number_and_the_switch_change_on_their_own() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let seen = |policy: Policy| (policy.mode, policy.manual_limit, policy.worker_count);
        let (auto, manual) = (SchedulerMaxActiveMode::Auto, SchedulerMaxActiveMode::Manual);
        assert_eq!(
            seen(set_workers(Some(5), None, "1").unwrap()),
            (auto, None, Some(5))
        );
        assert_eq!(
            seen(set_workers(None, Some(false), "2").unwrap()),
            (manual, Some(5), Some(5))
        );
        assert_eq!(
            seen(set_workers(Some(3), None, "3").unwrap()),
            (manual, Some(3), Some(3))
        );
        // The older controls say the same with one field.
        let source = SchedulerMaxActiveChangeSource::JsonOperation;
        assert_eq!(seen(set(None, source, "4").unwrap()), (auto, None, Some(3)));
        assert_eq!(
            seen(set(Some(6), source, "5").unwrap()),
            (manual, Some(6), Some(6))
        );
        assert_eq!(
            set_workers(Some(0), None, "6").unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }

    #[test]
    fn replay_of_an_applied_change_preserves_a_later_machine_setting() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let source = SchedulerMaxActiveChangeSource::JsonOperation;
        set_with_control_id(Some(5), source, "same-second", "a").unwrap();
        let _fault = gwt_core::test_support::ScopedEnvOverride::set(
            "GWT_TEST_FAIL_ISSUE_MONITOR_PREFS_PARENT_SYNC_ONCE",
            path(),
        );
        let fail_once = path().with_extension("parent-sync-fail-once");
        fs::write(&fail_once, "fail").unwrap();
        let error = set_with_control_id(Some(3), source, "same-second", "b").unwrap_err();
        assert!(error.to_string().contains("parent sync failure"));
        let later = set_with_control_id(Some(5), source, "same-second", "c").unwrap();
        assert_eq!(later.manual_limit, Some(5));

        fs::write(&fail_once, "fail").unwrap();
        let error = set_with_control_id(Some(3), source, "same-second", "b").unwrap_err();
        assert!(error.to_string().contains("parent sync failure"));
        let replay = set_with_control_id(Some(3), source, "same-second", "b").unwrap();

        assert_eq!(replay, later);
        assert_eq!(load().unwrap(), Some(later));
        let error = set_with_control_id(Some(9), source, "same-second", "b").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn checked_update_rejects_stale_machine_tokens_and_accepts_latest_observation() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let prefs = SchedulerPrefs::default();
        let mut observed = prefs.clone();
        crate::scheduler::apply_machine_policy_to_prefs(&mut observed, &ensure_migrated().unwrap());
        let stale_token = observed.config_token();
        let current = set_with_control_id(
            Some(3),
            SchedulerMaxActiveChangeSource::Gui,
            "other-project",
            "other",
        )
        .unwrap();
        let change = SchedulerMaxActiveChange {
            changed_at: "requested".to_string(),
            source: SchedulerMaxActiveChangeSource::JsonOperation,
            max_active_agents_override: Some(2),
        };
        assert_eq!(
            checked_update(&prefs, Some(&stale_token), Some(&change), "request")
                .unwrap_err()
                .kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(
            checked_update(&prefs, Some(&stale_token), None, "read")
                .unwrap_err()
                .kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(load().unwrap(), Some(current.clone()));

        crate::scheduler::apply_machine_policy_to_prefs(&mut observed, &current);
        let latest_token = observed.config_token();
        let bytes = fs::read(path()).unwrap();
        assert_eq!(
            checked_update(&prefs, Some(&latest_token), None, "read").unwrap(),
            current
        );
        assert_eq!(fs::read(path()).unwrap(), bytes);
        let updated =
            checked_update(&prefs, Some(&latest_token), Some(&change), "request").unwrap();
        assert_eq!(updated.manual_limit, Some(2));
        assert_eq!(updated.last_change, Some(change.clone()));

        // Without an approval a request only does less.
        for more in [3, 7] {
            let more = SchedulerMaxActiveChange {
                max_active_agents_override: Some(more),
                ..change.clone()
            };
            assert_eq!(
                checked_update(&prefs, None, Some(&more), "more")
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::PermissionDenied
            );
        }
        assert_eq!(load().unwrap(), Some(updated));
    }

    #[test]
    fn checked_retry_validates_original_project_and_intent_without_reverting_machine() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let prefs = SchedulerPrefs::default();
        let mut observed = prefs.clone();
        let chosen = set(Some(9), SchedulerMaxActiveChangeSource::Gui, "chosen").unwrap();
        crate::scheduler::apply_machine_policy_to_prefs(&mut observed, &chosen);
        let original_token = observed.config_token();
        let change = SchedulerMaxActiveChange {
            changed_at: "first".to_string(),
            source: SchedulerMaxActiveChangeSource::JsonOperation,
            max_active_agents_override: Some(7),
        };
        let _fault = gwt_core::test_support::ScopedEnvOverride::set(
            "GWT_TEST_FAIL_ISSUE_MONITOR_PREFS_PARENT_SYNC_ONCE",
            path(),
        );
        fs::write(path().with_extension("parent-sync-fail-once"), "fail").unwrap();
        assert!(
            checked_update(&prefs, Some(&original_token), Some(&change), "a")
                .unwrap_err()
                .to_string()
                .contains("parent sync failure")
        );
        let later = set_with_control_id(Some(3), SchedulerMaxActiveChangeSource::Gui, "later", "b")
            .unwrap();
        assert_eq!(
            checked_update(&prefs, Some(&original_token), Some(&change), "a").unwrap(),
            later
        );

        let mut changed_project = prefs.clone();
        changed_project.enabled = !prefs.enabled;
        assert_eq!(
            checked_update(&changed_project, Some(&original_token), Some(&change), "a")
                .unwrap_err()
                .kind(),
            io::ErrorKind::WouldBlock
        );
        let divergent = SchedulerMaxActiveChange {
            source: SchedulerMaxActiveChangeSource::Gui,
            ..change.clone()
        };
        assert_eq!(
            checked_update(&prefs, Some(&original_token), Some(&divergent), "a")
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(
            checked_update(&prefs, Some(&original_token), None, "a")
                .unwrap_err()
                .kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(load().unwrap(), Some(later));
    }
}
