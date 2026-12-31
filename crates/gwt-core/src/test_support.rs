//! Test-only helpers shared across gwt crates (SPEC-3016 FR-003).
//!
//! Canonical home for process-global test machinery: [`env_lock`] serializes
//! tests that mutate environment variables, [`ScopedEnvVar`] restores an
//! environment variable when dropped, and [`ScopedGwtHome`] isolates gwt home
//! path resolution without process-wide `HOME` mutation. gwt-core unit tests
//! reach this module via `crate::test_support`; dependent crates enable the
//! `test-support` cargo feature from their dev-dependencies. gwt-only
//! machinery (the fake `gh` harness and CLI fixtures) stays in
//! `crates/gwt/src/cli/test_support.rs`.
//!
//! # Event waits (SPEC #4740)
//!
//! Prefer an existing completion/ready acknowledgement over polling or sleeps.
//! Use [`recv_event`] for a channel notification of a condition or explicit
//! synchronization point. If completion already guarantees a queued message,
//! assert with `try_recv` instead: waiting would hide a broken acknowledgement.
//! Async fixtures should await their existing channel, notification or task.
//!
//! A retained wall-clock wait must carry this marker on its line or the line
//! immediately before it: `// test-hygiene: allow-wall-clock-deadline <reason>`.
//! The nonempty reason identifies an external observation with no usable
//! event, or the real timeout contract being tested. Historical polling is
//! not a reason. Enforcement belongs to the SPEC's Phase 4 hygiene gate.
//! A hang guard detects a stuck fixture; never assert elapsed time against it.

use std::{
    cell::{Cell, RefCell},
    ffi::OsString,
    marker::PhantomData,
    path::Path,
    sync::{LockResult, Mutex, MutexGuard, OnceLock, PoisonError},
};

/// Construct a Git fixture subprocess with global and system config disabled.
pub fn fixture_git_command(repo: &Path) -> std::process::Command {
    let mut command = crate::process::hidden_command("git");
    command
        .current_dir(repo)
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env("GIT_CONFIG_NOSYSTEM", "1");
    command
}

/// A short root for socket fixtures, independent of verification's nested TMPDIR.
/// Windows fixtures retain the normal temporary directory for named pipes.
pub fn socket_tempdir() -> std::io::Result<tempfile::TempDir> {
    #[cfg(unix)]
    {
        tempfile::tempdir_in("/tmp")
    }
    #[cfg(not(unix))]
    {
        tempfile::tempdir()
    }
}

/// Validate fixture paths before either std or Tokio binds a Unix socket.
///
/// Use the macOS/BSD limit even on Linux so a regression fails on both hosts.
/// Named pipes do not have this limit. Tests probing the kernel's actual path
/// boundary bind directly with a reasoned hygiene exception.
#[track_caller]
pub fn checked_socket_path(path: &Path) -> &Path {
    #[cfg(unix)]
    assert!(
        path.as_os_str().len() <= 103,
        "socket fixture path exceeds 103 bytes ({}): {}; use test_support::socket_tempdir()",
        path.as_os_str().len(),
        path.display()
    );
    path
}

/// Receive a fixture event, with the shared hang guard for stuck producers.
///
/// The event determines success. Production deadline pins and load-mode zero
/// do not shorten this guard. `event` names the synchronization point in a
/// failure diagnostic. Sender disconnection fails immediately.
///
/// # Panics
/// Panics if every sender disconnects or the fixture exhausts the hang guard.
#[track_caller]
pub fn recv_event<T>(receiver: &std::sync::mpsc::Receiver<T>, event: &str) -> T {
    match receiver.recv_timeout(crate::deadline_budget::HANG_GUARD) {
        Ok(value) => value,
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            panic!("waiting for {event}: sender disconnected")
        }
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            panic!("waiting for {event}: fixture exceeded the hang guard")
        }
    }
}

/// Wait until `probe` holds. For state another thread or process publishes
/// without a notification a test could receive: the state decides, and the
/// shared guard only ends a fixture that never gets there.
#[track_caller]
pub fn wait_until(event: &str, mut probe: impl FnMut() -> bool) {
    let guard = hang_deadline();
    while !probe() {
        assert!(
            std::time::Instant::now() < guard,
            "waiting for {event}: fixture exceeded the hang guard"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// CPU time the calling thread has used. A budget on what a call *computes*
/// compares two of these: unlike elapsed time, it does not grow while a loaded
/// host runs something else.
#[cfg(windows)]
pub fn thread_cpu_time() -> std::time::Duration {
    use windows::Win32::{
        Foundation::FILETIME,
        System::Threading::{GetCurrentThread, GetThreadTimes},
    };
    let (mut created, mut exited, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    // SAFETY: all outputs are valid and this current-thread pseudo handle is borrowed.
    unsafe {
        GetThreadTimes(
            GetCurrentThread(),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
        .unwrap();
    }
    let ticks =
        |time: FILETIME| (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
    std::time::Duration::from_nanos((ticks(kernel) + ticks(user)) * 100)
}

/// CPU time the calling thread has used. A budget on what a call *computes*
/// compares two of these: unlike elapsed time, it does not grow while a loaded
/// host runs something else.
#[cfg(unix)]
pub fn thread_cpu_time() -> std::time::Duration {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: time is valid output storage for the calling thread's CPU clock.
    assert_eq!(
        unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut time) },
        0
    );
    std::time::Duration::new(
        u64::try_from(time.tv_sec).unwrap(),
        u32::try_from(time.tv_nsec).unwrap(),
    )
}

/// The absolute deadline for code under test that requires one while the test
/// is about something else. Reaching it means the test is wedged.
pub fn hang_deadline() -> std::time::Instant {
    std::time::Instant::now() + crate::deadline_budget::HANG_GUARD
}

#[cfg(windows)]
use std::{
    collections::HashMap,
    io::{Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::PathBuf,
    process::{Child, Stdio},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

/// Process-wide lock serializing tests that read or mutate environment
/// variables. Lock this before constructing a [`ScopedEnvVar`].
///
/// The lock is reentrant (Issue #4580): a test body may hold it and still call
/// a helper that takes it again on the same thread. `std::sync::Mutex` is not
/// reentrant, so the plain mutex this used to return deadlocked in that shape.
pub fn env_lock() -> &'static EnvLock {
    static LOCK: OnceLock<EnvLock> = OnceLock::new();
    LOCK.get_or_init(|| EnvLock {
        inner: Mutex::new(()),
    })
}

thread_local! {
    /// How many [`EnvLockGuard`]s the current thread holds. Only the
    /// outermost one owns the underlying mutex guard.
    static ENV_LOCK_DEPTH: Cell<usize> = const { Cell::new(0) };
    /// The underlying guard, parked here for the whole reentrant hold.
    static ENV_LOCK_HELD: RefCell<Option<MutexGuard<'static, ()>>> = const { RefCell::new(None) };
}

/// Reentrant counterpart of `Mutex<()>` backing [`env_lock`].
///
/// [`EnvLock::lock`] keeps the `LockResult` shape of `Mutex::lock`, so
/// `.lock().unwrap()` and `.lock().unwrap_or_else(PoisonError::into_inner)`
/// keep compiling unchanged at every call site.
pub struct EnvLock {
    inner: Mutex<()>,
}

impl EnvLock {
    /// Acquires the lock, blocking only when another *thread* holds it.
    ///
    /// Mirrors `Mutex::lock`: `Err` carries a usable guard and means a thread
    /// panicked while holding the lock. Nested acquisitions report the same
    /// poison state as the outermost one, since the mutex cannot become
    /// poisoned while this thread holds it.
    pub fn lock(&'static self) -> LockResult<EnvLockGuard> {
        let depth = ENV_LOCK_DEPTH.with(Cell::get);
        if depth == 0 {
            let guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            ENV_LOCK_HELD.with(|held| *held.borrow_mut() = Some(guard));
        }
        ENV_LOCK_DEPTH.with(|d| d.set(depth + 1));

        let guard = EnvLockGuard {
            _not_send: PhantomData,
        };
        if self.inner.is_poisoned() {
            Err(PoisonError::new(guard))
        } else {
            Ok(guard)
        }
    }

    /// Mirrors `Mutex::is_poisoned`.
    pub fn is_poisoned(&self) -> bool {
        self.inner.is_poisoned()
    }

    /// Whether the current thread holds this lock. Fixtures that write the
    /// process environment assert it instead of trusting a caller convention.
    pub fn held_by_current_thread(&self) -> bool {
        ENV_LOCK_DEPTH.with(Cell::get) > 0
    }
}

/// Guard returned by [`EnvLock::lock`]. Releasing the outermost one releases
/// the underlying mutex; inner ones only unwind the reentrancy depth.
pub struct EnvLockGuard {
    // The underlying `MutexGuard` lives in thread-local storage, so this guard
    // must not travel to another thread.
    _not_send: PhantomData<*const ()>,
}

impl Drop for EnvLockGuard {
    fn drop(&mut self) {
        let depth = ENV_LOCK_DEPTH.with(Cell::get);
        debug_assert!(depth > 0, "EnvLockGuard dropped without a matching lock()");
        ENV_LOCK_DEPTH.with(|d| d.set(depth.saturating_sub(1)));
        if depth <= 1 {
            let released = ENV_LOCK_HELD.with(|held| held.borrow_mut().take());
            drop(released);
        }
    }
}

// One lower-layer override must drive both core paths and global settings.
pub use gwt_config::home::{gwt_home_override, ScopedGwtHome};
// SPEC #4072 FR-001: pin any variable for the current thread only. Production
// code reads it through `gwt_core::env::var` / `var_os`.
pub use gwt_config::env::ScopedEnvOverride;

/// Make `link` lead to the folder `target`.
#[cfg(unix)]
pub fn link_folder(target: &Path, link: &Path) {
    std::os::unix::fs::symlink(target, link).expect("link a folder");
}

/// Make `link` lead to the folder `target`: a junction, which needs no right
/// that a test runner may lack.
#[cfg(windows)]
pub fn link_folder(target: &Path, link: &Path) {
    // `mklink` takes the `/b` of a path joined with "a/b" for a switch.
    let native = |path: &Path| path.components().collect::<std::path::PathBuf>();
    let made = crate::process::hidden_command("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(native(link))
        .arg(native(target))
        .output()
        .expect("run mklink");
    assert!(made.status.success(), "{made:?}");
}

/// Open a directory so that a test can set its times.
#[cfg(windows)]
pub fn open_directory_for_times(path: &Path) -> std::io::Result<std::fs::File> {
    use std::fs::OpenOptions;
    use std::os::windows::fs::OpenOptionsExt;

    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_READ_ATTRIBUTES: u32 = 0x0080;
    const FILE_WRITE_ATTRIBUTES: u32 = 0x0100;

    OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
}

/// Open a directory so that a test can set its times.
#[cfg(not(windows))]
pub fn open_directory_for_times(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::File::open(path)
}

/// Makes a named pipe: a file whose reader waits until somebody writes to it.
/// It stands for a disk that does not answer.
#[cfg(unix)]
pub fn make_fifo(path: &std::path::Path) {
    use std::os::unix::ffi::OsStrExt;
    let name = std::ffi::CString::new(path.as_os_str().as_bytes()).expect("a path without NUL");
    // SAFETY: `name` is a NUL-terminated path that lives through the call.
    let made = unsafe { libc::mkfifo(name.as_ptr(), 0o600) };
    assert_eq!(made, 0, "{}", std::io::Error::last_os_error());
}

/// RAII guard that sets or removes one environment variable and restores the
/// previous value on drop. Hold the [`env_lock`] mutex for the guard's whole
/// lifetime; the guard itself does not lock.
pub struct ScopedEnvVar {
    key: &'static str,
    previous: Option<OsString>,
}

impl ScopedEnvVar {
    /// Sets `key` to `value`, remembering the previous value for restore.
    pub fn set(key: &'static str, value: impl AsRef<std::ffi::OsStr>) -> Self {
        // home-seam: allow this guard saves and restores the process env itself
        let previous = std::env::var_os(key);
        std::env::set_var(key, value);
        Self { key, previous }
    }

    /// Removes `key`, remembering the previous value for restore.
    pub fn unset(key: &'static str) -> Self {
        // home-seam: allow this guard saves and restores the process env itself
        let previous = std::env::var_os(key);
        std::env::remove_var(key);
        Self { key, previous }
    }
}

impl Drop for ScopedEnvVar {
    fn drop(&mut self) {
        if let Some(previous) = self.previous.as_ref() {
            std::env::set_var(self.key, previous);
        } else {
            std::env::remove_var(self.key);
        }
    }
}

/// Materialize `contents` at `path` as an executable script (mode 0755)
/// without this process ever holding a writable descriptor to it.
///
/// Issue #3521: a test binary writes a fake `git` / `gh` and executes it while
/// sibling tests fork children of their own. A child forked while the
/// writable descriptor is still open inherits it until its own exec, and on
/// Linux `execve` of that file fails with `ETXTBSY` for as long as the
/// descriptor exists. Unique names, explicit drops, and `sync_all` do not
/// close that window; never opening the file for writing in this process
/// does. The file is therefore written by a short-lived `/bin/sh` child that
/// has exited before this call returns.
///
/// `contents` travels as one argument, so keep scripts well below the
/// platform's single-argument limit (128 KiB on Linux).
///
/// The child is given an explicit `PATH`: `chmod` is resolved through it, and
/// `PATH` is process-wide state that a *sibling* test may legitimately be
/// rewriting at the same moment (several set it to `""` to prove a lookup
/// fails). Inheriting it made this helper fail with `chmod: command not found`
/// in whichever unrelated test happened to be running then.
#[cfg(unix)]
pub fn write_executable_script(path: &Path, contents: &str) -> std::io::Result<()> {
    let output = crate::process::hidden_command("/bin/sh")
        .env("PATH", "/usr/bin:/bin")
        .args(["-c", r#"printf '%s' "$2" > "$1" && chmod 755 "$1""#, "sh"])
        .arg(path)
        .arg(contents)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .output()?;
    if output.status.success() {
        return Ok(());
    }
    Err(std::io::Error::other(format!(
        "/bin/sh could not materialize {} ({}): {}",
        path.display(),
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    )))
}

/// Write a fake program for a test, and never through a symbolic link.
///
/// Issue #8954: a test wrote its fake Python into the real home. The file there
/// was a link, so the Python of another application was overwritten. This
/// panics when `path`, with its links resolved, is outside temporary storage,
/// and replaces an existing link itself instead of the file behind it.
#[cfg(unix)]
#[track_caller]
pub fn write_fake_program(path: &Path, contents: &str) {
    let parent = path.parent().expect("fake program parent");
    gwt_config::home::assert_test_path(parent);
    std::fs::create_dir_all(parent).expect("create fake program dir");
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            panic!("replace {}: {error}", path.display())
        }
        _ => {}
    }
    write_executable_script(path, contents).expect("write fake program");
}

/// Put a fake project-index Python where the current and the older runtime of
/// this test's home look for it.
#[cfg(unix)]
#[track_caller]
pub fn write_fake_project_index_python(contents: &str) {
    let older = crate::paths::gwt_home().join("runtime/chroma-venv/bin/python3");
    for python in [older, crate::runtime::project_index_python_path()] {
        write_fake_program(&python, contents);
    }
}

/// Real executable fixture for Windows-only integration tests of the Bun
/// global Claude Code layout reported in Issue #3290.
#[cfg(windows)]
pub struct WindowsBunClaudeFixture {
    pub profile: PathBuf,
    pub bun_bin: PathBuf,
    pub bun_exe: PathBuf,
    pub placeholder: PathBuf,
    pub wrapper: PathBuf,
    pub native: PathBuf,
}

#[cfg(windows)]
impl WindowsBunClaudeFixture {
    /// Build the Unicode-profile fixture using the installed Node runtime as a
    /// real PE launcher. The copied `bun.exe` executes `cli-wrapper.cjs`, so
    /// production callers exercise resolver output through `CreateProcess`
    /// instead of stopping at plan inspection.
    pub fn create(root: &Path, version: &str) -> std::io::Result<Self> {
        let node = which::which("node.exe").map_err(|error| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("node.exe is required for the Windows Bun fixture: {error}"),
            )
        })?;
        let profile = root.join("ユーザー 太郎");
        let bun_bin = profile.join(".bun").join("bin");
        let package = profile
            .join(".bun")
            .join("install")
            .join("global")
            .join("node_modules")
            .join("@anthropic-ai")
            .join("claude-code");
        let package_bin = package.join("bin");
        let optional_package = package
            .parent()
            .expect("scoped package has a parent")
            .join("claude-code-win32-x64");
        std::fs::create_dir_all(&bun_bin)?;
        std::fs::create_dir_all(&package_bin)?;
        std::fs::create_dir_all(&optional_package)?;
        std::fs::write(
            package.join("package.json"),
            r#"{"name":"@anthropic-ai/claude-code","bin":{"claude":"bin/claude.exe"}}"#,
        )?;

        let bun_exe = bun_bin.join("bun.exe");
        std::fs::copy(&node, &bun_exe)?;
        std::fs::copy(&node, bun_bin.join("claude.exe"))?;

        let placeholder = package_bin.join("claude.exe");
        std::fs::write(
            &placeholder,
            b"echo Error: native binary not installed. Run postinstall.\r\n",
        )?;
        let wrapper = package.join("cli-wrapper.cjs");
        let output = serde_json::to_string(&format!("{version} (Claude Code)"))
            .map_err(std::io::Error::other)?;
        std::fs::write(&wrapper, format!("console.log({output});\n"))?;

        let native = optional_package.join("claude.exe");
        std::fs::copy(&node, &native)?;

        Ok(Self {
            profile,
            bun_bin,
            bun_exe,
            placeholder,
            wrapper,
            native,
        })
    }

    /// Remove both safe redirect targets, leaving only the text placeholder.
    pub fn remove_safe_targets(&self) -> std::io::Result<()> {
        std::fs::remove_file(&self.wrapper)?;
        std::fs::remove_file(&self.native)
    }
}

/// One request captured by [`WindowsNpmRegistryFixture`].
#[cfg(windows)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NpmRegistryRequest {
    pub method: String,
    pub path: String,
    pub headers: HashMap<String, String>,
}

/// Credential-free loopback npm registry for deterministic Windows agent
/// launch tests (SPEC-1921 Phase 75).
///
/// The fixture publishes minimal executable Codex and Claude packages at one
/// exact version, writes an npmrc below a Unicode `USERPROFILE`, and places a
/// failing `bunx.cmd` tripwire before the real npm toolchain on `PATH`.
#[cfg(windows)]
pub struct WindowsNpmRegistryFixture {
    pub profile: PathBuf,
    pub npmrc: PathBuf,
    pub npm_cache: PathBuf,
    pub tripwire_dir: PathBuf,
    pub bunx_marker: PathBuf,
    pub registry_url: String,
    pub exact_version: String,
    accepted_connections: Arc<AtomicUsize>,
    requests: Arc<Mutex<Vec<NpmRegistryRequest>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    address: SocketAddr,
}

#[cfg(windows)]
impl WindowsNpmRegistryFixture {
    pub fn create(root: &Path) -> std::io::Result<Self> {
        let profile = root.join("Phase 75 ユーザー");
        let npm_cache = profile.join("npm キャッシュ");
        let npmrc = profile.join(".npmrc");
        let tripwire_dir = root.join("runner tripwire");
        let bunx_marker = root.join("bunx-was-invoked.txt");
        std::fs::create_dir_all(&npm_cache)?;
        std::fs::create_dir_all(&tripwire_dir)?;

        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        let registry_url = format!("http://127.0.0.1:{}/", address.port());
        let exact_version = "75.0.0".to_string();
        std::fs::write(
            &npmrc,
            format!(
                "registry={registry_url}\ncache={}\naudit=false\nfund=false\nupdate-notifier=false\n",
                npm_cache.display()
            ),
        )?;
        std::fs::write(
            tripwire_dir.join("bunx.cmd"),
            format!(
                "@echo off\r\n>\"{}\" echo bunx invoked\r\nexit /b 97\r\n",
                bunx_marker.display()
            ),
        )?;

        let packages = Arc::new(phase75_packages(&registry_url, &exact_version)?);
        let accepted_connections = Arc::new(AtomicUsize::new(0));
        let thread_accepted_connections = Arc::clone(&accepted_connections);
        let requests = Arc::new(Mutex::new(Vec::new()));
        let thread_requests = Arc::clone(&requests);
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name("phase75-loopback-npm".to_string())
            .spawn(move || {
                while !thread_stop.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            thread_accepted_connections.fetch_add(1, Ordering::AcqRel);
                            let connection_packages = Arc::clone(&packages);
                            let connection_requests = Arc::clone(&thread_requests);
                            let _ = std::thread::Builder::new()
                                .name("phase75-loopback-npm-connection".to_string())
                                .spawn(move || {
                                    let _ = serve_npm_request(
                                        stream,
                                        &connection_packages,
                                        &connection_requests,
                                    );
                                });
                        }
                        Err(error)
                            if matches!(
                                error.kind(),
                                std::io::ErrorKind::WouldBlock
                                    | std::io::ErrorKind::Interrupted
                                    | std::io::ErrorKind::ConnectionAborted
                                    | std::io::ErrorKind::ConnectionReset
                                    | std::io::ErrorKind::TimedOut
                            ) =>
                        {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            })?;

        Ok(Self {
            profile,
            npmrc,
            npm_cache,
            tripwire_dir,
            bunx_marker,
            registry_url,
            exact_version,
            accepted_connections,
            requests,
            stop,
            thread: Some(thread),
            address,
        })
    }

    /// Environment values required by the production resolver and the npm
    /// child processes. The ambient npm credential variables are intentionally
    /// not copied into this map.
    pub fn launch_env(&self) -> HashMap<String, String> {
        let inherited_path = std::env::var_os("PATH").unwrap_or_default();
        let mut paths = vec![self.tripwire_dir.clone()];
        paths.extend(std::env::split_paths(&inherited_path));
        let path = std::env::join_paths(paths)
            .expect("Phase 75 fixture PATH entries must be representable")
            .to_string_lossy()
            .into_owned();
        HashMap::from([
            ("PATH".to_string(), path),
            (
                "USERPROFILE".to_string(),
                self.profile.to_string_lossy().into_owned(),
            ),
            (
                "HOME".to_string(),
                self.profile.to_string_lossy().into_owned(),
            ),
            (
                "NPM_CONFIG_USERCONFIG".to_string(),
                self.npmrc.to_string_lossy().into_owned(),
            ),
            ("NPM_CONFIG_REGISTRY".to_string(), self.registry_url.clone()),
            (
                "NPM_CONFIG_CACHE".to_string(),
                self.npm_cache.to_string_lossy().into_owned(),
            ),
            ("NPM_CONFIG_AUDIT".to_string(), "false".to_string()),
            ("NPM_CONFIG_FUND".to_string(), "false".to_string()),
            ("NPM_CONFIG_PROGRESS".to_string(), "false".to_string()),
            ("NPM_CONFIG_LOGLEVEL".to_string(), "verbose".to_string()),
            (
                "NPM_CONFIG_UPDATE_NOTIFIER".to_string(),
                "false".to_string(),
            ),
        ])
    }

    pub fn requests(&self) -> Vec<NpmRegistryRequest> {
        self.requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Number of sockets accepted, including clients that never completed an
    /// HTTP request header. This test-only observation distinguishes npm
    /// startup failures from request parsing stalls.
    pub fn accepted_connection_count(&self) -> usize {
        self.accepted_connections.load(Ordering::Acquire)
    }

    /// Probes the fixture's own HTTP boundary without touching package
    /// metadata or tarballs.
    pub fn probe_registry_health(&self, timeout: Duration) -> std::io::Result<()> {
        let deadline = Instant::now().checked_add(timeout).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "loopback registry healthcheck timeout exceeds the clock range",
            )
        })?;
        let remaining_timeout = || {
            let remaining = deadline
                .checked_duration_since(Instant::now())
                .filter(|remaining| *remaining >= Duration::from_millis(1))
                .ok_or_else(|| {
                    std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "loopback registry healthcheck deadline elapsed",
                    )
                })?;
            Ok::<Duration, std::io::Error>(remaining)
        };
        let normalize_timeout_error = |error: std::io::Error| {
            if matches!(
                error.kind(),
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
            ) {
                std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    format!("loopback registry healthcheck deadline elapsed: {error}"),
                )
            } else {
                error
            }
        };

        let connect_timeout = remaining_timeout()?;
        let mut stream = TcpStream::connect_timeout(&self.address, connect_timeout)
            .map_err(normalize_timeout_error)?;
        let request = format!(
            "GET /-/gwt-health HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
            self.address
        );
        let mut written = 0;
        while written < request.len() {
            let write_timeout = remaining_timeout()?;
            stream.set_write_timeout(Some(write_timeout))?;
            let count = stream
                .write(&request.as_bytes()[written..])
                .map_err(normalize_timeout_error)?;
            if count == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    "loopback registry healthcheck request write made no progress",
                ));
            }
            written += count;
        }

        let mut response = Vec::new();
        let mut buffer = [0_u8; 1024];
        loop {
            let read_timeout = remaining_timeout()?;
            stream.set_read_timeout(Some(read_timeout))?;
            let count = stream.read(&mut buffer).map_err(normalize_timeout_error)?;
            if count == 0 {
                break;
            }
            response.extend_from_slice(&buffer[..count]);
        }
        remaining_timeout()?;
        let response = String::from_utf8(response).map_err(|error| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, error.to_string())
        })?;
        if response.lines().next() == Some("HTTP/1.1 200 OK") {
            Ok(())
        } else {
            Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("loopback registry healthcheck returned an invalid response: {response:?}"),
            ))
        }
    }
}

#[cfg(windows)]
impl Drop for WindowsNpmRegistryFixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = TcpStream::connect_timeout(&self.address, Duration::from_millis(100));
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Running real `gwt.exe` instance isolated below a caller-owned Unicode
/// profile. Phase 75 uses this to prove the public `/ws` and ConPTY boundary
/// without attaching to a production or already-running gwt process.
#[cfg(windows)]
pub struct WindowsRealGwtFixture {
    child: Option<Child>,
    pub home: PathBuf,
    pub workspace: PathBuf,
    pub http_url: String,
    stdout_path: PathBuf,
    stderr_path: PathBuf,
}

#[cfg(windows)]
impl WindowsRealGwtFixture {
    pub fn start(
        root: &Path,
        gwt_bin: &Path,
        home: &Path,
        workspace: &Path,
        env: &HashMap<String, String>,
    ) -> std::io::Result<Self> {
        std::fs::create_dir_all(root)?;
        let gwt_home = home.join(".gwt");
        std::fs::create_dir_all(&gwt_home)?;
        std::fs::create_dir_all(workspace)?;
        std::fs::write(
            gwt_home.join("config.toml"),
            "[board]\noauth_redirect_port = 0\n",
        )?;
        let index_fixture = root.join("index-status.json");
        std::fs::write(
            &index_fixture,
            r#"{"state":"ready","detail":"Phase 75 Windows E2E"}"#,
        )?;
        let url_path = root.join("gwt-browser-url.txt");
        let stdout_path = root.join("gwt-stdout.log");
        let stderr_path = root.join("gwt-stderr.log");
        let stdout = std::fs::File::create(&stdout_path)?;
        let stderr = std::fs::File::create(&stderr_path)?;
        let mut command = crate::process::hidden_command(gwt_bin);
        crate::process::scrub_git_env(&mut command);
        command
            .args(["--no-tray", "--no-open", "--port", "0"])
            .current_dir(workspace)
            .envs(env)
            .env("HOME", home)
            .env("USERPROFILE", home)
            .env("XDG_CONFIG_HOME", home.join("xdg-config"))
            .env("XDG_CACHE_HOME", home.join("xdg-cache"))
            .env("XDG_DATA_HOME", home.join("xdg-data"))
            .env("XDG_STATE_HOME", home.join("xdg-state"))
            .env("CI", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GH_PROMPT_DISABLED", "1")
            .env("GWT_BROWSER_URL_FILE", &url_path)
            .env("GWT_INDEX_TEST_FIXTURE", &index_fixture)
            .env_remove("GWT_SESSION_ID")
            .env_remove("GWT_FORCE_NEW_INSTANCE")
            .stdout(Stdio::from(stdout))
            .stderr(Stdio::from(stderr));
        let child = command.spawn()?;
        Self::wait_ready(child, home, workspace, url_path, stdout_path, stderr_path)
    }

    pub fn public_ws_url(&self) -> String {
        self.http_url
            .replacen("http://", "ws://", 1)
            .trim_end_matches('/')
            .to_string()
            + "/ws"
    }

    /// The exact child owned by this fixture, for cleanup assertions.
    pub fn pid(&self) -> u32 {
        self.child.as_ref().expect("running gwt child").id()
    }

    /// Borrow the fixture-owned process handle for exact Windows birth and lineage proof.
    pub fn process_handle(&self) -> std::os::windows::io::BorrowedHandle<'_> {
        use std::os::windows::io::AsHandle;
        self.child.as_ref().expect("running gwt child").as_handle()
    }

    pub fn stderr(&self) -> String {
        std::fs::read_to_string(&self.stderr_path)
            .unwrap_or_else(|error| format!("<unreadable: {error}>"))
    }

    fn wait_ready(
        child: Child,
        home: &Path,
        workspace: &Path,
        url_path: PathBuf,
        stdout_path: PathBuf,
        stderr_path: PathBuf,
    ) -> std::io::Result<Self> {
        let mut fixture = Self {
            child: Some(child),
            home: home.to_path_buf(),
            workspace: workspace.to_path_buf(),
            http_url: String::new(),
            stdout_path,
            stderr_path,
        };
        let deadline = Instant::now() + Duration::from_secs(45);
        loop {
            if let Some(status) = fixture
                .child
                .as_mut()
                .expect("running gwt child")
                .try_wait()?
            {
                return Err(std::io::Error::other(format!(
                    "gwt exited before readiness ({status})\nstdout:\n{}\nstderr:\n{}",
                    fixture.stdout(),
                    fixture.stderr()
                )));
            }
            if let Ok(raw_url) = std::fs::read_to_string(&url_path) {
                let url = raw_url.trim();
                if !url.is_empty() && http_health_is_ready(url) {
                    fixture.http_url = url.to_string();
                    return Ok(fixture);
                }
            }
            if Instant::now() >= deadline {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    format!(
                        "gwt did not become ready\nstdout:\n{}\nstderr:\n{}",
                        fixture.stdout(),
                        fixture.stderr()
                    ),
                ));
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn stdout(&self) -> String {
        std::fs::read_to_string(&self.stdout_path)
            .unwrap_or_else(|error| format!("<unreadable: {error}>"))
    }
}

#[cfg(windows)]
impl Drop for WindowsRealGwtFixture {
    fn drop(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        if child.try_wait().ok().flatten().is_none() {
            let _ = child.kill();
        }
        let _ = child.wait();
    }
}

#[cfg(windows)]
fn http_health_is_ready(base_url: &str) -> bool {
    let Some(authority) = base_url
        .strip_prefix("http://")
        .and_then(|value| value.trim_end_matches('/').split('/').next())
    else {
        return false;
    };
    let Ok(address) = authority.parse::<SocketAddr>() else {
        return false;
    };
    let Ok(mut stream) = TcpStream::connect_timeout(&address, Duration::from_millis(500)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    if write!(
        stream,
        "GET /healthz HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n\r\n"
    )
    .is_err()
    {
        return false;
    }
    let mut response = String::new();
    stream.read_to_string(&mut response).is_ok()
        && response
            .lines()
            .next()
            .is_some_and(|line| line.contains(" 200 "))
}

#[cfg(windows)]
struct FakeNpmPackage {
    metadata: Vec<u8>,
    tarball_path: String,
    tarball: Vec<u8>,
}

#[cfg(windows)]
fn phase75_packages(
    registry_url: &str,
    version: &str,
) -> std::io::Result<HashMap<String, FakeNpmPackage>> {
    [
        ("@openai/codex", "codex"),
        ("@anthropic-ai/claude-code", "claude"),
    ]
    .into_iter()
    .map(|(package, binary)| {
        let archive_name = format!("{}-{version}.tgz", binary);
        let tarball_path = format!("/{package}/-/{archive_name}");
        let tarball_url = format!("{}{package}/-/{archive_name}", registry_url);
        let bin = serde_json::Map::from_iter([(
            binary.to_string(),
            serde_json::Value::String(format!("bin/{binary}.js")),
        )]);
        let version_metadata = serde_json::json!({
            "name": package,
            "version": version,
            "bin": bin,
            "dist": { "tarball": tarball_url }
        });
        let versions = serde_json::Map::from_iter([(version.to_string(), version_metadata)]);
        let metadata = serde_json::to_vec(&serde_json::json!({
            "name": package,
            "dist-tags": { "latest": version },
            "versions": versions
        }))
        .map_err(std::io::Error::other)?;
        let tarball = fake_npm_tarball(package, binary, version)?;
        Ok((
            package.to_string(),
            FakeNpmPackage {
                metadata,
                tarball_path,
                tarball,
            },
        ))
    })
    .collect()
}

#[cfg(windows)]
fn fake_npm_tarball(package: &str, binary: &str, version: &str) -> std::io::Result<Vec<u8>> {
    let mut compressed = Vec::new();
    let encoder = flate2::GzBuilder::new()
        .mtime(0)
        .write(&mut compressed, flate2::Compression::default());
    let mut archive = tar::Builder::new(encoder);
    let bin = serde_json::Map::from_iter([(
        binary.to_string(),
        serde_json::Value::String(format!("bin/{binary}.js")),
    )]);
    let package_json = serde_json::to_vec(&serde_json::json!({
        "name": package,
        "version": version,
        "bin": bin
    }))
    .map_err(std::io::Error::other)?;
    append_tar_bytes(&mut archive, "package/package.json", &package_json, 0o644)?;
    let script = format!(
        "#!/usr/bin/env node\n\
const fs = require('fs');\n\
const path = require('path');\n\
const childProcess = require('child_process');\n\
const version = {version:?};\n\
const packageName = {package:?};\n\
if (process.argv.includes('--version')) {{ console.log(version); process.exit(0); }}\n\
// Configuration probes do not start a Session or run its hooks.\n\
if (packageName === '@openai/codex' && process.argv.at(-2) === 'features' && process.argv.at(-1) === 'list') {{ process.exit(0); }}\n\
const capture = process.env.GWT_PHASE75_CAPTURE;\n\
if (!capture) {{ console.error('GWT_PHASE75_CAPTURE is required'); process.exit(2); }}\n\
const hookPath = packageName === '@openai/codex'\n\
  ? path.join(process.cwd(), '.codex', 'hooks.json')\n\
  : path.join(process.cwd(), '.claude', 'settings.local.json');\n\
const hookConfig = JSON.parse(fs.readFileSync(hookPath, 'utf8'));\n\
const groups = hookConfig.hooks && hookConfig.hooks.SessionStart;\n\
const hookCommand = groups && groups[0] && groups[0].hooks && groups[0].hooks[0] && groups[0].hooks[0].command;\n\
if (!hookCommand) {{ console.error('generated SessionStart hook is missing'); process.exit(3); }}\n\
const providerSessionId = process.env.GWT_PHASE75_PROVIDER_SESSION_ID || 'phase75-provider-session';\n\
const hookSpawnOptions = {{\n\
  cwd: process.cwd(),\n\
  env: process.env,\n\
  input: JSON.stringify({{ session_id: providerSessionId, cwd: process.cwd() }}),\n\
  encoding: 'utf8'\n\
}};\n\
// Issue #3966: model each provider's real hook runner, not Node's default.\n\
// Claude Code runs every hook command through a POSIX shell (Git Bash on\n\
// Windows) — running it through cmd.exe here is what let a Windows-only\n\
// PowerShell hook command pass this boundary while it was silently dead in\n\
// production. Codex keeps the native shell (Issue #3810).\n\
// Issue #5102: PATH's bash can be WSL, which drops Windows launch identity.\n\
const claudeShell = process.env.CLAUDE_CODE_GIT_BASH_PATH || path.join(process.env.ProgramFiles || 'C:/Program Files', 'Git', 'bin', 'bash.exe');\n\
const hook = packageName === '@anthropic-ai/claude-code'\n\
  ? childProcess.spawnSync(claudeShell, ['-c', hookCommand], hookSpawnOptions)\n\
  : childProcess.spawnSync(hookCommand, [], Object.assign({{ shell: true }}, hookSpawnOptions));\n\
const receipt = {{\n\
  argv: process.argv.slice(2),\n\
  package: packageName,\n\
  version,\n\
  cwd: process.cwd(),\n\
  project_root: process.env.GWT_PROJECT_ROOT,\n\
  gwt_session_id: process.env.GWT_SESSION_ID,\n\
  runtime_file: process.env.GWT_SESSION_RUNTIME_PATH ? path.basename(process.env.GWT_SESSION_RUNTIME_PATH) : null,\n\
  gwt_bin_name: process.env.GWT_BIN_PATH ? path.basename(process.env.GWT_BIN_PATH) : null,\n\
  gwt_bin_path: process.env.GWT_BIN_PATH || null,\n\
  npm_exec_identity: process.env.npm_execpath ? path.basename(process.env.npm_execpath) : null,\n\
  tty: Boolean(process.stdout.isTTY),\n\
  hook_status: hook.status,\n\
  hook_stdout_present: Boolean(hook.stdout),\n\
  hook_stderr_present: Boolean(hook.stderr),\n\
  hook_stdout: hook.stdout || null,\n\
  hook_stderr: hook.stderr || null,\n\
  hook_error: hook.error ? String(hook.error) : null,\n\
  codex_thread_id: process.env.CODEX_THREAD_ID || null,\n\
  provider_session_id: providerSessionId,\n\
  hook_forward_token_present: Boolean(process.env.GWT_HOOK_FORWARD_TOKEN)\n\
}};\n\
fs.writeFileSync(capture, JSON.stringify(receipt));\n\
if (hook.status !== 0) {{ console.error('SessionStart hook failed', hook.status); process.exit(4); }}\n\
console.log('phase75-agent-ready');\n\
const holdOpenMs = Number(process.env.GWT_PHASE75_HOLD_OPEN_MS || '0');\n\
if (Number.isFinite(holdOpenMs) && holdOpenMs > 0) {{\n\
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, holdOpenMs);\n\
}}\n"
    );
    append_tar_bytes(
        &mut archive,
        &format!("package/bin/{binary}.js"),
        script.as_bytes(),
        0o755,
    )?;
    archive.finish()?;
    archive.into_inner()?.finish()?;
    Ok(compressed)
}

#[cfg(windows)]
fn append_tar_bytes<W: Write>(
    archive: &mut tar::Builder<W>,
    path: &str,
    bytes: &[u8],
    mode: u32,
) -> std::io::Result<()> {
    let mut header = tar::Header::new_gnu();
    header.set_size(bytes.len() as u64);
    header.set_mode(mode);
    header.set_mtime(0);
    header.set_cksum();
    archive.append_data(&mut header, path, bytes)
}

#[cfg(windows)]
fn serve_npm_request(
    mut stream: TcpStream,
    packages: &HashMap<String, FakeNpmPackage>,
    requests: &Arc<Mutex<Vec<NpmRegistryRequest>>>,
) -> std::io::Result<()> {
    // The listener is nonblocking so the fixture can observe its stop flag.
    // On Windows an accepted socket can retain that mode; a read racing the
    // client's first bytes would then return WouldBlock and dropping the
    // stream surfaces as ECONNRESET in npm. Connection workers use bounded
    // blocking I/O instead.
    stream.set_nonblocking(false)?;
    // npm's HTTP agent may preconnect a socket several seconds before it
    // writes the request. A short timeout turns that valid idle connection
    // into ECONNRESET and sends npm into its long retry backoff. Keep the
    // deterministic fixture tolerant of the same connection reuse window as
    // a real registry while still bounding abandoned clients.
    stream.set_read_timeout(Some(Duration::from_secs(30)))?;
    let mut raw = Vec::new();
    let mut buffer = [0_u8; 4096];
    let mut header_complete = false;
    loop {
        let count = stream.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        raw.extend_from_slice(&buffer[..count]);
        if raw.windows(4).any(|window| window == b"\r\n\r\n") {
            header_complete = true;
            break;
        }
        if raw.len() > 64 * 1024 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "loopback npm request header exceeded 64 KiB before completion",
            ));
        }
    }
    if !header_complete {
        return Err(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "loopback npm client closed before completing its request header",
        ));
    }
    let request = String::from_utf8_lossy(&raw);
    let mut lines = request.split("\r\n");
    let mut request_line = lines.next().unwrap_or_default().split_whitespace();
    let method = request_line.next().unwrap_or_default().to_string();
    let path = request_line.next().unwrap_or_default().to_string();
    let headers = lines
        .take_while(|line| !line.is_empty())
        .filter_map(|line| line.split_once(':'))
        .map(|(key, value)| (key.trim().to_ascii_lowercase(), value.trim().to_string()))
        .collect::<HashMap<_, _>>();
    requests
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(NpmRegistryRequest {
            method,
            path: path.clone(),
            headers,
        });

    let decoded = percent_decode_registry_path(&path);
    let response = (decoded == "/-/gwt-health").then_some((
        "200 OK",
        "application/json",
        b"{\"ok\":true}".as_slice(),
    ));
    let response = response.or_else(|| {
        packages.values().find_map(|package| {
            if decoded == package.tarball_path {
                Some((
                    "200 OK",
                    "application/octet-stream",
                    package.tarball.as_slice(),
                ))
            } else {
                None
            }
        })
    });
    let response = response.or_else(|| {
        packages.iter().find_map(|(name, package)| {
            (decoded.trim_start_matches('/') == name).then_some((
                "200 OK",
                "application/json",
                package.metadata.as_slice(),
            ))
        })
    });
    let (status, content_type, body) = response.unwrap_or((
        "404 Not Found",
        "application/json",
        b"{\"error\":\"not found\"}".as_slice(),
    ));
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    stream.write_all(body)
}

#[cfg(windows)]
fn percent_decode_registry_path(path: &str) -> String {
    let path = path.split('?').next().unwrap_or(path);
    let bytes = path.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if let Some(value) = bytes
                .get(index + 1..index + 3)
                .and_then(|hex| std::str::from_utf8(hex).ok())
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
            {
                decoded.push(value);
                index += 3;
                continue;
            }
        }
        decoded.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&decoded).to_ascii_lowercase()
}

/// Summarize raw PTY output for wait-timeout diagnostics (Issue #3656 AC-1).
///
/// Terminal output is dominated by ANSI escape sequences that make Debug
/// output unreadable in CI logs. Strip CSI/OSC/escape sequences and
/// non-printing control bytes, report the total received byte count, and
/// bound the sanitized text to its newest tail so panic messages stay
/// readable while still letting host saturation be distinguished from
/// product bugs after the fact.
pub fn summarize_pty_output_for_diagnostics(bytes: &[u8]) -> String {
    const TAIL_CHARS: usize = 2_000;
    if bytes.is_empty() {
        return "no PTY output received".to_string();
    }
    let decoded = String::from_utf8_lossy(bytes);
    let mut sanitized = String::with_capacity(decoded.len());
    let mut chars = decoded.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' {
            match chars.next() {
                // CSI: parameter and intermediate bytes end at a final byte.
                Some('[') => {
                    for follower in chars.by_ref() {
                        if ('\u{40}'..='\u{7e}').contains(&follower) {
                            break;
                        }
                    }
                }
                // OSC: terminated by BEL or ST (ESC \).
                Some(']') => {
                    while let Some(follower) = chars.next() {
                        if follower == '\u{7}' {
                            break;
                        }
                        if follower == '\u{1b}' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                // nF escape (e.g. charset selection): intermediates then final.
                Some(follower) if ('\u{20}'..='\u{2f}').contains(&follower) => {
                    for next in chars.by_ref() {
                        if !('\u{20}'..='\u{2f}').contains(&next) {
                            break;
                        }
                    }
                }
                // Two-byte escape: the follower is consumed with the escape.
                Some(_) | None => {}
            }
            continue;
        }
        if ch == '\n' || ch == '\t' || !ch.is_control() {
            sanitized.push(ch);
        }
    }
    let sanitized = sanitized.trim();
    let total_chars = sanitized.chars().count();
    if total_chars <= TAIL_CHARS {
        format!(
            "{} raw bytes received; sanitized output: {sanitized:?}",
            bytes.len()
        )
    } else {
        let tail: String = sanitized.chars().skip(total_chars - TAIL_CHARS).collect();
        format!(
            "{} raw bytes received; sanitized output (last {TAIL_CHARS} of {total_chars} chars): {tail:?}",
            bytes.len()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn socket_tempdir_ignores_long_tmpdir_and_binds() {
        const CHILD: &str = "GWT_TEST_LONG_SOCKET_TMPDIR";
        if std::env::var_os(CHILD).is_some() {
            let ambient = std::env::temp_dir();
            assert!(ambient.as_os_str().len() > 103);
            let root = socket_tempdir().unwrap();
            assert!(!root.path().starts_with(ambient));
            let path = root.path().join("daemon.sock");
            let _listener =
                std::os::unix::net::UnixListener::bind(checked_socket_path(&path)).unwrap();
            return;
        }

        let ambient = tempfile::tempdir().unwrap();
        let nested = ambient.path().join("gwt-verify-".repeat(12));
        std::fs::create_dir_all(&nested).unwrap();
        let output = crate::process::hidden_command(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "test_support::tests::socket_tempdir_ignores_long_tmpdir_and_binds",
            ])
            .env("TMPDIR", &nested)
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "isolated socket fixture test failed: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[cfg(unix)]
    #[test]
    #[should_panic(expected = "socket fixture path exceeds 103 bytes")]
    fn socket_path_rejects_overlong_utf8_bytes_before_bind() {
        checked_socket_path(Path::new(&format!("/tmp/{}", "é".repeat(50))));
    }

    #[test]
    fn recv_event_observes_producer_completion() {
        let (tx, rx) = std::sync::mpsc::channel();
        let producer = std::thread::spawn(move || tx.send(String::from("ready")).unwrap());
        assert_eq!(recv_event(&rx, "producer ready"), "ready");
        producer.join().unwrap();
    }

    #[test]
    #[should_panic(expected = "waiting for producer ready: sender disconnected")]
    fn recv_event_reports_disconnected_producer() {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        drop(tx);
        recv_event(&rx, "producer ready");
    }

    #[test]
    fn wait_until_returns_once_the_probe_holds() {
        let mut probes = 0;
        wait_until("third probe", || {
            probes += 1;
            probes == 3
        });
        assert_eq!(probes, 3);
    }

    #[cfg(windows)]
    #[test]
    fn percent_decode_registry_path_handles_non_ascii_without_losing_valid_decoding() {
        assert_eq!(percent_decode_registry_path("/%€/package"), "/%€/package");
        assert_eq!(
            percent_decode_registry_path("/%40Scope%2FPackage?cache=1"),
            "/@scope/package"
        );
    }

    #[test]
    fn summarize_pty_output_for_diagnostics_strips_escape_sequences() {
        let raw =
            b"\x1b[2J\x1b[31mnpm http fetch GET 200\x1b[0m\r\n\x1b]0;title\x07next line\x1b[6n";
        let summary = summarize_pty_output_for_diagnostics(raw);
        assert!(
            summary.contains("npm http fetch GET 200"),
            "sanitized text must survive: {summary}"
        );
        assert!(
            summary.contains("next line"),
            "text after an OSC sequence must survive: {summary}"
        );
        assert!(
            !summary.contains('\u{1b}'),
            "escape bytes must be stripped: {summary:?}"
        );
        assert!(
            !summary.contains("[31m") && !summary.contains("[2J") && !summary.contains("[6n"),
            "CSI parameter/final bytes must be stripped with their sequence: {summary}"
        );
        assert!(
            !summary.contains("0;title"),
            "OSC payloads must be stripped: {summary}"
        );
        assert!(
            summary.contains(&format!("{} raw bytes", raw.len())),
            "the summary must report the total received byte count: {summary}"
        );
    }

    #[test]
    fn summarize_pty_output_for_diagnostics_bounds_long_output_to_a_tail() {
        let mut raw = vec![b'a'; 10_000];
        raw.extend_from_slice(b"phase75-tail-end");
        let summary = summarize_pty_output_for_diagnostics(&raw);
        assert!(
            summary.contains("phase75-tail-end"),
            "the newest output must stay visible in the tail: {summary}"
        );
        assert!(
            summary.len() < 4_000,
            "the summary must stay bounded, got {} chars",
            summary.len()
        );
        assert!(
            summary.contains("10016 raw bytes"),
            "the summary must report the total received byte count: {summary}"
        );
    }

    #[test]
    fn summarize_pty_output_for_diagnostics_reports_empty_input_explicitly() {
        assert_eq!(
            summarize_pty_output_for_diagnostics(b""),
            "no PTY output received"
        );
    }

    #[test]
    fn scoped_gwt_home_is_thread_local_and_restores() {
        assert!(gwt_home_override().is_none());
        let home = std::env::temp_dir().join("gwt-test-home-override");

        {
            let _guard = ScopedGwtHome::set(&home);
            assert_eq!(gwt_home_override().as_deref(), Some(home.as_path()));
            std::thread::spawn(|| {
                assert!(gwt_home_override().is_none());
            })
            .join()
            .expect("thread");
        }

        assert!(gwt_home_override().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn a_fake_program_replaces_a_link_and_leaves_the_file_behind_it() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real-python");
        std::fs::write(&real, "real").unwrap();
        let link = dir.path().join("bin/python3");
        std::fs::create_dir(dir.path().join("bin")).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();

        write_fake_program(&link, "#!/bin/sh\nexit 0\n");

        assert_eq!(std::fs::read_to_string(&real).unwrap(), "real");
        assert!(!link.symlink_metadata().unwrap().file_type().is_symlink());
        assert_eq!(
            std::fs::read_to_string(&link).unwrap(),
            "#!/bin/sh\nexit 0\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_fake_program_outside_temporary_storage_is_refused() {
        // The test executable's own directory stands in for a real home.
        let outside = std::env::current_exe()
            .unwrap()
            .with_file_name("gwt-8954-must-not-exist");
        let direct = outside.join("python3");
        assert!(std::panic::catch_unwind(|| write_fake_program(&direct, "")).is_err());

        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        std::os::unix::fs::symlink(outside.parent().unwrap(), &bin).unwrap();
        let through_a_link = bin.join("gwt-8954-must-not-exist/python3");
        assert!(std::panic::catch_unwind(|| write_fake_program(&through_a_link, "")).is_err());
        assert!(!outside.exists());
    }

    #[cfg(unix)]
    #[test]
    fn write_executable_script_materializes_a_runnable_script() {
        let temp = tempfile::tempdir().expect("tempdir");
        let script = temp.path().join("fake-tool");
        let body = "#!/bin/sh\nprintf '%s %s\\n' \"issue-3521\" \"$1\"\n";

        write_executable_script(&script, body).expect("write script");

        assert_eq!(std::fs::read_to_string(&script).expect("read back"), body);
        let output = crate::process::hidden_command(&script)
            .arg("arg")
            .output()
            .expect("run script");
        assert!(output.status.success(), "{output:?}");
        assert_eq!(String::from_utf8_lossy(&output.stdout), "issue-3521 arg\n");
    }

    /// Issue #3521: a child forked by another thread while this process holds
    /// the script open for writing inherits that descriptor until its own
    /// exec, and Linux refuses `execve` of the script with `ETXTBSY` for as
    /// long as the descriptor exists. The helper must never open that window.
    #[cfg(target_os = "linux")]
    #[test]
    fn write_executable_script_is_immediately_executable_under_concurrent_forks() {
        use std::{
            os::unix::process::CommandExt,
            sync::{
                atomic::{AtomicBool, Ordering},
                Arc,
            },
        };

        let temp = tempfile::tempdir().expect("tempdir");
        let stop = Arc::new(AtomicBool::new(false));
        let forkers: Vec<_> = (0..4)
            .map(|_| {
                let stop = Arc::clone(&stop);
                std::thread::spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        let mut command = crate::process::hidden_command("/bin/true");
                        // Force the fork path and keep the child inside its
                        // fork-to-exec window, holding every inherited
                        // descriptor the way a slow child does under CI load.
                        // SAFETY: `nanosleep` is async-signal-safe, so the
                        // forked child only sleeps before it execs.
                        unsafe {
                            command.pre_exec(|| {
                                // test-hygiene: allow-short-duration Widens the child's fork-to-exec window; no assertion reads it.
                                std::thread::sleep(std::time::Duration::from_millis(2));
                                Ok(())
                            });
                        }
                        let _ = command.status();
                    }
                })
            })
            .collect();

        for index in 0..120 {
            let script = temp.path().join(format!("script-{index}"));
            write_executable_script(&script, "#!/bin/sh\nexit 0\n").expect("write script");
            let status = crate::process::hidden_command(&script)
                .status()
                .unwrap_or_else(|error| {
                    panic!("script {index} must run right after it was written: {error}")
                });
            assert!(status.success(), "script {index} exited with {status}");
        }

        stop.store(true, Ordering::Relaxed);
        for forker in forkers {
            forker.join().expect("forker thread");
        }
    }
}
