//! Explicit, non-destructive maintenance of abandoned machine-local stores.

use gwt_core::timestamp::UtcTimestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
    time::SystemTime,
};

/// A store unused for no longer than this is not listed
/// (the project-data-directory spec, FR-023).
const UNUSED_STORE_DAYS: i64 = 180;

type StateStamp = Option<(SystemTime, u64)>;

struct StateGuard(Vec<(PathBuf, StateStamp)>);

impl StateGuard {
    fn capture(paths: &[PathBuf]) -> io::Result<Self> {
        paths
            .iter()
            .map(|path| Ok((path.clone(), state_stamp(path)?)))
            .collect::<io::Result<Vec<_>>>()
            .map(Self)
    }

    fn is_current(&self) -> io::Result<bool> {
        for (path, stamp) in &self.0 {
            if state_stamp(path)? != *stamp {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

/// The stores that open projects and running Sessions still need, and the
/// files that tell when this list may have changed.
struct Protection {
    guard: StateGuard,
    stores: BTreeSet<String>,
}

fn state_stamp(path: &Path) -> io::Result<StateStamp> {
    match fs::metadata(path) {
        Ok(metadata) => Ok(Some((metadata.modified()?, metadata.len()))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub scanned: usize,
    pub candidates: Vec<String>,
    pub retained: BTreeMap<String, usize>,
    pub manifest_hash: String,
    pub quarantine_dir: Option<PathBuf>,
    /// A read-only inventory can finish while the fleet changes. Apply reads
    /// the protection again whenever it changed before a move.
    pub protection_changed: bool,
    #[serde(skip)]
    fingerprints: BTreeMap<String, Vec<u8>>,
}

/// A plan is read-only. Missing roots alone never authorize deleting data.
pub fn inspect(
    projects: &Path,
    protected: &BTreeSet<String>,
    now: UtcTimestamp,
) -> io::Result<Report> {
    let mut report = Report {
        scanned: 0,
        candidates: vec![],
        retained: BTreeMap::new(),
        manifest_hash: String::new(),
        quarantine_dir: None,
        protection_changed: false,
        fingerprints: BTreeMap::new(),
    };
    let mut digest = Sha256::new();
    digest.update(
        dunce::canonicalize(projects)
            .unwrap_or_else(|_| projects.to_path_buf())
            .as_os_str()
            .as_encoded_bytes(),
    );
    let mut entries = match fs::read_dir(projects) {
        Ok(entries) => entries.collect::<io::Result<Vec<_>>>()?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(report),
        Err(error) => return Err(error),
    };
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        report.scanned += 1;
        let id = entry.file_name().to_string_lossy().into_owned();
        let reason = if id.len() != 16 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            Err("unrecognized_store")
        } else if protected.contains(&id) {
            Err("open_project_or_session")
        } else {
            store_fingerprint(&entry.path(), now)
        };
        match reason {
            Ok(fingerprint) => {
                digest.update(id.as_bytes());
                digest.update(&fingerprint);
                report.fingerprints.insert(id.clone(), fingerprint);
                report.candidates.push(id);
            }
            Err(reason) => *report.retained.entry(reason.to_owned()).or_default() += 1,
        }
    }
    report.manifest_hash = hex::encode(digest.finalize());
    Ok(report)
}

/// Apply only a still-current dry-run manifest, to all its candidates or to the
/// `ids` picked from them. Moves preserve the entire store.
///
/// Agents write their Sessions all the time, so a changed ledger is no reason
/// to stop: the protected stores are read again before the next move, and one
/// that became protected meanwhile stays.
fn quarantine(
    projects: &Path,
    protect: &dyn Fn() -> io::Result<Protection>,
    now: UtcTimestamp,
    manifest: &str,
    ids: &[String],
) -> io::Result<Report> {
    let mut protection = protect()?;
    let projects = dunce::canonicalize(projects)?;
    let mut plan = inspect(&projects, &protection.stores, now)?;
    if manifest.is_empty() || plan.manifest_hash != manifest {
        return Err(io::Error::other("project quarantine plan changed or manifest_hash is missing; run workspace.project_prune with dry_run=true and review the new manifest_hash"));
    }
    if let Some(unknown) = ids.iter().find(|id| !plan.candidates.contains(id)) {
        return Err(io::Error::other(format!(
            "{unknown} is not a candidate of the reviewed plan; pick ids from its candidates"
        )));
    }
    if !ids.is_empty() {
        plan.candidates.retain(|id| ids.contains(id));
    }
    if plan.candidates.is_empty() {
        return Ok(plan);
    }
    let parent = projects
        .parent()
        .ok_or_else(|| io::Error::other("projects has no parent"))?;
    let quarantine_root = parent.join("project-quarantine");
    match fs::create_dir(&quarantine_root) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    if !fs::symlink_metadata(&quarantine_root)?.file_type().is_dir() {
        return Err(io::Error::other(
            "project-quarantine must be a real directory",
        ));
    }
    let destination = quarantine_root.join(uuid::Uuid::new_v4().to_string());
    fs::create_dir(&destination)?;
    plan.quarantine_dir = Some(destination.clone());
    // Publish recovery context before the first move, including on partial failure.
    fs::write(
        destination.join("manifest.json"),
        serde_json::to_vec_pretty(&plan)?,
    )?;
    let changed = |what: &str| {
        io::Error::other(format!("{what}; remaining stores were retained, inspect the recovery manifest in {} and rerun the dry run", destination.display()))
    };
    let mut moved = Vec::new();
    for id in &plan.candidates {
        // Both absolute targets are constructed from a validated single hash component.
        // Recheck immediately before rename; a changed writer invalidates the plan.
        let source = projects.join(id);
        let target = destination.join(id);
        if source.parent() != Some(projects.as_path())
            || target.parent() != Some(destination.as_path())
        {
            return Err(io::Error::other(
                "project quarantine target escaped its store root",
            ));
        }
        if store_fingerprint(&source, now).ok().as_ref() != plan.fingerprints.get(id) {
            return Err(changed("project stores changed during quarantine"));
        }
        if !protection.guard.is_current()? {
            protection = protect().map_err(|error| {
                changed(&format!(
                    "open projects or the Session ledger could not be read again: {error}"
                ))
            })?;
        }
        if protection.stores.contains(id) {
            *plan
                .retained
                .entry("open_project_or_session".to_owned())
                .or_default() += 1;
            continue;
        }
        fs::rename(source, target)
            .map_err(|error| changed(&format!("could not move {id}: {error}")))?;
        moved.push(id.clone());
    }
    plan.candidates = moved;
    Ok(plan)
}

/// Resolve only current/open roots. Historical endpoint paths are never rehashed here.
fn load_protection(project_root: &Path) -> io::Result<Protection> {
    // Canonical Session writes atomically replace a child in this directory;
    // session.json changes when an open project changes. Detect both during
    // inventory and immediately before each move.
    let guard = StateGuard::capture(&[
        gwt_core::paths::gwt_session_state_path(),
        gwt_core::paths::gwt_sessions_dir(),
    ])?;
    let saved = crate::persistence::load_session_state(&gwt_core::paths::gwt_session_state_path())?;
    let mut roots = saved
        .tabs
        .into_iter()
        .map(|tab| tab.project_root)
        .collect::<Vec<_>>();
    roots.extend(
        saved
            .recent_projects
            .into_iter()
            .map(|project| project.path),
    );
    roots.push(project_root.to_path_buf());
    let sessions =
        match gwt_agent::session_ledger::load_sessions(&gwt_core::paths::gwt_sessions_dir()) {
            Ok(sessions) => sessions,
            Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(error),
        };
    for session in sessions {
        if !matches!(
            session.status,
            gwt_agent::AgentStatus::Stopped | gwt_agent::AgentStatus::Interrupted
        ) {
            roots.push(session.worktree_path);
        }
    }
    roots.sort();
    roots.dedup();
    let stores = roots
        .into_iter()
        .flat_map(|root| {
            let mut hashes = vec![gwt_core::repo_hash::compute_path_hash(&root)
                .as_str()
                .to_owned()];
            if root.is_dir() {
                hashes.push(
                    gwt_core::paths::project_scope_hash(&root)
                        .as_str()
                        .to_owned(),
                );
            }
            hashes
        })
        .collect();
    Ok(Protection { guard, stores })
}

/// List the unused stores, or move the reviewed ones aside.
pub fn run(
    project_root: &Path,
    dry_run: bool,
    manifest: Option<&str>,
    ids: &[String],
) -> io::Result<Report> {
    let projects = gwt_core::paths::gwt_projects_dir();
    let now = UtcTimestamp::now();
    if dry_run {
        let protection = load_protection(project_root)?;
        let mut plan = inspect(&projects, &protection.stores, now)?;
        plan.protection_changed = !protection.guard.is_current().unwrap_or(false);
        Ok(plan)
    } else {
        quarantine(
            &projects,
            &|| load_protection(project_root),
            now,
            manifest.unwrap_or_default(),
            ids,
        )
    }
}

/// How many unused stores one answer describes.
const UNUSED_STORES_SHOWN: usize = 200;

/// The stores no project uses anymore, for a person to look through.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnusedProjects {
    pub total: usize,
    pub bytes: u64,
    /// Names exactly these stores as they are now, for [`set_aside`].
    pub manifest: String,
    /// Those unused for longest first, as many as one answer describes.
    pub projects: Vec<UnusedProject>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnusedProject {
    pub id: String,
    /// Where the project was, as a person writes it. Unknown for a store that
    /// never named it.
    pub folder: Option<String>,
    pub last_used: String,
    pub bytes: u64,
}

/// What [`run`] would offer, described. Nothing is changed.
pub fn unused_projects(project_root: &Path) -> io::Result<UnusedProjects> {
    let projects = gwt_core::paths::gwt_projects_dir();
    let protection = load_protection(project_root)?;
    let plan = inspect(&projects, &protection.stores, UtcTimestamp::now())?;
    Ok(describe(&projects, plan))
}

/// Move the stores a person picked from [`unused_projects`] aside, or all of
/// them. Nothing is deleted: they stay in the folder that is returned.
pub fn set_aside(
    project_root: &Path,
    manifest: &str,
    ids: &[String],
    all: bool,
) -> io::Result<(usize, Option<PathBuf>)> {
    if ids.is_empty() != all {
        return Err(io::Error::other("no project was picked"));
    }
    let done = run(project_root, false, Some(manifest), ids)?;
    Ok((done.candidates.len(), done.quarantine_dir))
}

fn describe(projects: &Path, plan: Report) -> UnusedProjects {
    let mut stores = plan
        .candidates
        .into_iter()
        .map(|id| {
            let (mut newest, mut bytes) = (SystemTime::UNIX_EPOCH, 0);
            measure(&projects.join(&id), &mut newest, &mut bytes);
            (newest, bytes, id)
        })
        .collect::<Vec<_>>();
    stores.sort();
    UnusedProjects {
        total: stores.len(),
        manifest: plan.manifest_hash,
        bytes: stores.iter().map(|(_, bytes, _)| bytes).sum(),
        projects: stores
            .into_iter()
            .take(UNUSED_STORES_SHOWN)
            .map(|(newest, bytes, id)| UnusedProject {
                folder: named_folder(&projects.join(&id))
                    .map(|folder| crate::home_path::shown(&folder)),
                last_used: UtcTimestamp::from(newest).to_rfc3339_seconds(),
                bytes,
                id,
            })
            .collect(),
    }
}

/// The last change below `path` and the size of its files. A candidate holds a
/// few small files and no links ([`fingerprint_tree`]).
fn measure(path: &Path, newest: &mut SystemTime, bytes: &mut u64) {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return;
    };
    if let Ok(modified) = metadata.modified() {
        *newest = (*newest).max(modified);
    }
    if metadata.is_file() {
        *bytes += metadata.len();
    } else if metadata.is_dir() {
        for entry in fs::read_dir(path).into_iter().flatten().flatten() {
            measure(&entry.path(), newest, bytes);
        }
    }
}

/// The folder the store was for, from the records that name it.
fn named_folder(store: &Path) -> Option<PathBuf> {
    let read =
        |path: PathBuf| -> Option<Value> { serde_json::from_slice(&fs::read(path).ok()?).ok() };
    let current = ["workspace/current.json", "project-state/current.json"]
        .into_iter()
        .find_map(|name| {
            read(store.join(name))?["project_root"]
                .as_str()
                .map(PathBuf::from)
        });
    current.or_else(|| {
        fs::read_dir(store.join("runtime/daemon"))
            .ok()?
            .flatten()
            .find_map(|entry| {
                read(entry.path())?["scope"]["project_root"]
                    .as_str()
                    .map(PathBuf::from)
            })
    })
}

fn store_fingerprint(store: &Path, now: UtcTimestamp) -> Result<Vec<u8>, &'static str> {
    if store.join("pm").exists()
        || store.join("project-state/agents.json").exists()
        || store.join("project-state/pm.json").exists()
    {
        return Err("pm_store");
    }
    let mut digest = Sha256::new();
    fingerprint_tree(store, store, now, &mut digest, 0)?;
    Ok(digest.finalize().to_vec())
}

fn fingerprint_tree(
    store: &Path,
    path: &Path,
    now: UtcTimestamp,
    digest: &mut Sha256,
    depth: usize,
) -> Result<(), &'static str> {
    if depth > 4 {
        return Err("unknown_state");
    }
    let metadata = fs::symlink_metadata(path).map_err(|_| "unreadable_state")?;
    let kind = metadata.file_type();
    if kind.is_symlink() {
        return Err("linked_state");
    }
    if UtcTimestamp::from(metadata.modified().map_err(|_| "unreadable_state")?)
        > now - time::Duration::days(UNUSED_STORE_DAYS)
    {
        return Err("recent_state");
    }
    let relative = path.strip_prefix(store).map_err(|_| "unknown_state")?;
    digest.update(relative.as_os_str().as_encoded_bytes());
    if kind.is_dir() {
        if !relative.as_os_str().is_empty()
            && !["runtime", "runtime/daemon", "project-state", "workspace"]
                .iter()
                .any(|allowed| relative == Path::new(allowed))
        {
            return Err("unknown_state");
        }
        if relative == Path::new("runtime") {
            // Other runtime families can own live GUI processes without endpoints.
            if fs::read_dir(path)
                .map_err(|_| "unreadable_state")?
                .any(|entry| !entry.is_ok_and(|entry| entry.file_name() == "daemon"))
            {
                return Err("unknown_state");
            }
        }
        let mut entries = fs::read_dir(path)
            .map_err(|_| "unreadable_state")?
            .collect::<io::Result<Vec<_>>>()
            .map_err(|_| "unreadable_state")?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            fingerprint_tree(store, &entry.path(), now, digest, depth + 1)?;
        }
    } else if kind.is_file() {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("unknown_state")?;
        let known = relative == Path::new("workspace.json")
            || (relative.parent() == Some(Path::new("runtime/daemon"))
                && path
                    .extension()
                    .is_some_and(|extension| extension == "json"))
            || ((relative.parent() == Some(Path::new("project-state"))
                || relative.parent() == Some(Path::new("workspace")))
                && matches!(
                    name,
                    "current.json"
                        | "works.json"
                        | "work_items.json"
                        | "journal.jsonl"
                        | "work-events.jsonl"
                        | "work-events-closed.jsonl"
                        | "works.lock"
                        | "work_items.lock"
                ));
        if !known {
            return Err("unknown_state");
        }
        if metadata.len() > 1024 * 1024 {
            return Err("unknown_state");
        }
        let bytes = fs::read(path).map_err(|_| "unreadable_state")?;
        digest.update(&bytes);
        if path
            .extension()
            .is_some_and(|extension| extension == "lock")
            && bytes.is_empty()
        {
            return Ok(());
        }
        if path
            .extension()
            .is_some_and(|extension| extension == "json")
        {
            let value: Value = serde_json::from_slice(&bytes).map_err(|_| "malformed_state")?;
            if !value.is_object() {
                return Err("unknown_state");
            }
            if name == "workspace.json"
                && (!value["viewport"].is_object() || !value["windows"].is_array())
            {
                return Err("unknown_state");
            }
            if name == "current.json" && !value["project_root"].is_string() {
                return Err("unknown_state");
            }
            if matches!(name, "works.json" | "work_items.json") && !value["work_items"].is_array() {
                return Err("unknown_state");
            }
            if relative.starts_with("runtime/daemon") {
                let endpoint: gwt_core::daemon::DaemonEndpoint =
                    serde_json::from_value(value.clone()).map_err(|_| "malformed_state")?;
                if !endpoint.scope.project_root.is_absolute() {
                    return Err("unknown_state");
                }
                if endpoint.has_live_owner(crate::process::is_process_alive) {
                    return Err("live_daemon");
                }
            }
            if references_existing_root(&value) {
                return Err("existing_project_root");
            }
        } else if path
            .extension()
            .is_some_and(|extension| extension == "jsonl")
        {
            for line in bytes
                .split(|byte| *byte == b'\n')
                .filter(|line| !line.is_empty())
            {
                let value: Value = serde_json::from_slice(line).map_err(|_| "malformed_state")?;
                if !value.is_object() {
                    return Err("unknown_state");
                }
                if references_existing_root(&value) {
                    return Err("existing_project_root");
                }
            }
        } else {
            return Err("unknown_state");
        }
    } else {
        return Err("unknown_state");
    }
    Ok(())
}

fn references_existing_root(value: &Value) -> bool {
    match value {
        Value::Object(fields) => fields.iter().any(|(key, value)| {
            if matches!(
                key.as_str(),
                "project_root" | "worktree_path" | "working_dir" | "cwd"
            ) {
                if let Some(root) = value.as_str().filter(|root| !root.is_empty()) {
                    match fs::metadata(root) {
                        Ok(_) => return true,
                        Err(error)
                            if error.kind() == io::ErrorKind::NotFound
                                && !is_on_a_missing_drive(Path::new(root)) => {}
                        Err(_) => return true,
                    }
                }
            }
            (key == "is_pm" && value.as_bool() == Some(true)) || references_existing_root(value)
        }),
        Value::Array(values) => values.iter().any(references_existing_root),
        _ => false,
    }
}

/// Whether `path` is on a drive that is not connected now. Its folder is not
/// gone, only out of reach.
fn is_on_a_missing_drive(path: &Path) -> bool {
    // Where a system shows other drives, and how many names one takes there.
    const PLACES: [(&str, usize); 4] = [
        ("/Volumes", 1),
        ("/mnt", 1),
        ("/media", 2),
        ("/run/media", 2),
    ];
    if let Some((place, names)) = PLACES
        .into_iter()
        .find(|(place, _)| path.starts_with(place))
    {
        let Some(nearest) = path.ancestors().find(|folder| folder.is_dir()) else {
            return true;
        };
        let depth = nearest
            .strip_prefix(place)
            .map_or(0, |inside| inside.components().count());
        // A place that waits for its drive is an empty folder.
        return depth < names
            || !fs::read_dir(nearest).is_ok_and(|mut entries| entries.next().is_some());
    }
    // `D:\` on Windows. Everywhere else this is `/`.
    path.ancestors()
        .last()
        .is_some_and(|top| path.is_absolute() && !top.exists())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::BTreeSet, fs};
    use time::Duration;

    fn fixture() -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let projects = temp.path().join("projects");
        fs::create_dir(&projects).unwrap();
        (temp, projects)
    }

    fn workspace(projects: &Path, id: &str) -> PathBuf {
        let store = projects.join(id);
        fs::create_dir(&store).unwrap();
        fs::write(
            store.join("workspace.json"),
            br#"{"viewport":{},"windows":[]}"#,
        )
        .unwrap();
        store
    }

    fn unprotected() -> io::Result<Protection> {
        Ok(Protection {
            guard: StateGuard::capture(&[])?,
            stores: BTreeSet::new(),
        })
    }

    #[test]
    fn project_prune_dry_run_and_quarantine_preserve_bytes_and_require_manifest() {
        let (temp, projects) = fixture();
        let id = "0123456789abcdef";
        let store = workspace(&projects, id);
        let bytes = fs::read(store.join("workspace.json")).unwrap();
        let now = gwt_core::timestamp::UtcTimestamp::now() + Duration::days(UNUSED_STORE_DAYS + 1);
        let plan = inspect(&projects, &BTreeSet::new(), now).unwrap();
        assert_eq!(plan.candidates.len(), 1);
        assert!(store.exists());
        assert!(!temp.path().join("project-quarantine").exists());
        assert!(quarantine(&projects, &unprotected, now, "wrong", &[]).is_err());
        let result = quarantine(&projects, &unprotected, now, &plan.manifest_hash, &[]).unwrap();
        let moved = result.quarantine_dir.unwrap().join(id);
        assert!(!store.exists());
        assert_eq!(fs::read(moved.join("workspace.json")).unwrap(), bytes);
        assert!(moved.parent().unwrap().join("manifest.json").is_file());
    }

    #[test]
    fn project_prune_retains_live_pm_unknown_recent_and_referenced_stores() {
        let (_temp, projects) = fixture();
        let root = projects.parent().unwrap().join("real-project");
        fs::create_dir(&root).unwrap();
        let referenced = workspace(&projects, "0000000000000001");
        fs::create_dir(referenced.join("project-state")).unwrap();
        fs::write(
            referenced.join("project-state/current.json"),
            serde_json::to_vec(&serde_json::json!({"project_root": root})).unwrap(),
        )
        .unwrap();
        let pm = workspace(&projects, "0000000000000002");
        fs::create_dir(pm.join("pm")).unwrap();
        let unknown = workspace(&projects, "0000000000000003");
        fs::write(unknown.join("valuable-unknown-data"), b"keep").unwrap();
        let corrupt = workspace(&projects, "0000000000000004");
        fs::write(corrupt.join("workspace.json"), b"broken").unwrap();
        workspace(&projects, "0000000000000005");
        let protected = BTreeSet::from(["0000000000000005".to_owned()]);
        let plan = inspect(
            &projects,
            &protected,
            gwt_core::timestamp::UtcTimestamp::now() + Duration::days(UNUSED_STORE_DAYS + 1),
        )
        .unwrap();
        assert!(plan.candidates.is_empty(), "{plan:?}");
        let recent = inspect(
            &projects,
            &BTreeSet::new(),
            gwt_core::timestamp::UtcTimestamp::now(),
        )
        .unwrap();
        assert!(recent.candidates.is_empty());
    }

    #[test]
    fn project_prune_refuses_changed_plan_and_keeps_live_daemon_owner() {
        let (_temp, projects) = fixture();
        let store = workspace(&projects, "0123456789abcdef");
        let now = gwt_core::timestamp::UtcTimestamp::now() + Duration::days(UNUSED_STORE_DAYS + 1);
        let plan = inspect(&projects, &BTreeSet::new(), now).unwrap();
        fs::write(
            store.join("workspace.json"),
            br#"{"viewport":{},"windows":[{}]}"#,
        )
        .unwrap();
        assert!(quarantine(&projects, &unprotected, now, &plan.manifest_hash, &[]).is_err());
        let daemon = store.join("runtime/daemon");
        fs::create_dir_all(&daemon).unwrap();
        let scope = gwt_core::daemon::RuntimeScope::new(
            "repo",
            "tree",
            projects.join("missing"),
            gwt_core::daemon::RuntimeTarget::Host,
        )
        .unwrap();
        let endpoint = gwt_core::daemon::DaemonEndpoint::new(
            scope,
            std::process::id(),
            "bind".into(),
            "token".into(),
            "test".into(),
        );
        fs::write(
            daemon.join("endpoint.json"),
            serde_json::to_vec(&endpoint).unwrap(),
        )
        .unwrap();
        assert!(inspect(&projects, &BTreeSet::new(), now)
            .unwrap()
            .candidates
            .is_empty());
    }

    /// #8554: agents write their Sessions all the time. A changed ledger is
    /// read again before the next move instead of ending the whole run.
    #[test]
    fn project_prune_rereads_a_changed_ledger_and_keeps_a_store_that_became_protected() {
        let (temp, projects) = fixture();
        let opened = workspace(&projects, "0000000000000002");
        let unused = workspace(&projects, "0000000000000003");
        let now = UtcTimestamp::now() + Duration::days(UNUSED_STORE_DAYS + 1);
        let plan = inspect(&projects, &BTreeSet::new(), now).unwrap();
        let ledger = temp.path().join("sessions.json");
        fs::write(&ledger, b"0").unwrap();
        let reads = std::cell::Cell::new(0);
        let protect = || {
            let guard = StateGuard::capture(std::slice::from_ref(&ledger))?;
            reads.set(reads.get() + 1);
            // The first reader is followed by another agent's write.
            if reads.get() == 1 {
                fs::write(&ledger, b"changed")?;
            }
            Ok(Protection {
                guard,
                stores: if reads.get() == 1 {
                    BTreeSet::new()
                } else {
                    BTreeSet::from(["0000000000000002".to_owned()])
                },
            })
        };
        let result = quarantine(&projects, &protect, now, &plan.manifest_hash, &[]).unwrap();
        assert_eq!(reads.get(), 2, "an unchanged ledger is not read again");
        assert_eq!(result.candidates, ["0000000000000003"]);
        assert!(opened.is_dir());
        assert!(!unused.exists());
    }

    /// #8554 (FR-023): the user picks from the listed stores.
    #[test]
    fn project_prune_moves_only_the_picked_candidates() {
        let (_temp, projects) = fixture();
        let picked = workspace(&projects, "0000000000000001");
        let kept = workspace(&projects, "0000000000000002");
        let now = UtcTimestamp::now() + Duration::days(UNUSED_STORE_DAYS + 1);
        let plan = inspect(&projects, &BTreeSet::new(), now).unwrap();
        let apply = |ids: &[&str]| {
            let ids = ids.iter().map(|id| id.to_string()).collect::<Vec<_>>();
            quarantine(&projects, &unprotected, now, &plan.manifest_hash, &ids)
        };
        assert!(apply(&["00000000000000ff"]).is_err());
        assert!(picked.is_dir() && kept.is_dir());
        assert_eq!(
            apply(&["0000000000000001"]).unwrap().candidates,
            ["0000000000000001"]
        );
        assert!(!picked.exists());
        assert!(kept.is_dir());
    }

    /// AC-013: 181 days without use list a store, 179 days do not.
    #[test]
    fn project_prune_lists_a_store_only_after_180_days_without_use() {
        let (_temp, projects) = fixture();
        workspace(&projects, "0123456789abcdef");
        let listed = |days| {
            let now = UtcTimestamp::now() + Duration::days(days);
            inspect(&projects, &BTreeSet::new(), now)
                .unwrap()
                .candidates
                .len()
        };
        assert_eq!(listed(179), 0);
        assert_eq!(listed(181), 1);
    }

    /// project-data-directory AC-022: a person sees whose records these are.
    #[test]
    fn unused_stores_are_described_oldest_first_and_stay_as_they_are() {
        let (_temp, projects) = fixture();
        let aged = |id: &str, days: u64, files: &[(&str, &str)]| {
            let store = projects.join(id);
            let at = SystemTime::now() - std::time::Duration::from_secs(days * 86_400);
            for (file, text) in files {
                let path = store.join(file);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(&path, text).unwrap();
                let file = fs::File::options().write(true).open(&path).unwrap();
                file.set_modified(at).unwrap();
            }
        };
        aged(
            "0000000000000001",
            200,
            &[("workspace/current.json", r#"{"project_root":"/gone/shop"}"#)],
        );
        aged(
            "0000000000000002",
            400,
            &[("workspace.json", r#"{"viewport":{},"windows":[]}"#)],
        );
        // The folders themselves are new in this test, so the ages are read
        // from now on.
        let now = UtcTimestamp::now() + Duration::days(UNUSED_STORE_DAYS + 1);
        let plan = inspect(&projects, &BTreeSet::new(), now).unwrap();
        assert_eq!(plan.candidates.len(), 2);
        let manifest = plan.manifest_hash.clone();
        let described = describe(&projects, plan);
        assert_eq!(described.manifest, manifest);
        assert_eq!((described.total, described.bytes), (2, 29 + 28));
        let first = |id: &str| described.projects.iter().find(|one| one.id == id).unwrap();
        assert_eq!(
            first("0000000000000001").folder.as_deref(),
            Some("/gone/shop")
        );
        assert_eq!(first("0000000000000002").folder, None);
        assert_eq!(first("0000000000000002").bytes, 28);
        let (mut newest, mut bytes) = (SystemTime::UNIX_EPOCH, 0);
        measure(
            &projects.join("0000000000000002/workspace.json"),
            &mut newest,
            &mut bytes,
        );
        assert!(newest < SystemTime::now() - std::time::Duration::from_secs(399 * 86_400));
        assert!(projects.join("0000000000000001").is_dir());
        assert!(
            set_aside(&projects, &manifest, &[], false).is_err(),
            "an empty choice is not all of them"
        );
    }

    /// project-data-directory AC-023, repository-browser-window AC-061: only
    /// what was seen and picked moves, and all of it is still there after.
    #[test]
    #[cfg(unix)]
    fn picked_stores_move_aside_whole() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let projects = gwt_core::paths::gwt_projects_dir();
        fs::create_dir_all(&projects).unwrap();
        fs::create_dir_all(gwt_core::paths::gwt_sessions_dir()).unwrap();
        let old = SystemTime::now() - std::time::Duration::from_secs(200 * 86_400);
        for id in ["0000000000000001", "0000000000000002", "0000000000000003"] {
            let store = workspace(&projects, id);
            for path in [store.join("workspace.json"), store] {
                fs::File::open(path).unwrap().set_modified(old).unwrap();
            }
        }
        let here = home.path().join("here");
        let seen = unused_projects(&here).unwrap();
        assert_eq!(seen.total, 3);
        let one = ["0000000000000002".to_string()];
        let (moved, folder) = set_aside(&here, &seen.manifest, &one, false).unwrap();
        let folder = folder.unwrap();
        assert_eq!(moved, 1);
        assert!(folder.join("0000000000000002/workspace.json").is_file());
        assert!(!projects.join("0000000000000002").exists());

        assert!(set_aside(&here, &seen.manifest, &[], true).is_err());
        let left = unused_projects(&here).unwrap();
        assert_eq!(left.total, 2, "a listing that is out of date moves nothing");
        assert_eq!(set_aside(&here, &left.manifest, &[], true).unwrap().0, 2);
        assert_eq!(unused_projects(&here).unwrap().total, 0);
    }

    /// project-data-directory FR-023: a drive that is not connected takes no
    /// project with it.
    #[test]
    fn a_project_on_a_missing_drive_is_not_gone() {
        let root = |path: &str| references_existing_root(&serde_json::json!({"cwd": path}));
        assert!(root("/Volumes/gwt-no-such-drive/shop"));
        assert!(root("/media/someone/gwt-no-such-drive/shop"));
        assert!(!root("/gwt-no-such-folder/shop"));
    }

    #[test]
    fn project_prune_retains_nested_unknown_state() {
        let (_temp, projects) = fixture();
        let store = workspace(&projects, "0123456789abcdef");
        let now = UtcTimestamp::now() + Duration::days(UNUSED_STORE_DAYS + 1);
        let unknown = store.join("project-state/customer-data");
        fs::create_dir_all(&unknown).unwrap();
        fs::write(unknown.join("works.json"), br#"{"work_items":[]}"#).unwrap();
        assert!(inspect(&projects, &BTreeSet::new(), now)
            .unwrap()
            .candidates
            .is_empty());
    }

    #[test]
    fn project_prune_uses_session_ledger_type_checks_for_legacy_preferences() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let sessions = home.path().join(".gwt/sessions");
        fs::create_dir_all(&sessions).unwrap();
        fs::write(
            sessions.join("legacy-project.toml"),
            "last_worktree_path = 'legacy-project'\n",
        )
        .unwrap();
        assert!(run(home.path(), true, None, &[]).is_ok());
    }
}
