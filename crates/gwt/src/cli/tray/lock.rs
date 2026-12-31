//! SPEC #2920 FR-011 / Phase 3 — Tray single-instance lock.
//!
//! Per the SPEC #2920 Q2 + Q3 decisions, the tray-resident process is
//! scoped to **one instance per user**: Project switching happens inside
//! the browser UI via the existing Project Tabs, so the lock key drops
//! the `startup_dir` (worktree) dimension entirely and uses
//! `(gwt_home, "tray", user_id)`.
//!
//! The on-disk payload doubles as a discovery mechanism: a second `gwt`
//! launched by the same user reads the existing lock file's `url` field
//! and re-prints it on stderr so the user can just open the running tray
//! instead of seeing a hard error.
//!
//! The lock file lives under `<gwt_home>/run/tray-<user_id>.lock`. We
//! intentionally do **not** reuse the SPEC-1942 `runtime/{gui,headless}/`
//! tree because the tray kind is user-scoped, not worktree-scoped, and
//! sharing the legacy tree would invite collisions between distinct
//! workspaces.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use fs2::FileExt;
use gwt_core::timestamp::UtcTimestamp;

/// On-disk format for the tray-resident process lock file. Stored at
/// `<gwt_home>/run/tray-<user_id>.lock`. The URL is empty before the
/// embedded server has finished binding and is updated via atomic
/// rename once the bind is known so a second launch can always read a
/// valid value back.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TrayLockFile {
    pub pid: u32,
    pub url: String,
    pub started_at: UtcTimestamp,
    pub version: String,
    /// Issue #4538 AC-4: per-process bearer token for the local project-open
    /// control request. Absent in locks written by older gwt releases.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_token: Option<String>,
}

/// Resolve the canonical tray lock path for the given gwt_home + user id.
pub fn lock_path(gwt_home: &Path, user_id: &str) -> PathBuf {
    gwt_home.join("run").join(format!("tray-{user_id}.lock"))
}

/// Lock path for a force-spawned secondary instance
/// (`GWT_FORCE_NEW_INSTANCE`). PID-scoped so it never contends with — or
/// clobbers — the canonical `tray-<user>.lock` that other launches read for
/// discovery. The forced instance owns this file and removes it on drop.
pub fn forced_lock_path(gwt_home: &Path, user_id: &str, pid: u32) -> PathBuf {
    gwt_home
        .join("run")
        .join(format!("tray-{user_id}-forced-{pid}.lock"))
}

fn guard_lock_path(path: &Path) -> PathBuf {
    let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
        return path.with_extension("guard");
    };
    path.with_file_name(format!("{file_name}.guard"))
}

/// Resolve the OS-level user id used as the lock scope. Falls back to
/// the OS env vars if the `whoami` crate cannot infer the username, and
/// to a fixed sentinel as a last resort so the lock path is always
/// resolvable (preventing accidental cross-user lock sharing).
pub fn current_user_id() -> String {
    sanitize_user_id_segment(&crate::process::current_username())
}

fn sanitize_user_id_segment(value: &str) -> String {
    value
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect()
}

/// RAII guard for the tray single-instance lock. Drops the OS file lock
/// and removes the lock file when the tray-resident process exits.
#[derive(Debug)]
pub struct TrayLockHandle {
    path: PathBuf,
    file: File,
    control_token: String,
    guard_path: PathBuf,
    guard_file: File,
    /// The guard belongs to this process alone (`GWT_FORCE_NEW_INSTANCE`).
    guard_is_own: bool,
}

impl TrayLockHandle {
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Bearer token accepted by `POST /internal/projects/open`.
    pub fn control_token(&self) -> &str {
        &self.control_token
    }

    /// Update the URL stored inside the lock file once the embedded
    /// server has finished binding. Uses a single rewrite (no rename)
    /// because the file is already locked exclusively by the current
    /// process — concurrent readers would only ever be inspecting the
    /// file from a *failed* lock attempt, in which case they re-read
    /// after seeing the contention.
    pub fn set_url(&mut self, url: &str) -> io::Result<()> {
        let payload = build_lock_payload(std::process::id(), url, &self.control_token);
        self.file.set_len(0)?;
        write_lock_contents(&self.path, &mut self.file, &payload)
    }
}

impl Drop for TrayLockHandle {
    fn drop(&mut self) {
        // Best-effort removal so subsequent launches don't trip on a
        // stale file. Failure is logged but never panics during Drop.
        if let Err(error) = fs::remove_file(&self.path) {
            tracing::debug!(
                target: "gwt_tray_lock",
                path = %self.path.display(),
                error = %error,
                "failed to remove tray lock file on drop"
            );
        }
        // The guard file stays: what counts is who holds its lock. Removing it
        // after the unlock took it away from a successor that had just locked
        // it, and the next gwt then saw nobody running and started beside it.
        // A PID-scoped guard has no successor and would only pile up.
        let _ = self.guard_file.unlock();
        if self.guard_is_own {
            let _ = fs::remove_file(&self.guard_path);
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum TrayLockError {
    #[error("tray-resident gwt is already running for user {user_id} (lock: {path})\nopen the running instance at: {url}")]
    AlreadyRunning {
        user_id: String,
        path: PathBuf,
        url: String,
    },
    #[error("could not prepare tray single-instance lock at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("could not parse existing tray lock file at {path}: {source}")]
    Corrupt {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
}

/// Acquire the per-user tray lock. On success the returned
/// `TrayLockHandle` keeps the lock until it is dropped. On contention
/// the existing lock file is parsed and its URL is surfaced through
/// `TrayLockError::AlreadyRunning` so the caller can print the running
/// instance's URL on stderr and exit gracefully.
pub fn acquire(gwt_home: &Path) -> Result<TrayLockHandle, TrayLockError> {
    acquire_inner(
        gwt_home,
        crate::gui_single_instance::force_new_instance_requested(),
    )
}

/// Discover a resident without creating or acquiring its runtime ownership.
/// Only a contended existing guard proves a running owner. An unreadable
/// guard or payload stays an error so callers cannot start a competing helper.
pub fn running_instance(gwt_home: &Path) -> Result<Option<TrayLockFile>, TrayLockError> {
    let path = lock_path(gwt_home, &current_user_id());
    let guard_path = guard_lock_path(&path);
    let guard = match OpenOptions::new().read(true).write(true).open(&guard_path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(TrayLockError::Io {
                path: guard_path,
                source,
            });
        }
    };
    match guard.try_lock_exclusive() {
        Ok(()) => {
            guard.unlock().map_err(|source| TrayLockError::Io {
                path: guard_path,
                source,
            })?;
            Ok(None)
        }
        // Windows ERROR_LOCK_VIOLATION is Uncategorized, not WouldBlock.
        Err(error) if error.raw_os_error() == fs2::lock_contended_error().raw_os_error() => {
            read_lock_contents(&path).map(Some)
        }
        Err(source) => Err(TrayLockError::Io {
            path: guard_path,
            source,
        }),
    }
}

/// Names the running instance that a person has already quit. It ends within
/// seconds, but holds its locks until then.
fn closing_path(gwt_home: &Path, user_id: &str) -> PathBuf {
    gwt_home.join("run").join(format!("tray-{user_id}.closing"))
}

/// Say that this process is on its way out, so that a gwt opened now takes its
/// place instead of leaving it to an instance that is about to be gone.
pub fn mark_closing(gwt_home: &Path) {
    let path = closing_path(gwt_home, &current_user_id());
    if let Err(error) = fs::write(&path, std::process::id().to_string()) {
        tracing::warn!(target: "gwt_tray_lock", path = %path.display(), %error,
            "could not say that this gwt is closing");
    }
}

fn is_closing(gwt_home: &Path, running: &TrayLockFile) -> bool {
    fs::read_to_string(closing_path(gwt_home, &current_user_id()))
        .is_ok_and(|pid| pid.trim().parse() == Ok(running.pid))
}

/// Wait for a running instance that is quitting to be gone, at most `limit`.
/// Returns whether there was one. An instance that stays is left alone.
pub fn wait_for_closing_instance(gwt_home: &Path, limit: Duration) -> bool {
    let started = Instant::now();
    let mut waited = false;
    while started.elapsed() < limit {
        match running_instance(gwt_home) {
            Ok(Some(running)) if is_closing(gwt_home, &running) => {
                if !waited {
                    tracing::info!(target: "gwt::startup", closing_pid = running.pid,
                        "another gwt is quitting; waiting to take its place");
                }
                waited = true;
            }
            // Its record goes a moment before its lock does.
            Err(_) if waited => {}
            _ => break,
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    waited
}

/// Inner acquisition with the `GWT_FORCE_NEW_INSTANCE` decision injected so
/// the override behaviour is unit-testable without mutating process env.
///
/// When `force_new_instance` is set the override targets a PID-scoped path
/// ([`forced_lock_path`]) instead of the canonical one, so a second instance
/// always acquires a fresh lock, binds its own server port, and never touches
/// the primary instance's lock file or its advertised URL — matching the GUI
/// lock's escape-hatch semantics (SPEC #2920 parity).
fn acquire_inner(
    gwt_home: &Path,
    force_new_instance: bool,
) -> Result<TrayLockHandle, TrayLockError> {
    let user_id = current_user_id();
    let path = if force_new_instance {
        tracing::warn!(
            target: "gwt_tray_lock",
            "GWT_FORCE_NEW_INSTANCE override: using a PID-scoped tray lock so this instance coexists with the primary one"
        );
        forced_lock_path(gwt_home, &user_id, std::process::id())
    } else {
        lock_path(gwt_home, &user_id)
    };
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|source| TrayLockError::Io {
            path: path.clone(),
            source,
        })?;
    }
    let guard_path = guard_lock_path(&path);
    let guard_file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&guard_path)
        .map_err(|source| TrayLockError::Io {
            path: guard_path.clone(),
            source,
        })?;
    match lock_guard(&guard_file) {
        Ok(()) => {}
        Err(_) => {
            // Another process holds the guard lock. Read the unlocked
            // payload so the caller can guide the user even on Windows,
            // where byte-range locks block reads from the locked file.
            let existing = read_lock_contents(&path)?;
            return Err(TrayLockError::AlreadyRunning {
                user_id,
                path,
                url: existing.url,
            });
        }
    }
    if !force_new_instance {
        // A process id is used again, so an old mark must not name this one.
        let _ = fs::remove_file(closing_path(gwt_home, &user_id));
    }
    let mut file = open_private_lock_file(&path).map_err(|source| TrayLockError::Io {
        path: path.clone(),
        source,
    })?;
    let control_token = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    let payload = build_lock_payload(std::process::id(), "", &control_token);
    write_lock_contents(&path, &mut file, &payload).map_err(|source| TrayLockError::Io {
        path: path.clone(),
        source,
    })?;
    Ok(TrayLockHandle {
        path,
        file,
        control_token,
        guard_path,
        guard_file,
        guard_is_own: force_new_instance,
    })
}

/// [`running_instance`] holds the guard for an instant to see whether anyone
/// does. A starting gwt must not take that look for a running instance.
fn lock_guard(guard: &File) -> io::Result<()> {
    const ATTEMPTS: u32 = 5;
    let mut attempt = 1;
    loop {
        match guard.try_lock_exclusive() {
            Err(_) if attempt < ATTEMPTS => attempt += 1,
            result => return result,
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// The lock carries the control token, so it is readable by its owner only.
fn open_private_lock_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        options.mode(0o600);
        let file = options.open(path)?;
        // A lock left behind by an older release may be wider; narrow it
        // before the token is written.
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        Ok(file)
    }
    #[cfg(not(unix))]
    {
        options.open(path)
    }
}

fn build_lock_payload(pid: u32, url: &str, control_token: &str) -> TrayLockFile {
    TrayLockFile {
        pid,
        url: url.to_string(),
        started_at: gwt_core::timestamp::UtcTimestamp::now(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        control_token: Some(control_token.to_string()),
    }
}

fn write_lock_contents(path: &Path, file: &mut File, payload: &TrayLockFile) -> io::Result<()> {
    use std::io::Seek;
    file.seek(io::SeekFrom::Start(0))?;
    let json = serde_json::to_vec(payload).map_err(io::Error::other)?;
    file.write_all(&json)?;
    file.sync_all()?;
    tracing::debug!(
        target: "gwt_tray_lock",
        path = %path.display(),
        url = %payload.url,
        "wrote tray lock contents"
    );
    Ok(())
}

fn read_lock_contents(path: &Path) -> Result<TrayLockFile, TrayLockError> {
    let mut file = File::open(path).map_err(|source| TrayLockError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let mut buf = String::new();
    file.read_to_string(&mut buf)
        .map_err(|source| TrayLockError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    if buf.trim().is_empty() {
        // The owning process may have just created an empty placeholder
        // before writing the URL. Surface a synthetic payload so the
        // contention message stays informative.
        return Ok(TrayLockFile {
            pid: 0,
            url: String::new(),
            started_at: gwt_core::timestamp::UtcTimestamp::now(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            control_token: None,
        });
    }
    serde_json::from_str(&buf).map_err(|source| TrayLockError::Corrupt {
        path: path.to_path_buf(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn lock_path_is_user_scoped_under_gwt_home_run() {
        let gwt_home = Path::new("/tmp/gwt-home");
        assert_eq!(
            lock_path(gwt_home, "alice"),
            PathBuf::from("/tmp/gwt-home/run/tray-alice.lock")
        );
    }

    #[test]
    fn tray_lock_file_serializes_round_trip() {
        let lock = TrayLockFile {
            pid: 12345,
            url: "http://127.0.0.1:54321/".to_string(),
            started_at: UtcTimestamp::parse_from_rfc3339("2026-05-28T07:00:00Z").unwrap(),
            version: "10.0.0".to_string(),
            control_token: Some("a".repeat(64)),
        };
        let json = serde_json::to_string(&lock).expect("serialize");
        let round: TrayLockFile = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(round, lock);
    }

    #[test]
    fn current_user_id_sanitizes_non_alnum_segments() {
        // Always non-empty.
        let id = current_user_id();
        assert!(!id.is_empty());
        for ch in id.chars() {
            assert!(
                ch.is_ascii_alphanumeric() || ch == '-' || ch == '_',
                "user id segment must be filesystem-safe, got '{ch}' in '{id}'"
            );
        }
    }

    #[test]
    fn acquire_creates_lock_file_and_releases_on_drop() {
        let tmp = TempDir::new().expect("tempdir");
        let gwt_home = tmp.path();
        let handle = acquire_inner(gwt_home, false).expect("first acquire succeeds");
        assert!(handle.path().exists(), "lock file must exist after acquire");
        drop(handle);
        // Drop should remove the lock file.
        let user_id = current_user_id();
        let path = lock_path(gwt_home, &user_id);
        assert!(
            !path.exists(),
            "lock file must be removed on Drop, but still exists at {}",
            path.display()
        );
    }

    #[test]
    fn running_instance_requires_an_existing_held_guard() {
        let tmp = TempDir::new().expect("tempdir");
        assert!(running_instance(tmp.path()).unwrap().is_none());
        assert!(!tmp.path().join("run").exists());

        let mut holder = acquire_inner(tmp.path(), false).expect("acquire");
        holder.set_url("http://127.0.0.1:55555/").unwrap();
        let resident = running_instance(tmp.path()).unwrap().expect("held guard");
        assert_eq!(resident.pid, std::process::id());
        assert_eq!(
            resident.control_token.as_deref(),
            Some(holder.control_token())
        );

        fs::write(holder.path(), b"malformed").unwrap();
        assert!(running_instance(tmp.path()).is_err());
        let guard_path = holder.guard_path.clone();
        drop(holder);
        File::create(&guard_path).unwrap();
        assert!(running_instance(tmp.path()).unwrap().is_none());
        assert!(
            guard_path.exists(),
            "discovery does not remove stale ownership files"
        );
    }

    /// The outgoing gwt removed the guard its successor had just locked, and a
    /// third start then found no owner.
    #[test]
    fn an_outgoing_instance_leaves_the_guard_to_its_successor() {
        let tmp = TempDir::new().expect("tempdir");
        let outgoing = acquire_inner(tmp.path(), false).expect("outgoing");
        let guard_path = outgoing.guard_path.clone();
        // The successor opened the guard before the outgoing instance let go.
        let successor = File::options()
            .read(true)
            .write(true)
            .open(&guard_path)
            .unwrap();
        drop(outgoing);
        successor.try_lock_exclusive().expect("the guard is free");
        assert!(guard_path.exists());
        fs::write(lock_path(tmp.path(), &current_user_id()), b"{").unwrap();
        assert!(
            running_instance(tmp.path()).is_err(),
            "the successor's guard must still be seen as held"
        );
        drop(successor);

        let forced = acquire_inner(tmp.path(), true).expect("forced");
        let own_guard = forced.guard_path.clone();
        drop(forced);
        assert!(!own_guard.exists(), "a PID-scoped guard does not pile up");
    }

    #[test]
    fn a_gwt_opened_during_quit_waits_and_takes_the_place() {
        let temp = TempDir::new().unwrap();
        let home = temp.path().to_path_buf();
        let outgoing = acquire_inner(&home, false).unwrap();
        assert!(
            !wait_for_closing_instance(&home, Duration::from_secs(30)),
            "a gwt that stays is not waited for"
        );
        mark_closing(&home);
        let (waiting, waits) = std::sync::mpsc::channel();
        let successor = {
            let home = home.clone();
            std::thread::spawn(move || {
                waiting.send(()).unwrap();
                let waited = wait_for_closing_instance(&home, Duration::from_secs(30));
                (waited, acquire_inner(&home, false))
            })
        };
        waits.recv().unwrap();
        std::thread::sleep(Duration::from_millis(300));
        assert!(!successor.is_finished(), "the outgoing gwt is still there");
        drop(outgoing);
        let (waited, handle) = successor.join().unwrap();
        assert!(waited);
        let _handle = handle.expect("the opened gwt runs");
        assert!(
            !wait_for_closing_instance(&home, Duration::from_secs(30)),
            "the mark was for the one that left"
        );
    }

    #[test]
    fn a_gwt_that_never_finishes_quitting_is_waited_for_only_so_long() {
        let temp = TempDir::new().unwrap();
        let _stuck = acquire_inner(temp.path(), false).unwrap();
        mark_closing(temp.path());
        assert!(wait_for_closing_instance(
            temp.path(),
            Duration::from_millis(250)
        ));
        assert!(matches!(
            acquire_inner(temp.path(), false),
            Err(TrayLockError::AlreadyRunning { .. })
        ));
    }

    #[test]
    fn a_look_at_the_guard_does_not_refuse_a_start() {
        let tmp = TempDir::new().expect("tempdir");
        drop(acquire_inner(tmp.path(), false).expect("create the guard"));
        let guard_path = guard_lock_path(&lock_path(tmp.path(), &current_user_id()));
        let look = File::options()
            .read(true)
            .write(true)
            .open(guard_path)
            .unwrap();
        look.try_lock_exclusive().unwrap();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::yield_now();
                drop(look);
            });
            acquire_inner(tmp.path(), false).expect("the look is over in an instant");
        });
    }

    #[test]
    fn second_acquire_for_same_user_reports_already_running() {
        let tmp = TempDir::new().expect("tempdir");
        let gwt_home = tmp.path();
        let mut holder = acquire_inner(gwt_home, false).expect("first acquire succeeds");

        holder.set_url("http://127.0.0.1:55555/").expect("set url");
        let user_id = current_user_id();
        let path = lock_path(gwt_home, &user_id);

        #[cfg(windows)]
        {
            match acquire_inner(gwt_home, false)
                .expect_err("second acquire must report the running tray")
            {
                TrayLockError::AlreadyRunning { url, .. } => {
                    assert_eq!(url, "http://127.0.0.1:55555/");
                }
                other => panic!("expected AlreadyRunning, got {other:?}"),
            }
        }

        let read_back = read_lock_contents(&path).expect("read existing lock contents");
        assert_eq!(read_back.url, "http://127.0.0.1:55555/");
    }

    #[test]
    fn forced_new_instance_uses_distinct_pid_scoped_path() {
        // SPEC #2920 escape-hatch parity: GWT_FORCE_NEW_INSTANCE must let a
        // second instance start without clobbering the primary's lock. The
        // forced path is PID-scoped so it never collides with the canonical
        // `tray-<user>.lock` discovered by other launches.
        let user_id = "alice";
        let canonical = lock_path(Path::new("/tmp/gwt-home"), user_id);
        let forced = forced_lock_path(Path::new("/tmp/gwt-home"), user_id, 4242);
        assert_ne!(canonical, forced);
        assert_eq!(
            forced,
            PathBuf::from("/tmp/gwt-home/run/tray-alice-forced-4242.lock")
        );
    }

    #[test]
    fn forced_acquire_coexists_and_preserves_primary_lock() {
        // The forced acquisition must succeed even while the canonical lock
        // is held, must use a different file, and dropping it must NOT remove
        // the primary lock file (only its own PID-scoped file).
        let tmp = TempDir::new().expect("tempdir");
        let gwt_home = tmp.path();
        let primary = acquire_inner(gwt_home, false).expect("primary acquire");
        let canonical = lock_path(gwt_home, &current_user_id());
        assert_eq!(primary.path(), canonical);

        let forced = acquire_inner(gwt_home, true)
            .expect("forced acquire must succeed even with the primary lock held");
        assert_ne!(
            forced.path(),
            canonical,
            "forced instance must use a distinct lock path"
        );
        assert!(forced.path().exists(), "forced lock file must exist");
        assert!(
            canonical.exists(),
            "primary lock must remain after forced acquire"
        );

        let forced_path = forced.path().to_path_buf();
        drop(forced);
        assert!(
            canonical.exists(),
            "dropping the forced instance must not remove the primary lock file"
        );
        assert!(
            !forced_path.exists(),
            "forced instance must clean up its own PID-scoped lock file on drop"
        );
    }

    #[test]
    fn acquire_publishes_a_private_control_token_that_set_url_preserves() {
        // Issue #4538 AC-4: `gwt open <path>` authenticates with a one-time
        // per-process token that only this OS user can read.
        let tmp = TempDir::new().expect("tempdir");
        let mut handle = acquire_inner(tmp.path(), false).expect("acquire");
        let token = handle.control_token().to_string();
        assert_eq!(token.len(), 64, "256-bit hex token");
        assert!(token.chars().all(|ch| ch.is_ascii_hexdigit()));
        let other = acquire_inner(tmp.path(), true).expect("forced acquire");
        assert_ne!(other.control_token(), token, "tokens are per process lock");

        handle.set_url("http://127.0.0.1:54321/").expect("set_url");
        let payload: TrayLockFile =
            serde_json::from_str(&fs::read_to_string(handle.path()).expect("read lock"))
                .expect("payload");
        assert_eq!(payload.control_token.as_deref(), Some(token.as_str()));
        assert_eq!(payload.url, "http://127.0.0.1:54321/");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(handle.path())
                .expect("metadata")
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600, "the token file is owner-only");
        }
    }

    #[test]
    fn legacy_lock_payload_without_a_control_token_still_parses() {
        let legacy = r#"{"pid":1,"url":"http://127.0.0.1:1/","started_at":"2026-05-28T07:00:00Z","version":"9.0.0"}"#;
        let payload: TrayLockFile = serde_json::from_str(legacy).expect("legacy payload");
        assert_eq!(payload.control_token, None);
    }

    #[test]
    fn set_url_updates_lock_payload_in_place() {
        let tmp = TempDir::new().expect("tempdir");
        let gwt_home = tmp.path();
        let mut handle = acquire_inner(gwt_home, false).expect("acquire");
        handle
            .set_url("http://127.0.0.1:54321/")
            .expect("set_url succeeds");
        let contents = fs::read_to_string(handle.path()).expect("read lock file");
        let payload: TrayLockFile = serde_json::from_str(&contents).expect("payload deserializes");
        assert_eq!(payload.url, "http://127.0.0.1:54321/");
    }
}
