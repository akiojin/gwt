//! One-way cutover from the schema 5 split registry. Only this module opens
//! retired paths. Keep the committed/pending transaction IDs intact, including
//! an interrupted prior roster write; never select a generation by timestamp.
use super::*;
use crate::scheduler::durable_atomic_write as write;
use serde_json::{json, Map, Value};

const UPDATE: &str = "Agent storage requires migration. Start the updated gwt or daemon first.";
// An older gwt shows its parser's complaint, which names an unknown field but
// not its value. So the sentence for the person is the field name.
const FENCE: &[u8] = br#"{"A newer gwt has changed this data. Start the newer gwt, or follow its README to return to this version":true,"schema_version":6}"#;
const PM_FENCE: &[u8] = br#"{"settings":"A newer gwt has changed this data. Start the newer gwt, or follow its README to return to this version"}"#;

fn generation_id(key: &str, agents: &ProjectAgents) -> io::Result<String> {
    Ok(fingerprint(
        &serde_json::to_string(&(key, agents)).map_err(io::Error::other)?,
    ))
}

pub(super) fn read_standalone(key: &str, generation: &str) -> io::Result<ProjectAgents> {
    decode_standalone(key, generation, &fs::read(record_path(key))?)
}

pub(super) fn decode_standalone(
    key: &str,
    generation: &str,
    bytes: &[u8],
) -> io::Result<ProjectAgents> {
    let file: Value = serde_json::from_slice(bytes).map_err(io::Error::other)?;
    let agents: ProjectAgents =
        serde_json::from_value(file["standalone"][generation].clone()).map_err(io::Error::other)?;
    if generation_id(key, &agents)? != generation {
        return Err(invalid(
            "PM-only project generation does not match the roster",
        ));
    }
    Ok(agents)
}

/// Stage at most the committed and proposed generations. Until the roster
/// rename succeeds readers still see the old selection and assignments.
pub(super) fn stage_standalone(
    key: &str,
    mut agents: ProjectAgents,
    previous: Option<&String>,
) -> io::Result<String> {
    let file = record_path(key);
    let mut generations = Map::new();
    if let Some(id) = previous {
        let before = read_standalone(key, id)?;
        if agents.same_state(&before) {
            return Ok(id.clone());
        }
        agents.revision = before.revision.saturating_add(1);
        generations.insert(
            id.clone(),
            serde_json::to_value(before).map_err(io::Error::other)?,
        );
    }
    let id = generation_id(key, &agents)?;
    generations.insert(
        id.clone(),
        serde_json::to_value(agents).map_err(io::Error::other)?,
    );
    with_record_lock(&file, || {
        let mut state: Map<String, Value> = raw(&file)?
            .map(|s| serde_json::from_str(&s))
            .transpose()
            .map_err(io::Error::other)?
            .unwrap_or_default();
        state.insert("standalone".into(), Value::Object(generations));
        write(
            &file,
            &serde_json::to_vec_pretty(&state).map_err(io::Error::other)?,
        )
    })?;
    Ok(id)
}

fn old_core() -> PathBuf {
    path().with_file_name("agent-registry.json")
}
fn marker() -> PathBuf {
    path().with_file_name("roster.migration.json")
}
fn pending() -> PathBuf {
    marker().with_extension("pending")
}
fn rolling_back() -> PathBuf {
    marker().with_extension("rollback")
}

pub fn require_storage_ready() -> io::Result<()> {
    require_ready()
}

pub fn require_pm_storage_ready(file: &Path) -> io::Result<()> {
    if !file.ends_with("project-state/agents.json") {
        return Ok(());
    }
    if let Some(home) = file.ancestors().nth(4) {
        let machine = home.join("machine-state");
        if machine.join("roster.migration.rollback").try_exists()?
            || machine.join("roster.migration.pending").try_exists()?
            || (!machine.join("roster.migration.json").try_exists()?
                && ((!file.try_exists()? && file.with_file_name("pm.json").try_exists()?)
                    || (!machine.join("roster.json").try_exists()?
                        && machine.join("agent-registry.json").try_exists()?)))
        {
            return Err(invalid(UPDATE));
        }
    }
    Ok(())
}

pub(super) fn require_ready() -> io::Result<()> {
    if rolling_back().try_exists()?
        || pending().try_exists()?
        || (!path().try_exists()? && !marker().try_exists()? && old_core().try_exists()?)
    {
        return Err(invalid(UPDATE));
    }
    Ok(())
}

pub(super) fn require_legacy_recovery() -> io::Result<()> {
    if marker().try_exists()? || pending().try_exists()? {
        return Err(invalid(
            "Stop gwt and run agent.registry.restore_schema5 before using an older recovery tool",
        ));
    }
    Ok(())
}

/// Keep this innermost: neither PM nor registry locks may be taken inside.
pub(crate) fn with_agents_file_lock<T>(
    file: &Path,
    commit: impl FnOnce() -> io::Result<T>,
) -> io::Result<T> {
    with_record_lock(file, || {
        require_pm_storage_ready(file)?;
        commit()
    })
}

pub(super) fn with_record_lock<T>(
    file: &Path,
    commit: impl FnOnce() -> io::Result<T>,
) -> io::Result<T> {
    fs::create_dir_all(
        file.parent()
            .ok_or_else(|| invalid("Missing project directory"))?,
    )?;
    let _lock = NamedFileLock::acquire(&file.with_extension("lock"), "project Agent state")?;
    commit()
}

pub(super) fn replace_record(file: &Path, content: &[u8]) -> io::Result<()> {
    let Some(existing) = raw(file)? else {
        return write(file, content);
    };
    let mut state: Map<String, Value> =
        serde_json::from_str(&existing).map_err(io::Error::other)?;
    for field in ["schema_version", "source_key", "record", "pending"] {
        state.remove(field);
    }
    if state.is_empty() {
        return write(file, content);
    }
    state.extend(serde_json::from_slice::<Map<String, Value>>(content).map_err(io::Error::other)?);
    write(
        file,
        &serde_json::to_vec_pretty(&state).map_err(io::Error::other)?,
    )
}

#[derive(Serialize, Deserialize)]
struct Migration {
    version: u32,
    core: bool,
    projects: BTreeSet<String>,
    // Missing keys had no PM file. Rollback removes only the fence there.
    pm: BTreeMap<String, String>,
    /// Sessions of the Project Managers the older gwt starts again by itself.
    /// The newer gwt retires one when it starts another conversation.
    #[serde(default)]
    resuming_pms: BTreeSet<String>,
    /// A missing backup must never be mistaken for a mirror absent at cutover.
    mirrors: BTreeMap<String, [Option<String>; 2]>,
}

fn machine_lock() -> io::Result<NamedFileLock> {
    fs::create_dir_all(path().parent().unwrap())?;
    NamedFileLock::acquire(&marker().with_extension("lock"), "Agent storage migration")
}

fn legacy_record(key: &str) -> PathBuf {
    old_core()
        .with_file_name("agent-registry-sources")
        .join(format!("{key}.json"))
}

fn old_pm(key: &str) -> PathBuf {
    record_path(key).with_file_name("pm.json")
}
fn backup(file: &Path) -> PathBuf {
    file.with_extension("schema5-backup.json")
}

fn project_keys_with(file: fn(&str) -> PathBuf) -> io::Result<BTreeSet<String>> {
    let mut keys = BTreeSet::new();
    let dir = gwt_core::paths::gwt_projects_dir();
    if !dir.try_exists()? {
        return Ok(keys);
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let key = entry.file_name().to_string_lossy().into_owned();
        if ProjectKey::parse(&key).is_ok() && file(&key).try_exists()? {
            keys.insert(key);
        }
    }
    Ok(keys)
}

fn load_plan(file: &Path) -> io::Result<Migration> {
    let plan: Migration = serde_json::from_slice(&fs::read(file)?).map_err(io::Error::other)?;
    if plan.version != 1
        || plan
            .projects
            .iter()
            .any(|key| ProjectKey::parse(key).is_err())
        || !plan.pm.keys().all(|key| plan.projects.contains(key))
        || !plan.projects.iter().eq(plan.mirrors.keys())
    {
        return Err(invalid("Unsupported or invalid Agent migration manifest"));
    }
    Ok(plan)
}

fn write_plan(file: &Path, plan: &Migration) -> io::Result<()> {
    write(file, &serde_json::to_vec(plan).map_err(io::Error::other)?)
}

fn read_registry(file: &Path) -> io::Result<Option<Registry>> {
    let Some(bytes) = raw(file)? else {
        return Ok(None);
    };
    let schema: StorageSchema = serde_json::from_str(&bytes).map_err(io::Error::other)?;
    reject_newer_schema(schema.schema_version)?;
    let source = |key: &str| raw(&legacy_record(key));
    if schema.schema_version >= SPLIT_SCHEMA_VERSION {
        let (registry, _) = decode_split(&bytes, Mirrors::All, &source, |key| {
            legacy_record(key).with_extension("snapshots.json")
        })?;
        Ok(Some(registry))
    } else {
        decode_registry(&bytes, Mirrors::All, &source).map(Some)
    }
}

fn conversion_keys() -> io::Result<BTreeSet<String>> {
    let mut projects = project_keys_with(old_pm)?;
    if let Some(registry) = read_registry(&old_core())? {
        projects.extend(registry.sources.into_keys());
        projects.extend(registry.pm_projects.into_keys());
        projects.extend(registry.project_assignments.into_keys());
        projects.extend(registry.store.histories.into_keys());
    }
    Ok(projects)
}

fn prepare(projects: BTreeSet<String>) -> io::Result<Migration> {
    if conversion_keys()? != projects {
        return Err(invalid(
            "Agent projects changed during migration; retry startup",
        ));
    }
    let mut pm = BTreeMap::new();
    let mut resuming_pms = BTreeSet::new();
    let core = old_core().try_exists()?;
    if core {
        if path().try_exists()? {
            return Err(invalid(
                "Both an unmigrated registry and a roster exist; refusing to overwrite either",
            ));
        }
        write(&backup(&old_core()), &fs::read(old_core())?)?;
    }
    let mut saved_mirrors = BTreeMap::new();
    for key in &projects {
        if record_path(key).try_exists()? {
            return Err(invalid(format!(
                "Project {key} already has Agent state; refusing to overwrite it"
            )));
        }
        if old_pm(key).try_exists()? {
            let bytes = fs::read(old_pm(key))?;
            pm.insert(key.clone(), hex::encode(Sha256::digest(&bytes)));
            write(&backup(&old_pm(key)), &bytes)?;
            resuming_pms.extend(resuming_pm(&bytes));
        }
        let mut hashes = [None, None];
        for (index, file) in mirrors(key)?.into_iter().enumerate() {
            if let Some(bytes) = raw(&file)? {
                write(&backup(&file), bytes.as_bytes())?;
                hashes[index] = Some(fingerprint(&bytes));
            } else {
                clear_marker(&backup(&file))?;
            }
        }
        saved_mirrors.insert(key.clone(), hashes);
    }
    let plan = Migration {
        version: 1,
        core,
        projects,
        pm,
        resuming_pms,
        mirrors: saved_mirrors,
    };
    write_plan(&pending(), &plan)?;
    Ok(plan)
}

/// The registered Session, if the older gwt resumes it at its next start.
fn resuming_pm(prefs: &[u8]) -> Option<String> {
    let prefs: crate::pm_registry::PmPrefs = serde_json::from_slice(prefs).ok()?;
    let id = prefs.registration?.session_id;
    gwt_agent::validate_session_id_path_component(&id).ok()?;
    let file = gwt_core::paths::gwt_sessions_dir().join(format!("{id}.toml"));
    let session = gwt_agent::Session::load(&file).ok()?;
    session.restore_window_on_startup.then_some(id)
}

fn mirrors(key: &str) -> io::Result<[PathBuf; 2]> {
    let prefs = prefs_path(key)?;
    Ok([prefs.clone(), prefs.with_extension("committed.json")])
}

fn pm_backup(key: &str, expected: &str) -> io::Result<Vec<u8>> {
    let bytes = fs::read(backup(&old_pm(key)))?;
    if hex::encode(Sha256::digest(&bytes)) != expected {
        return Err(invalid(format!("Changed PM backup for {key}")));
    }
    Ok(bytes)
}

fn migrate_project(key: &str, plan: &Migration, registry: Option<&Registry>) -> io::Result<()> {
    let mut doc = if let Some(expected) = plan.pm.get(key) {
        let bytes = pm_backup(key, expected)?;
        serde_json::from_slice::<Map<String, Value>>(&bytes).unwrap_or_else(|_| {
            Map::from_iter([(
                "pm_review".into(),
                json!({"reason":"Unreadable PM registration","quarantine":"pm.schema5-backup.json"}),
            )])
        })
    } else {
        Map::new()
    };
    let prefs = serde_json::from_value::<crate::pm_registry::PmPrefs>(Value::Object(doc.clone()));
    let registration = prefs.as_ref().ok().and_then(|p| p.registration.as_ref());
    let assignments = registry
        .and_then(|r| r.project_assignments.get(key))
        .cloned()
        .unwrap_or_default();
    let project = registry
        .and_then(|r| r.pm_projects.get(key))
        .cloned()
        .unwrap_or_default();
    let view = serde_json::from_value(serde_json::to_value(project).map_err(io::Error::other)?)
        .map_err(io::Error::other)?;
    let sessions = registration.and_then(|pm| {
        gwt_agent::validate_session_id_path_component(&pm.session_id).ok()?;
        let path = gwt_core::paths::gwt_sessions_dir().join(format!("{}.toml", pm.session_id));
        Some((gwt_agent::Session::load(&path).ok()?, path))
    });
    let resolved = crate::agents_migration::resolve_pm(
        &gwt_core::paths::gwt_projects_dir().join(key),
        key,
        registration,
        &view,
        &assignments,
        &sessions.iter().collect::<Vec<_>>(),
        |id| registry.and_then(|r| resolve(r, key, id).ok()),
    );
    if let Some(reason) = prefs
        .as_ref()
        .err()
        .map(|e| e.to_string())
        .or_else(|| resolved.err())
    {
        if prefs.is_err() {
            doc.clear();
        }
        doc.remove("registration");
        doc.insert(
            "pm_review".into(),
            json!({
                "session_id": registration.map(|p| &p.session_id),
                "reason":reason, "quarantine":"pm.schema5-backup.json"
            }),
        );
    }
    if let Some(reason) = doc
        .get("pm_review")
        .and_then(|r| r.get("reason"))
        .and_then(Value::as_str)
    {
        let hold = crate::pm_registry::PmStartBlock::new(
            crate::pm_registry::PmStartBlockKind::RegistrationReview,
            reason,
        );
        doc.insert("start_block".into(), json!(hold));
    }
    if let Some(settings) = doc.get_mut("settings").and_then(Value::as_object_mut) {
        for field in ["auto_start", "loop_interval_secs", "launch_profile"] {
            settings.remove(field);
        }
    }
    if registry.is_some_and(|r| r.sources.contains_key(key) && r.store.split) {
        let file = legacy_record(key);
        let record = fs::read(&file)?;
        doc.extend(
            serde_json::from_slice::<Map<String, Value>>(&record).map_err(io::Error::other)?,
        );
        if let Some(history) = raw(&file.with_extension("snapshots.json"))? {
            write(&snapshots_path(key), history.as_bytes())?;
        }
    }
    write(
        &record_path(key),
        &serde_json::to_vec_pretty(&doc).map_err(io::Error::other)?,
    )
}

fn writer_guards(
    keys: &BTreeSet<String>,
) -> io::Result<(Vec<NamedFileLock>, NamedFileLock, RegistryLock)> {
    // Same order as PM authorization: PM first, registry next. Older schema 5
    // writers still use agent-registry.lock for the whole transaction.
    let mut locks = Vec::new();
    for key in keys {
        // A PM-only member may have been selected before the first launch.
        fs::create_dir_all(record_path(key).parent().expect("project state directory"))?;
        locks.push(NamedFileLock::acquire(
            &old_pm(key).with_extension("lock"),
            "migrate PM",
        )?);
    }
    let legacy =
        NamedFileLock::acquire(&old_core().with_extension("lock"), "retire Agent registry")?;
    Ok((locks, legacy, lock()?))
}

/// Publish the cutover only after every output is durable. A retry uses the
/// inputs saved before fencing old writers, never partially converted output.
pub fn migrate_to_final_storage() -> io::Result<bool> {
    if rolling_back().try_exists()? {
        return Err(invalid(
            "Finish agent.registry.restore_schema5 before starting gwt",
        ));
    }
    if marker().try_exists()? && !pending().try_exists()? {
        return Ok(false);
    }
    let _migration = machine_lock()?;
    if marker().try_exists()? {
        clear_marker(&pending())?;
        return Ok(false);
    }
    let previous = pending()
        .try_exists()?
        .then(|| load_plan(&pending()))
        .transpose()?;
    let keys = match &previous {
        Some(plan) => plan.projects.clone(),
        None => conversion_keys()?,
    };
    if !keys.is_empty() {
        crate::pm_registry::migrate_legacy_pm_settings(&gwt_core::paths::gwt_home())?;
    }
    let _writers = writer_guards(&keys)?;
    let plan = match previous {
        Some(plan) => plan,
        None => prepare(keys)?,
    };
    // Only converted installations fence retired paths. No ordinary writer
    // creates a fence, even when a project is first opened after cutover.
    if plan.core || !plan.projects.is_empty() {
        write(&old_core(), FENCE)?;
    }
    let registry = if plan.core {
        read_registry(&backup(&old_core()))?
    } else {
        None
    };
    for key in &plan.projects {
        write(&old_pm(key), PM_FENCE)?;
        migrate_project(key, &plan, registry.as_ref())?;
    }
    if let Some(mut registry) = registry {
        if registry.store.project_records
            && registry
                .pm_projects
                .values()
                .all(|pm| pm.legacy_sessions.is_empty())
            && registry
                .pm_projects
                .keys()
                .chain(registry.project_assignments.keys())
                .all(|key| registry.enrolled(key))
        {
            write(&path(), &fs::read(backup(&old_core()))?)?;
        } else {
            // A previous attempt may have published a roster whose standalone
            // generations have just been rebuilt from the original inputs.
            clear_marker(&path())?;
            registry.store.split = true;
            registry.store.project_records = true;
            move_history_to_projects(&mut registry);
            save_split(&registry)?;
        }
        decode_registry(&fs::read_to_string(path())?, Mirrors::All, &|key| {
            raw(&record_path(key))
        })?;
    }
    write_plan(&marker(), &plan)?;
    clear_marker(&pending())?;
    Ok(plan.core || !plan.projects.is_empty())
}

/// A schema 5 gwt cannot list any Agent while one saved Session names a member
/// its roster lacks. Members hired after the cutover leave with the new roster,
/// so their Sessions stay as conversations without a registered Agent.
fn release_sessions_of_later_members() -> io::Result<()> {
    let Some(registry) = read_registry(&old_core())? else {
        return Ok(());
    };
    let dir = gwt_core::paths::gwt_sessions_dir();
    if !dir.try_exists()? {
        return Ok(());
    }
    for entry in fs::read_dir(&dir)? {
        let file = entry?.path();
        if file.extension().is_none_or(|kind| kind != "toml") {
            continue;
        }
        // The older gwt leaves out a Session it cannot read, too.
        let Ok(session) = gwt_agent::Session::load(&file) else {
            continue;
        };
        let Some(member) = session.agent_member_id.as_deref() else {
            continue;
        };
        let key = session.repo_hash.clone().unwrap_or_else(|| {
            let root = session.project_state_root.as_deref();
            gwt_core::paths::project_scope_hash(root.unwrap_or(&session.worktree_path)).to_string()
        });
        if resolve(&registry, &key, member).is_err() {
            gwt_agent::session::update_session_if_changed(&dir, &session.id, |saved| {
                saved.agent_member_id = None;
                Ok(())
            })?;
        }
    }
    Ok(())
}

/// The older gwt refuses to start a Project Manager whose Session is retired,
/// and starts a new one by itself where the Session is gone.
fn resume_project_managers(sessions: &BTreeSet<String>) -> io::Result<()> {
    let dir = gwt_core::paths::gwt_sessions_dir();
    for id in sessions {
        if gwt_agent::Session::load(&dir.join(format!("{id}.toml"))).is_ok() {
            gwt_agent::persist_session_restore_window_on_startup(&dir, id, true)?;
        }
    }
    Ok(())
}

/// Restore the pre-cutover generation. The caller has stopped the desktop
/// app and daemon. Preserve the displaced generation for manual recovery.
pub fn restore_schema5() -> io::Result<RegistryStatus> {
    let _migration = machine_lock()?;
    let retry = rolling_back().try_exists()?;
    let plan = load_plan(&if retry { rolling_back() } else { marker() })?;
    if !plan.core && plan.projects.is_empty() {
        return Err(invalid("No schema 5 backup to restore"));
    }
    let inventory =
        crate::session_inventory::observe_machine_sessions(&gwt_core::paths::gwt_sessions_dir());
    if !inventory.sessions.is_empty() || !inventory.uncertainties.is_empty() {
        return Err(invalid(
            "Stop all Agents and verify that no Session is live before restoring schema 5",
        ));
    }
    let mut keys = project_keys_with(record_path)?;
    keys.extend(plan.projects.iter().cloned());
    let writers = writer_guards(&keys)?;
    if plan.core {
        read_registry(&backup(&old_core()))?.ok_or_else(|| invalid("Missing Agent backup"))?;
    }
    let archived = path().with_extension("pre-rollback.json");
    if !retry {
        if path().try_exists()? {
            write(&archived, &fs::read(path())?)?;
        } else if plan.core {
            return Err(invalid("Missing migrated roster"));
        } else {
            clear_marker(&archived)?;
        }
    }
    // On a retry the live roster may already have been removed. Derive the
    // same set of later enrollments from the saved core on every attempt.
    // PM preferences alone can create agents.json without a roster entry.
    // Only actual Issues enrollments own the corresponding mirrors.
    let mut later = keys
        .difference(&plan.projects)
        .cloned()
        .collect::<BTreeSet<_>>();
    let mut enrolled = BTreeSet::new();
    if let Some(bytes) = raw(&archived)? {
        let core: Core = serde_json::from_str(&bytes).map_err(io::Error::other)?;
        for key in core.sources.keys().chain(core.standalone.keys()) {
            ProjectKey::parse(key).map_err(|e| invalid(e.to_string()))?;
            if !plan.projects.contains(key) {
                later.insert(key.clone());
                if core.sources.contains_key(key) {
                    enrolled.insert(key.clone());
                }
            }
        }
    }
    let later_files = |key: &str| -> io::Result<Vec<PathBuf>> {
        let mut files = vec![record_path(key)];
        if enrolled.contains(key) {
            files.extend(mirrors(key)?);
        }
        Ok(files)
    };
    for key in &later {
        for file in later_files(key)? {
            if file.try_exists()? {
                write(&file.with_extension("pre-rollback.json"), &fs::read(&file)?)?;
            }
        }
    }
    for key in &plan.projects {
        for (file, expected) in mirrors(key)?.into_iter().zip(&plan.mirrors[key]) {
            if raw(&backup(&file))?.as_deref().map(fingerprint).as_ref() != expected.as_ref() {
                return Err(invalid(format!(
                    "Missing or changed mirror backup for {key}"
                )));
            }
        }
        if let Some(expected) = plan.pm.get(key) {
            pm_backup(key, expected)?;
        }
        let file = record_path(key);
        if !retry && file.try_exists()? {
            write(&file.with_extension("pre-rollback.json"), &fs::read(file)?)?;
        }
    }
    write_plan(&rolling_back(), &plan)?;
    for key in later {
        for file in later_files(&key)? {
            clear_marker(&file)?;
        }
        clear_marker(&record_unconfirmed_path(&key))?;
    }
    for key in &plan.projects {
        if let Some(expected) = plan.pm.get(key) {
            write(&old_pm(key), &pm_backup(key, expected)?)?;
        } else {
            clear_marker(&old_pm(key))?;
        }
        for file in mirrors(key)? {
            match raw(&backup(&file))? {
                Some(content) => write(&file, content.as_bytes())?,
                None => clear_marker(&file)?,
            }
        }
        clear_marker(&record_path(key))?;
        clear_marker(&record_unconfirmed_path(key))?;
    }
    if plan.core {
        write(&old_core(), &fs::read(backup(&old_core()))?)?;
    } else {
        clear_marker(&old_core())?;
    }
    clear_marker(&path())?;
    clear_marker(&marker())?;
    clear_marker(&pending())?;
    // Session locks are taken outside the registry locks. The rollback marker
    // still keeps gwt from starting, and lets a retry finish this step.
    drop(writers);
    if plan.core {
        release_sessions_of_later_members()?;
    }
    resume_project_managers(&plan.resuming_pms)?;
    clear_marker(&rolling_back())?;
    Ok(RegistryStatus {
        phase: RegistryPhase::Inactive,
        registry_revision: 0,
        projects: Vec::new(),
        assigned_members: 0,
        unknown_assignments: 0,
    })
}
