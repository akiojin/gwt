//! Which Hosts left a runtime sidecar for a Session (Issue #8121).
//!
//! Every Host that ever ran keeps its own directory under `sessions/runtime`,
//! so looking for one Session's sidecars by trying its name in each of them
//! costs one failed open per Host, for every Session asked about. The names
//! are read once per directory here, and again only when a directory changes.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, LazyLock, Mutex, PoisonError},
    time::{Duration, SystemTime},
};

/// A directory this recently changed may change again within one tick of its
/// time stamp, so its names are not kept.
const SETTLED_AFTER: Duration = Duration::from_secs(2);

/// One sidecar of a Session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeSidecar {
    /// The Host the directory is named after; `None` for any other name.
    pub host_pid: Option<u32>,
    pub path: PathBuf,
}

struct KnownNamespace {
    modified: SystemTime,
    names: Arc<HashSet<OsString>>,
}

/// The names in every Host directory, by `sessions/runtime` directory.
static KNOWN: LazyLock<Mutex<HashMap<PathBuf, HashMap<OsString, KnownNamespace>>>> =
    LazyLock::new(Default::default);

type Snapshot = Rc<HashMap<OsString, Vec<RuntimeSidecar>>>;

/// What one pass of this thread has read, by `sessions/runtime` directory.
type Pass = Rc<RefCell<HashMap<PathBuf, Snapshot>>>;

thread_local! {
    static PASS: RefCell<Option<Pass>> = const { RefCell::new(None) };
}

/// While it lives, lookups of this thread answer from one reading of the
/// directories. For a pass that only observes many Sessions; a decision to
/// start or release something asks again, see [`fresh`].
pub struct RuntimeSidecarPass(Option<Pass>);

impl RuntimeSidecarPass {
    pub fn enter() -> Self {
        Self(PASS.replace(Some(Pass::default())))
    }
}

impl Drop for RuntimeSidecarPass {
    fn drop(&mut self) {
        PASS.replace(self.0.take());
    }
}

/// Run `decide` with lookups that see what is there now, also inside a pass.
pub fn fresh<T>(decide: impl FnOnce() -> T) -> T {
    let _outside = RuntimeSidecarPass(PASS.replace(None));
    decide()
}

/// The sidecars of `session_id`, without opening any. A directory that is not
/// there holds none; one that cannot be read is an error, never "none".
pub fn runtime_sidecars(sessions_dir: &Path, session_id: &str) -> io::Result<Vec<RuntimeSidecar>> {
    let root = sessions_dir.join("runtime");
    let name = OsString::from(format!("{session_id}.json"));
    let Some(pass) = PASS.with_borrow(Clone::clone) else {
        return Ok(namespaces(&root)?
            .into_iter()
            .filter(|(_, names)| names.contains(&name))
            .map(|(namespace, _)| sidecar(&root, &namespace, &name))
            .collect());
    };
    let known = pass.borrow().get(&root).cloned();
    let snapshot = match known {
        Some(snapshot) => snapshot,
        None => {
            let mut sidecars: HashMap<OsString, Vec<RuntimeSidecar>> = HashMap::new();
            for (namespace, names) in namespaces(&root)? {
                for name in names.iter() {
                    sidecars
                        .entry(name.clone())
                        .or_default()
                        .push(sidecar(&root, &namespace, name));
                }
            }
            let snapshot = Rc::new(sidecars);
            pass.borrow_mut().insert(root, Rc::clone(&snapshot));
            snapshot
        }
    };
    Ok(snapshot.get(&name).cloned().unwrap_or_default())
}

/// The sidecars that can be found while some of the directories cannot be
/// read, and whether that is all of them. For a caller that must not take a
/// live Session for one that ended: what is found is evidence, and an
/// incomplete answer is not "none".
pub fn sidecars_found(sessions_dir: &Path, session_id: &str) -> (Vec<RuntimeSidecar>, bool) {
    if let Ok(sidecars) = runtime_sidecars(sessions_dir, session_id) {
        return (sidecars, true);
    }
    let root = sessions_dir.join("runtime");
    let name = OsString::from(format!("{session_id}.json"));
    let Ok(entries) = fs::read_dir(&root) else {
        return (Vec::new(), false);
    };
    let (mut found, mut all) = (Vec::new(), true);
    for entry in entries {
        let Ok(entry) = entry else {
            all = false;
            continue;
        };
        let candidate = sidecar(&root, &entry.file_name(), &name);
        match fs::metadata(&candidate.path) {
            Ok(_) => found.push(candidate),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) => {}
            Err(_) => all = false,
        }
    }
    (found, all)
}

fn sidecar(root: &Path, namespace: &OsString, name: &OsString) -> RuntimeSidecar {
    RuntimeSidecar {
        host_pid: namespace.to_str().and_then(|pid| pid.parse().ok()),
        path: root.join(namespace).join(name),
    }
}

/// The names in every directory under `root`. Listing them all again would
/// cost as much as the opens this replaces, so one whose modification time is
/// the known one keeps its names.
fn namespaces(root: &Path) -> io::Result<Vec<(OsString, Arc<HashSet<OsString>>)>> {
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        // Read before the names, so a change in between leaves a time the
        // next reader does not match.
        let modified = match fs::metadata(&path) {
            Ok(metadata) if metadata.is_dir() => metadata.modified()?,
            Ok(_) => continue,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        let namespace = entry.file_name();
        let known = KNOWN
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(root)
            .and_then(|known| known.get(&namespace))
            .filter(|known| known.modified == modified)
            .map(|known| Arc::clone(&known.names));
        seen.insert(namespace.clone());
        let names = match known {
            Some(names) => names,
            None => {
                let names = match fs::read_dir(&path) {
                    Ok(entries) => entries
                        .map(|entry| entry.map(|entry| entry.file_name()))
                        .collect::<io::Result<HashSet<_>>>()?,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(error),
                };
                let names = Arc::new(names);
                let settled = modified.elapsed().is_ok_and(|age| age >= SETTLED_AFTER);
                if settled {
                    KNOWN
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .entry(root.to_path_buf())
                        .or_default()
                        .insert(
                            namespace.clone(),
                            KnownNamespace {
                                modified,
                                names: Arc::clone(&names),
                            },
                        );
                }
                names
            }
        };
        found.push((namespace, names));
    }
    if let Some(known) = KNOWN
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_mut(root)
    {
        known.retain(|namespace, _| seen.contains(namespace));
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(sessions: &Path, namespace: &str, session: &str) {
        let dir = sessions.join("runtime").join(namespace);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(format!("{session}.json")), "{}").unwrap();
    }

    // Windows cannot set the time of a directory opened this way.
    #[cfg(unix)]
    fn settle(sessions: &Path, namespace: &str) {
        let dir = fs::File::open(sessions.join("runtime").join(namespace)).unwrap();
        dir.set_modified(SystemTime::now() - Duration::from_secs(60))
            .unwrap();
    }

    fn hosts(sessions: &Path, session: &str) -> Vec<Option<u32>> {
        let mut hosts: Vec<_> = runtime_sidecars(sessions, session)
            .unwrap()
            .into_iter()
            .map(|sidecar| {
                assert!(sidecar.path.is_file());
                sidecar.host_pid
            })
            .collect();
        hosts.sort();
        hosts
    }

    // Windows cannot set the time of a directory opened this way.
    #[cfg(unix)]
    #[test]
    fn a_session_is_found_under_every_host_that_ran_it() {
        let temp = tempfile::tempdir().unwrap();
        let sessions = temp.path();
        assert_eq!(hosts(sessions, "a"), []);
        write(sessions, "10", "a");
        write(sessions, "11", "a");
        write(sessions, "11", "b");
        write(sessions, "other", "b");
        fs::write(sessions.join("runtime/a.json"), "{}").unwrap();
        for namespace in ["10", "11", "other"] {
            settle(sessions, namespace);
        }
        assert_eq!(hosts(sessions, "a"), [Some(10), Some(11)]);
        assert_eq!(hosts(sessions, "b"), [None, Some(11)]);
        // Kept names are read again once the directory changes.
        write(sessions, "10", "b");
        assert_eq!(hosts(sessions, "b"), [None, Some(10), Some(11)]);
        fs::remove_file(sessions.join("runtime/11/a.json")).unwrap();
        assert_eq!(hosts(sessions, "a"), [Some(10)]);
        fs::remove_dir_all(sessions.join("runtime/10")).unwrap();
        assert_eq!(hosts(sessions, "a"), []);
    }

    #[test]
    fn a_pass_reads_once_and_a_decision_inside_it_reads_again() {
        let temp = tempfile::tempdir().unwrap();
        let sessions = temp.path();
        write(sessions, "10", "a");
        {
            let _pass = RuntimeSidecarPass::enter();
            assert_eq!(hosts(sessions, "a"), [Some(10)]);
            write(sessions, "11", "a");
            assert_eq!(hosts(sessions, "a"), [Some(10)]);
            assert_eq!(fresh(|| hosts(sessions, "a")), [Some(10), Some(11)]);
            assert_eq!(hosts(sessions, "a"), [Some(10)]);
        }
        assert_eq!(hosts(sessions, "a"), [Some(10), Some(11)]);
    }

    #[test]
    fn an_unreadable_runtime_directory_is_not_an_empty_one() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("runtime"), "").unwrap();
        assert!(runtime_sidecars(temp.path(), "a").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_directory_that_cannot_be_read_hides_no_other_sidecar() {
        let temp = tempfile::tempdir().unwrap();
        let sessions = temp.path();
        write(sessions, "10", "a");
        assert_eq!(sidecars_found(sessions, "b"), (Vec::new(), true));
        // A link to itself fails for everybody, whoever runs the test.
        let broken = sessions.join("runtime").join("11");
        std::os::unix::fs::symlink(&broken, &broken).unwrap();
        assert!(runtime_sidecars(sessions, "a").is_err());
        let (found, all) = sidecars_found(sessions, "a");
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].host_pid, all), (Some(10), false));
        assert_eq!(sidecars_found(sessions, "b"), (Vec::new(), false));
    }
}
