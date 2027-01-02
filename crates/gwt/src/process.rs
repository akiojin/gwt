//! Cross-platform process liveness probe shared by the daemon
//! bootstrap callers.
//!
//! This module centralises the `kill(pid, 0)` probe that several
//! daemon-related modules (`cli::daemon::mod`, `daemon_publisher`,
//! `main`) used to duplicate. Three identical 10-line helpers had
//! drifted slightly (`is_process_alive_pid`, `is_alive`,
//! `is_subscriber_pid_alive`); consolidating into one definition
//! removes that drift surface and makes the platform-conditional
//! behaviour explicit in a single place.
//!
//! Every daemon-bootstrap caller now shares this one predicate. The GUI front
//! door used to run a narrower `|pid| pid == std::process::id()` variant that
//! classified a live daemon as dead; Issue #2338 resolved that by removing the
//! front door's endpoint-slot handling entirely rather than by giving it a
//! second liveness definition.

mod ancestry;
#[cfg(unix)]
pub(crate) mod verification_source;
pub mod windows_recovery;

fn resolve_username(whoami_value: Option<&str>, env_value: Option<&str>) -> String {
    whoami_value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .or_else(|| env_value.map(str::trim).filter(|value| !value.is_empty()))
        .unwrap_or("unknown")
        .to_string()
}

fn normalize_hostname(value: Option<&str>) -> String {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| value.to_ascii_lowercase())
        .map(|value| value.trim_end_matches(".local").to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "unknown-host".to_string())
}

/// Who a claim on an Issue belongs to. The claim is public, so it names this
/// computer by a random marker. Earlier versions wrote `host:account:pid`; the
/// form is the same, and what they left here still counts as this computer's.
pub fn current_claim_owner() -> String {
    gwt_core::public_identity::owner(&public_marker(), std::process::id())
}

/// The marker of this computer, made once and kept beside the shared requests.
/// While that file cannot be read or made, a marker of this process stands in
/// and the file is tried again: no name gets out, and as soon as the lasting
/// marker is there, both count as this computer.
fn public_marker() -> String {
    use gwt_core::{
        public_identity::{marker, remember_this_computer},
        sharing::MachineId,
    };
    static LASTING: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    static STAND_IN: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    if let Some(marker) = LASTING.get() {
        return marker.clone();
    }
    let known = |id: &MachineId| {
        let host = current_hostname();
        let marker = marker(id, &host);
        remember_this_computer(format!("{host}:{}", current_username()), &marker);
        marker
    };
    // A scan that has used its time up must not lose who it is.
    let _own = gwt_core::operation_deadline::ScopedOperationDeadline::enter_own(
        gwt_core::operation_deadline::now() + std::time::Duration::from_secs(2),
    );
    match crate::request_task_sharing::this_machine() {
        Ok(id) => LASTING.get_or_init(|| known(&id)).clone(),
        Err(error) => {
            tracing::warn!(%error, "the lasting marker of this computer is not there");
            STAND_IN
                .get_or_init(|| known(&MachineId::generate()))
                .clone()
        }
    }
}

/// The computer that holds a claim, for a screen of this person: this one and
/// the person's other computers by name, one of somebody else by its marker.
pub fn claim_computer_name(owner: &str) -> String {
    let own = current_claim_owner();
    if same_host_and_user(owner, &own) {
        return current_hostname();
    }
    let name = match gwt_core::public_identity::marker_of(owner) {
        Some(marker) => crate::request_task_sharing::own_computer_name(marker)
            .unwrap_or_else(|error| {
                tracing::warn!(%error, "could not read the names of the other computers");
                None
            })
            .unwrap_or_else(|| format!("Computer {}", &marker[marker.len() - 4..])),
        None => owner.split(':').next().unwrap_or(owner).to_string(),
    };
    name.chars().filter(|c| !c.is_control()).take(100).collect()
}

/// `text` as it may go to an Issue, a PR or a tracked file. See
/// [`gwt_core::public_identity::hide_private_places`].
pub fn public_text(text: &str) -> std::io::Result<String> {
    say_local_names()?;
    Ok(gwt_core::public_identity::hide_private_places(text))
}

/// Load the names a public text must hide before preparing a public write.
pub fn say_local_names() -> std::io::Result<()> {
    let host = current_host_identity();
    let mut computer = vec![host.host_id.clone(), host.system_hostname.clone()];
    computer.extend(crate::request_task_sharing::own_computer_names().map_err(|error| {
        std::io::Error::new(error.kind(), format!("cannot load computer names for public redaction: {error}"))
    })?);
    gwt_core::public_identity::set_local_names(gwt_core::public_identity::LocalNames {
        computer,
        account: current_username(),
    });
    Ok(())
}

/// `text` for a screen of this person, with a name for every computer that a
/// claim shows by its marker.
pub fn with_computer_names(text: &str) -> String {
    static OWNER: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"\bpc-[0-9a-f]{16}:gwt:[0-9]+").expect("owners by marker")
    });
    OWNER
        .replace_all(text, |owner: &regex::Captures<'_>| {
            claim_computer_name(&owner[0])
        })
        .into_owned()
}

/// The source is explicit so CLI and daemon cannot silently choose different
/// macOS names. The network hostname can change with DHCP; LocalHostName is
/// the configured machine name. A deliberate rename needs queue adoption.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct HostIdentity {
    pub host_id: String,
    pub source: &'static str,
    pub system_hostname: String,
    pub hostname_difference_reason: Option<String>,
}

fn resolve_host_identity(local_host_name: Option<&str>, hostname: Option<&str>) -> HostIdentity {
    let system_hostname = normalize_hostname(hostname);
    let local = local_host_name
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let host_id = local
        .map(|value| normalize_hostname(Some(value)))
        .unwrap_or_else(|| system_hostname.clone());
    HostIdentity {
        hostname_difference_reason: (local.is_some() && host_id != system_hostname)
            .then(|| "network_hostname_differs_from_local_host_name".into()),
        host_id,
        source: if local.is_some() {
            "macos_local_host_name"
        } else {
            "whoami_hostname"
        },
        system_hostname,
    }
}

pub fn current_host_identity() -> &'static HostIdentity {
    static IDENTITY: std::sync::OnceLock<HostIdentity> = std::sync::OnceLock::new();
    IDENTITY.get_or_init(|| {
        #[cfg(target_os = "macos")]
        let local = gwt_core::process::resolved_command(
            gwt_core::process::ProcessPlanRequest::new("/usr/sbin/scutil")
                .args(["--get", "LocalHostName"]),
        )
        .ok()
        .and_then(|mut command| command.output().ok())
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok());
        #[cfg(not(target_os = "macos"))]
        let local: Option<String> = None;
        resolve_host_identity(local.as_deref(), whoami::hostname().ok().as_deref())
    })
}

pub fn current_hostname() -> String {
    current_host_identity().host_id.clone()
}

/// Issue #4852 AC-2: whether two claim owners name the same computer, whatever
/// pid each carries. A Monitor process that restarted keeps meeting the claim
/// comments its predecessor pid wrote here; those are its own claims, not a
/// foreign hold, so pid is deliberately not compared.
pub fn same_host_and_user(owner_a: &str, owner_b: &str) -> bool {
    gwt_core::public_identity::same_computer(owner_a, owner_b)
}

/// Return the current username, falling back to the platform environment.
pub fn current_username() -> String {
    let whoami_value = whoami::username().ok();
    let env_var = if cfg!(target_os = "windows") {
        "USERNAME"
    } else {
        "USER"
    };
    let env_value = std::env::var(env_var).ok();
    resolve_username(whoami_value.as_deref(), env_value.as_deref())
}

/// Return whether `pid` is alive, using a signal-zero probe on Unix and
/// a direct process-handle probe on Windows. Permission failures do not
/// establish that an owner is dead.
pub fn is_process_alive(pid: u32) -> bool {
    host_process_liveness(pid).unwrap_or(true)
}

/// A destructive collector must distinguish an absent PID from a failed probe.
/// Permission and other unexpected OS errors return `None` and retain evidence.
pub fn host_process_liveness(pid: u32) -> Option<bool> {
    if pid == 0 {
        return Some(false);
    }
    #[cfg(unix)]
    {
        // SAFETY: kill(pid, 0) returns 0 if the process exists, -1
        // with ESRCH if it does not. We never deliver a real signal.
        let Ok(pid) = libc::pid_t::try_from(pid) else {
            // Values outside pid_t's positive range cannot name a Host.
            return Some(false);
        };
        let rc = unsafe { libc::kill(pid, 0) };
        if rc == 0 {
            return Some(true);
        }
        let err = std::io::Error::last_os_error();
        // EPERM means the process exists but we lack permission to
        // signal it — still alive from the bootstrap caller's POV.
        match err.raw_os_error() {
            Some(libc::ESRCH) => Some(false),
            Some(libc::EPERM) => Some(true),
            _ => None,
        }
    }
    #[cfg(not(unix))]
    {
        // Issue #3526: the Windows daemon (named-pipe transport) persists
        // real endpoint / authority-fence PIDs, so bootstrap resolution
        // needs a truthful liveness answer here. A permanent `false` would
        // make every consumer delete a live daemon's endpoint file on each
        // bootstrap call and let the GUI tick double-drive the scan.
        use windows::{
            core::HRESULT,
            Win32::{
                Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, WAIT_OBJECT_0},
                System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE},
            },
        };

        // SAFETY: request only wait access to this PID, without inheritance.
        let handle = match unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) } {
            Ok(handle) => handle,
            // Access denied or another uncertain failure must not authorize
            // replacing a live owner. An invalid PID is definitively absent.
            Err(error) => {
                return if error.code() == HRESULT::from_win32(ERROR_INVALID_PARAMETER.0) {
                    Some(false)
                } else {
                    None
                }
            }
        };
        // SAFETY: the owned process handle stays valid through the zero-timeout
        // wait and is then closed exactly once. A signaled process has exited,
        // including one whose actual exit code happens to be STILL_ACTIVE.
        unsafe {
            let alive = WaitForSingleObject(handle, 0) != WAIT_OBJECT_0;
            let _ = CloseHandle(handle);
            Some(alive)
        }
    }
}

/// Probe only the requested PID without a full process snapshot (#4799).
/// Uncertainty retains the owner, as required by daemon bootstrap callers.
pub fn is_host_process_alive(pid: u32) -> bool {
    host_process_liveness(pid).unwrap_or(true)
}

/// Issue #3906 AC-8: whether `pid` runs somewhere under `ancestor` in the
/// process tree (an agent pane's `gwtd verify.run`, for example). Walks the
/// parent chain using parent-only observations; a missing process or a chain longer than
/// 64 hops counts as "not ours" so the drain never blocks on a stranger.
/// Initialization errors remain unknown; protection callers must retain their
/// guard, while callers requiring positive ownership must refuse it.
pub fn is_descendant_of(pid: u32, ancestor: u32) -> Result<bool, sysinfo::Error> {
    if pid == 0 || ancestor == 0 || pid == ancestor {
        return Ok(false);
    }
    ancestry::is_descendant_of(pid, ancestor)
}

/// The command lines of the processes above `pid` and its own, the oldest
/// first, and whether they lead to `ancestor`. Where they do not, or one of
/// them can't be read, only the nearest ones that carry `mark` in their
/// environment are returned.
pub(crate) fn command_lines_above(
    pid: u32,
    ancestor: Option<u32>,
    mark: (&str, &str),
) -> (Vec<Vec<String>>, bool) {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

    let (chain, reached) = ancestry::chain_above(pid, ancestor);
    let chain: Vec<Pid> = chain.into_iter().map(Pid::from_u32).collect();
    let Ok(mut system) = System::new() else {
        return (Vec::new(), false);
    };
    let read = |system: &mut System, what: ProcessRefreshKind| {
        system.refresh_processes_specifics(ProcessesToUpdate::Some(&chain), true, what);
    };
    let lines = |system: &System, belongs: &dyn Fn(&sysinfo::Process) -> bool| {
        let mut lines: Vec<Vec<String>> = chain
            .iter()
            .map_while(|pid| system.process(*pid).filter(|process| belongs(process)))
            .map(|process| {
                let line = process.cmd().iter();
                line.map(|arg| arg.to_string_lossy().into_owned()).collect()
            })
            .collect();
        lines.reverse();
        lines
    };
    let nothing = ProcessRefreshKind::nothing;
    read(&mut system, nothing().with_cmd(UpdateKind::Always));
    if reached {
        let lines = lines(&system, &|_| true);
        if lines.len() == chain.len() {
            return (lines, true);
        }
    }
    let mark = std::ffi::OsString::from(format!("{}={}", mark.0, mark.1));
    read(&mut system, nothing().with_environ(UpdateKind::Always));
    (
        lines(&system, &|process| process.environ().contains(&mark)),
        false,
    )
}

/// Whether a process above `pid`, up to the gwt that started it, has the
/// environment variable `name` with a value. What can't be read shows nothing.
#[cfg_attr(test, allow(dead_code))]
pub(crate) fn runs_with_variable_above(pid: u32, name: &str) -> bool {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

    let (chain, _) = ancestry::chain_above(pid, None);
    let above: Vec<Pid> = chain[1..].iter().copied().map(Pid::from_u32).collect();
    let Ok(mut system) = System::new() else {
        return false;
    };
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&above),
        true,
        ProcessRefreshKind::nothing()
            .with_cmd(UpdateKind::Always)
            .with_environ(UpdateKind::Always),
    );
    let prefix = format!("{name}=");
    let mut inside = above.iter().take_while(|pid| {
        !system
            .process(**pid)
            .is_some_and(|p| keeps_windows(p.cmd()))
    });
    inside.any(|pid| {
        system.process(*pid).is_some_and(|process| {
            process.environ().iter().any(|entry| {
                let entry = entry.to_string_lossy();
                entry
                    .strip_prefix(&prefix)
                    .is_some_and(|value| !value.trim().is_empty())
            })
        })
    })
}

/// Whether this command line is the gwt that starts what runs in the windows:
/// the app, its daemon or a seat host. What it inherited says nothing about
/// them.
fn keeps_windows(argv: &[std::ffi::OsString]) -> bool {
    let mut argv = argv.iter().map(|arg| arg.to_string_lossy());
    let Some(program) = argv.next() else {
        return false;
    };
    let name = program.rsplit(['/', '\\']).next().unwrap_or(&program);
    let name = name.to_ascii_lowercase();
    match name.strip_suffix(".exe").unwrap_or(&name) {
        "gwt" => true,
        "gwtd" => argv.any(|arg| arg == "daemon" || arg == crate::seat_host::SEAT_HOST_ARG),
        _ => false,
    }
}

/// Runtime callers include the exact process, ordinary descendants, and a
/// Windows recovery worker linked by its caller's Job, or a daemon verification
/// command authenticated by its original caller's local broker.
pub fn is_runtime_descendant_of(pid: u32, ancestor: u32) -> bool {
    checked_runtime_descendant_of(pid, ancestor, windows_recovery::capture_source())
        .unwrap_or(false)
}

/// Keep uncertainty distinct from unrelated ancestry so revocation callers can
/// deny on an unavailable proof, using the same captured source as admission.
pub fn checked_runtime_descendant_of(
    pid: u32,
    ancestor: u32,
    source: Option<&std::ffi::OsStr>,
) -> std::io::Result<bool> {
    if pid == 0 || ancestor == 0 {
        return Ok(false);
    }
    if pid == ancestor || is_descendant_of(pid, ancestor).map_err(std::io::Error::other)? {
        return Ok(true);
    }
    #[cfg(unix)]
    if let Some(source) = verification_source::capture_source() {
        return verification_source::checked_descendant_of(pid, ancestor, source);
    }
    match source {
        Some(source) => windows_recovery::checked_recovered_descendant_of(pid, ancestor, source),
        None => Ok(false),
    }
}

/// Return the start identity of one host process incarnation.
///
/// A PID by itself is not a durable process identity because operating
/// systems recycle it. Cross-process launch fences persist this value beside
/// the PID and compare both before treating a previous Host as still live.
///
/// The value is an opaque token compared only for equality. On Linux it is
/// the `starttime` tick count from `/proc/<pid>/stat`: the wall-clock start
/// time is `btime + ticks / CLK_TCK`, and WSL moves `btime` while the process
/// lives, so a live Host would otherwise read as a different incarnation
/// (Issue #5089). Elsewhere the OS start time is already fixed per process.
/// Use [`host_process_start_epoch_secs`] when wall-clock seconds are needed.
pub fn host_process_start_time(pid: u32) -> Option<u64> {
    if pid == 0 {
        return None;
    }
    #[cfg(test)]
    if let Some(identity) = test_clock::start_identity(pid) {
        return identity;
    }
    #[cfg(target_os = "linux")]
    {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        proc_stat_start_identity(&stat)
    }
    #[cfg(not(target_os = "linux"))]
    {
        host_process_start_epoch_secs(pid)
    }
}

/// Start identity of a process already present in a `sysinfo` snapshot: the
/// same token as [`host_process_start_time`], or `0` when it is unreadable.
pub fn snapshot_process_start_identity(pid: u32, process: &sysinfo::Process) -> u64 {
    #[cfg(target_os = "linux")]
    {
        let _ = process;
        host_process_start_time(pid).unwrap_or(0)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pid;
        process.start_time()
    }
}

/// Parse the `starttime` field (22) of a `/proc/<pid>/stat` line. `comm` may
/// contain spaces and parentheses, so fields are counted after the last `)`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn proc_stat_start_identity(stat: &str) -> Option<u64> {
    let (_, fields) = stat.rsplit_once(')')?;
    fields
        .split_whitespace()
        .nth(19)?
        .parse::<u64>()
        .ok()
        .filter(|ticks| *ticks > 0)
}

/// Return the wall-clock start time of one host process in Unix seconds.
///
/// Only ordering checks against wall-clock stamps should use this; it is not
/// stable across clock steps on Linux and must not be compared for identity.
pub fn host_process_start_epoch_secs(pid: u32) -> Option<u64> {
    if pid == 0 {
        return None;
    }
    #[cfg(test)]
    if let Some(epoch) = test_clock::start_epoch_secs(pid) {
        return epoch;
    }
    #[cfg(windows)]
    {
        use windows::{
            core::Owned,
            Win32::{
                Foundation::{FILETIME, WAIT_TIMEOUT},
                System::Threading::{
                    GetProcessTimes, OpenProcess, WaitForSingleObject,
                    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
                },
            },
        };

        // SAFETY: request a new, non-inherited handle with only query/wait
        // access. Owned closes it on every return path.
        let handle = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                false,
                pid,
            )
            .map(|handle| Owned::new(handle))
        }
        .ok()?;
        let mut creation = FILETIME::default();
        let mut exit = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        // SAFETY: all output pointers are valid, and the owned handle pins
        // this process incarnation through the query and zero-timeout wait.
        unsafe {
            GetProcessTimes(*handle, &mut creation, &mut exit, &mut kernel, &mut user).ok()?;
            if WaitForSingleObject(*handle, 0) != WAIT_TIMEOUT {
                return None;
            }
        }
        let ticks = (u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime);
        (ticks / 10_000_000)
            .checked_sub(11_644_473_600)
            .filter(|started_at| *started_at > 0)
    }
    #[cfg(not(windows))]
    {
        use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};

        let mut system = System::new().ok()?;
        let pid = sysinfo::Pid::from_u32(pid);
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[pid]),
            true,
            ProcessRefreshKind::nothing(),
        );
        system
            .process(pid)
            .map(sysinfo::Process::start_time)
            .filter(|started_at| *started_at > 0)
    }
}

/// Inject Linux observations on any test host without changing its OS clock.
#[cfg(test)]
pub(crate) mod test_clock {
    use std::{cell::RefCell, marker::PhantomData, rc::Rc};

    struct Observation {
        pid: u32,
        stat: String,
        btime: u64,
    }

    thread_local! {
        static OBSERVATION: RefCell<Option<Observation>> = const { RefCell::new(None) };
    }

    // Drop must restore the observation on the thread that installed it.
    pub(crate) struct ProcessClock(Option<Observation>, PhantomData<Rc<()>>);

    impl ProcessClock {
        pub(crate) fn new(pid: u32, start_ticks: u64, btime: u64) -> Self {
            let observation = Observation {
                pid,
                stat: format!("{pid} (gwt host) S {} {start_ticks}", ["0"; 18].join(" ")),
                btime,
            };
            Self(OBSERVATION.replace(Some(observation)), PhantomData)
        }

        pub(crate) fn set_btime(&self, btime: u64) {
            OBSERVATION.with_borrow_mut(|observation| {
                observation.as_mut().unwrap().btime = btime;
            });
        }
    }

    impl Drop for ProcessClock {
        fn drop(&mut self) {
            OBSERVATION.set(self.0.take());
        }
    }

    pub(super) fn start_identity(pid: u32) -> Option<Option<u64>> {
        OBSERVATION.with_borrow(|observation| {
            observation
                .as_ref()
                .filter(|observation| observation.pid == pid)
                .map(|observation| super::proc_stat_start_identity(&observation.stat))
        })
    }

    pub(super) fn start_epoch_secs(pid: u32) -> Option<Option<u64>> {
        OBSERVATION.with_borrow(|observation| {
            observation
                .as_ref()
                .filter(|observation| observation.pid == pid)
                .map(|observation| {
                    super::proc_stat_start_identity(&observation.stat)
                        .map(|ticks| observation.btime + ticks / 100)
                })
        })
    }
}

/// Return whether a Unix process group still contains a process that has not
/// exited. One that has, and that its parent did not collect yet, keeps the
/// group's number but writes nothing. An orphan waits for that on PID 1, which
/// in a container may take its time or never do it.
///
/// PTY children are session/process-group leaders. The direct leader can exit
/// while a foreground descendant remains the execution writer, so PID
/// liveness alone is not sufficient recovery evidence. Windows process trees
/// are owned by the kill-on-close Job Object and use direct child identity.
pub fn is_process_group_alive(process_group_id: u32) -> bool {
    if process_group_id == 0 || process_group_id > i32::MAX as u32 {
        return false;
    }
    #[cfg(unix)]
    {
        // SAFETY: signal 0 performs only an existence/permission probe. A
        // negative pid addresses the whole process group.
        let rc = unsafe { libc::kill(-(process_group_id as libc::pid_t), 0) };
        if rc == 0 {
            #[cfg(target_os = "linux")]
            return !process_group_has_exited(process_group_id);
            #[cfg(not(target_os = "linux"))]
            return true;
        }
        matches!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::EPERM)
        )
    }
    #[cfg(not(unix))]
    {
        false
    }
}

/// The state and process group in a `/proc/<pid>/stat` line. A process that is
/// being collected right now has no group any more, which reads as -1: group 0.
#[cfg(target_os = "linux")]
fn proc_stat_state_and_group(stat: &str) -> Option<(char, u32)> {
    let (_, fields) = stat.rsplit_once(')')?;
    let mut fields = fields.split_whitespace();
    let state = fields.next()?.chars().next()?;
    let group = fields.nth(1)?.parse::<i64>().ok()?;
    Some((state, u32::try_from(group).unwrap_or(0)))
}

/// Whether every process of a group that still exists has exited. Anything
/// that cannot be read counts as running.
#[cfg(target_os = "linux")]
fn process_group_has_exited(group: u32) -> bool {
    let state_in_group = |pid: u32| match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => proc_stat_state_and_group(&stat).map_or(Some('?'), |(state, found)| {
            (found == group).then_some(state)
        }),
        // It went away while the others were read.
        Err(error)
            if error.kind() == std::io::ErrorKind::NotFound
                || error.raw_os_error() == Some(libc::ESRCH) =>
        {
            None
        }
        Err(_) => Some('?'),
    };
    let exited = |state: char| matches!(state, 'Z' | 'X');
    // The leader of a running group answers without a look at the others.
    if state_in_group(group).is_some_and(|state| !exited(state)) {
        return false;
    }
    // A /proc that hides other users' processes cannot show the whole group.
    if std::fs::metadata("/proc/1/stat").is_err() {
        return false;
    }
    let exited_members = || -> Option<Vec<u32>> {
        let mut members = Vec::new();
        for entry in std::fs::read_dir("/proc").ok()? {
            let name = entry.ok()?.file_name();
            let Some(pid) = name.to_str().and_then(|name| name.parse().ok()) else {
                continue;
            };
            match state_in_group(pid) {
                Some(state) if exited(state) => members.push(pid),
                Some(_) => return None,
                None => {}
            }
        }
        members.sort_unstable();
        Some(members)
    };
    for _ in 0..EXITED_GROUP_LOOKS {
        // A process can start another one and exit between two reads, so the
        // same answer is needed twice.
        let Some(members) = exited_members() else {
            return false;
        };
        match exited_members() {
            Some(again) if again == members && !members.is_empty() => return true,
            Some(_) => {}
            None => return false,
        }
        // Nobody runs, but the last of them were collected while they were
        // read. Only the system knows then whether the group is gone.
        // SAFETY: signal 0 performs only an existence/permission probe.
        let gone = unsafe { libc::kill(-(group as libc::pid_t), 0) } != 0
            && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
        if gone {
            return true;
        }
    }
    false
}

/// Looks at a group whose exited members are being collected meanwhile.
#[cfg(target_os = "linux")]
const EXITED_GROUP_LOOKS: usize = 4;

/// Check the exact PTY child or any surviving member of its process group.
pub fn exact_pty_process_tree_is_alive(child_pid: u32, child_started_at: u64) -> bool {
    host_process_start_time(child_pid) == Some(child_started_at)
        || exited_child_group_is_alive(child_pid, Some(child_started_at))
}

/// Whether something of an exited PTY child still runs in its process group.
/// The system gives a pid out again only once no process has it as its group,
/// so another process under that pid shows that the whole group is gone.
pub(crate) fn exited_child_group_is_alive(child_pid: u32, child_started_at: Option<u64>) -> bool {
    let recycled = || {
        child_started_at
            .filter(|started| *started > 0)
            .zip(host_process_start_time(child_pid).filter(|started| *started > 0))
            .is_some_and(|(child, now)| child != now)
    };
    is_process_group_alive(child_pid) && !recycled()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monitor_host_identity_prefers_local_host_name_over_network_hostname() {
        let first = super::resolve_host_identity(Some("Akiojin"), Some("Mac"));
        let second = super::resolve_host_identity(Some("Akiojin"), Some("akiojin.local"));
        assert_eq!(first.host_id, "akiojin");
        assert_eq!(first.host_id, second.host_id);
        assert_eq!(first.source, "macos_local_host_name");
        assert_eq!(
            first.hostname_difference_reason.as_deref(),
            Some("network_hostname_differs_from_local_host_name")
        );
        assert!(second.hostname_difference_reason.is_none());
        let fallback = super::resolve_host_identity(None, Some("Mac.local"));
        assert_eq!(fallback.host_id, "mac");
        assert_eq!(fallback.source, "whoami_hostname");
    }

    #[test]
    fn username_resolution_prefers_whoami_then_env_then_unknown() {
        assert_eq!(
            resolve_username(Some("  whoami-user  "), Some("  env-user  ")),
            "whoami-user"
        );
        assert_eq!(
            resolve_username(Some("  "), Some("  env-user  ")),
            "env-user"
        );
        assert_eq!(resolve_username(None, Some(" runner ")), "runner");
        assert_eq!(resolve_username(None, None), "unknown");
    }

    #[test]
    fn hostname_normalization_is_case_insensitive_and_removes_local_suffix() {
        assert_eq!(normalize_hostname(Some(" MacBook.LOCAL ")), "macbook");
        assert_eq!(normalize_hostname(Some("  ")), "unknown-host");
        assert_eq!(normalize_hostname(None), "unknown-host");
    }

    #[test]
    fn claim_owner_shows_neither_computer_nor_account() {
        let owner = current_claim_owner();
        assert!(gwt_core::public_identity::marker_of(&owner).is_some());
        assert_eq!(owner.split(':').count(), 3);
        assert!(owner.ends_with(&format!(":{}", std::process::id())));
        assert!(!owner.contains(&current_hostname()));
        assert_eq!(current_claim_owner(), owner);
    }

    /// Issue #4852 AC-2: a claim written by an earlier pid of this computer is
    /// our own, also one an earlier version of gwt left under its name; that of
    /// another computer or account is not.
    #[test]
    fn same_host_and_user_ignores_pid_but_not_computer_or_account() {
        let mine = current_claim_owner();
        let (host, account) = (current_hostname(), current_username());
        for own in [
            gwt_core::public_identity::owner(&public_marker(), 1),
            format!("{host}:{account}:2"),
        ] {
            assert!(same_host_and_user(&mine, &own), "{own}");
            assert!(same_host_and_user(&own, &mine), "{own}");
            assert_eq!(claim_computer_name(&own), host);
        }
        for other in [
            format!("other-host:{account}:2"),
            format!("{host}:other-user:2"),
            "pc-0123456789abcdef:gwt:2".to_string(),
            host.clone(),
        ] {
            assert!(!same_host_and_user(&mine, &other), "{other}");
        }
    }

    #[test]
    fn a_claim_of_another_computer_has_a_name_for_the_screen() {
        assert_eq!(claim_computer_name("studio:hana:7"), "studio");
        assert_eq!(
            claim_computer_name("pc-0123456789abcdef:gwt:7"),
            "Computer cdef"
        );
        assert_eq!(
            with_computer_names("pc-0123456789abcdef:gwt:7 has queued the Issue"),
            "Computer cdef has queued the Issue"
        );
    }

    #[test]
    fn pid_zero_is_never_alive() {
        assert!(!is_process_alive(0));
        assert!(!is_host_process_alive(0));
        assert_eq!(super::host_process_liveness(0), Some(false));
    }

    #[test]
    fn current_host_process_is_alive_on_every_supported_platform() {
        assert!(is_host_process_alive(std::process::id()));
        assert_eq!(super::host_process_liveness(std::process::id()), Some(true));
        assert_eq!(super::host_process_liveness(i32::MAX as u32), Some(false));
    }

    #[cfg(unix)]
    #[test]
    fn current_unix_process_group_is_detected() {
        // SAFETY: getpgrp has no preconditions or side effects.
        let process_group = unsafe { libc::getpgrp() };
        assert!(process_group > 0);
        assert!(is_process_group_alive(process_group as u32));
        assert!(!is_process_group_alive(0));
    }

    /// The child is this test's own and is collected only at the end, like an
    /// orphan that waits for a slow PID 1.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_process_group_of_exited_processes_is_not_alive() {
        use std::os::unix::process::CommandExt;
        let start = |script: &str| {
            gwt_core::process::hidden_command("sh")
                .args(["-c", script])
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .process_group(0)
                .spawn()
                .unwrap()
        };
        let exited = |child: &std::process::Child| {
            // SAFETY: WNOWAIT leaves this test's own child waitable.
            unsafe {
                let mut info: libc::siginfo_t = std::mem::zeroed();
                let options = libc::WEXITED | libc::WNOWAIT;
                assert_eq!(libc::waitid(libc::P_PID, child.id(), &mut info, options), 0);
            }
        };

        let mut alone = start("read -r line");
        assert!(is_process_group_alive(alone.id()));
        drop(alone.stdin.take());
        exited(&alone);
        assert!(!is_process_group_alive(alone.id()));
        alone.wait().unwrap();

        // The leader exits and leaves one behind that still runs. It reads from a
        // copy of the input: a shell gives a background command an empty one.
        let mut leader = start("exec 3<&0; cat <&3 & exit 0");
        exited(&leader);
        assert!(is_process_group_alive(leader.id()));
        drop(leader.stdin.take());
        std::io::Read::read_to_end(&mut leader.stdout.take().unwrap(), &mut Vec::new()).unwrap();
        leader.wait().unwrap();
    }

    /// A pid is given out again only once its group is empty.
    #[cfg(unix)]
    #[test]
    fn a_process_under_a_recycled_pid_is_not_the_group_of_the_exited_child() {
        // SAFETY: getpgrp has no preconditions or side effects.
        let group = unsafe { libc::getpgrp() } as u32;
        assert!(exited_child_group_is_alive(group, None));
        if let Some(leader) = host_process_start_time(group).filter(|started| *started > 0) {
            assert!(exited_child_group_is_alive(group, Some(leader)));
            assert!(!exited_child_group_is_alive(group, Some(leader + 1)));
            assert!(!exact_pty_process_tree_is_alive(group, leader + 1));
        }
    }

    /// The last exited process of a group can be collected while the group is
    /// looked at. Nothing ran at any time, so no look may say that it did.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_group_collected_while_it_is_looked_at_is_not_alive() {
        use std::os::unix::process::CommandExt;
        for round in 0..200 {
            let mut child = gwt_core::process::hidden_command("true")
                .process_group(0)
                .spawn()
                .unwrap();
            let group = child.id();
            // SAFETY: WNOWAIT leaves this test's own child waitable.
            unsafe {
                let mut info: libc::siginfo_t = std::mem::zeroed();
                let options = libc::WEXITED | libc::WNOWAIT;
                assert_eq!(libc::waitid(libc::P_PID, group, &mut info, options), 0);
            }
            let looked = std::thread::spawn(move || is_process_group_alive(group));
            // Collect it at another moment of the look each time.
            for _ in 0..round * 5 {
                std::thread::yield_now();
            }
            child.wait().unwrap();
            assert!(!looked.join().unwrap());
        }
    }

    #[test]
    fn host_process_start_time_distinguishes_the_current_process_from_missing_pid() {
        assert!(host_process_start_time(std::process::id()).is_some_and(|value| value > 0));
        assert_eq!(host_process_start_time(0), None);
        assert_eq!(host_process_start_time(i32::MAX as u32), None);
    }

    /// `/proc/<pid>/stat` line for one incarnation; `comm` may contain spaces
    /// and parentheses, so parsing must anchor on the last `)`.
    fn proc_stat_line(pid: u32, start_ticks: u64) -> String {
        format!(
            "{pid} (gwt (host) x) S 1 {pid} {pid} 0 -1 4194560 100 0 0 0 5 3 0 0 20 0 4 0 \
             {start_ticks} 123456789 2048 18446744073709551615 0 0 0 0 0 0 0 0 0 0 0 17 3 0 0"
        )
    }

    #[test]
    fn process_start_identity_does_not_move_when_the_boot_time_moves() {
        // Issue #5089: WSL reported btime 1791187159 -> 160 -> 161 for one
        // live PID whose start_ticks stayed 10546425. An identity derived
        // from `btime + start_ticks / CLK_TCK` changes with each reading;
        // the identity must come from the per-process tick count alone.
        let stat = proc_stat_line(1_471_923, 10_546_425);
        let wall_clock_identities: std::collections::BTreeSet<u64> =
            [1_791_187_159u64, 1_791_187_160, 1_791_187_161]
                .into_iter()
                .map(|btime| btime + 10_546_425 / 100)
                .collect();
        assert_eq!(wall_clock_identities.len(), 3);

        // The stat line carries no boot time, so the identity is the tick
        // count for every one of those readings.
        assert_eq!(proc_stat_start_identity(&stat), Some(10_546_425));
    }

    #[test]
    fn process_start_identity_rejects_a_reused_pid_and_malformed_stat() {
        let original = proc_stat_start_identity(&proc_stat_line(4_242, 10_546_425));
        let reused = proc_stat_start_identity(&proc_stat_line(4_242, 10_546_426));
        assert!(original.is_some());
        assert_ne!(original, reused);
        assert_eq!(proc_stat_start_identity(""), None);
        assert_eq!(proc_stat_start_identity("4242 (gwt) S 1 2"), None);
        assert_eq!(proc_stat_start_identity(&proc_stat_line(4_242, 0)), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_host_process_start_time_is_the_proc_start_tick_count() {
        let pid = std::process::id();
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
        assert_eq!(
            host_process_start_time(pid),
            proc_stat_start_identity(&stat)
        );
    }

    #[test]
    fn host_process_start_epoch_secs_is_wall_clock_seconds() {
        let started = host_process_start_epoch_secs(std::process::id()).unwrap();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        assert!(started <= now + 5 && started > 1_600_000_000);
        assert_eq!(host_process_start_epoch_secs(0), None);
    }

    #[test]
    fn current_process_is_alive() {
        assert!(is_process_alive(std::process::id()));
    }

    #[cfg(windows)]
    #[test]
    fn windows_liveness_rejects_missing_and_exited_processes() {
        assert!(!is_host_process_alive(u32::MAX));
        let request =
            gwt_core::process::ProcessPlanRequest::new("cmd").args(["/D", "/C", "exit 259"]);
        let mut child = gwt_core::process::resolved_command(request)
            .expect("resolve cmd")
            .spawn()
            .expect("spawn child");
        assert_eq!(child.wait().expect("wait for child").code(), Some(259));
        // Keep its handle alive: the terminated process object still exists,
        // and its exit code equals STILL_ACTIVE, but it is no longer running.
        assert!(!is_host_process_alive(child.id()));
        assert_eq!(host_process_start_epoch_secs(child.id()), None);
        assert_eq!(host_process_start_time(child.id()), None);
    }

    #[cfg(windows)]
    #[test]
    fn windows_exact_process_identity_rejects_a_reused_pid() {
        let pid = std::process::id();
        let started_at = host_process_start_time(pid).expect("current process start time");
        assert!(exact_pty_process_tree_is_alive(pid, started_at));
        assert!(!exact_pty_process_tree_is_alive(pid, started_at - 1));
    }

    #[cfg(windows)]
    #[test]
    fn windows_liveness_probe_stays_within_cpu_budget() {
        use windows::Win32::{
            Foundation::FILETIME,
            System::Threading::{GetCurrentThread, GetThreadTimes},
        };

        fn thread_cpu() -> std::time::Duration {
            let (mut created, mut exited, mut kernel, mut user) = (
                FILETIME::default(),
                FILETIME::default(),
                FILETIME::default(),
                FILETIME::default(),
            );
            // SAFETY: all output pointers are valid; the pseudo handle denotes
            // this calling thread and must not be closed.
            unsafe {
                GetThreadTimes(
                    GetCurrentThread(),
                    &mut created,
                    &mut exited,
                    &mut kernel,
                    &mut user,
                )
                .expect("read thread CPU time");
            }
            let ticks = |time: FILETIME| {
                (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime)
            };
            // test-hygiene: allow-short-duration converts measured CPU ticks; no wall-clock wait
            std::time::Duration::from_micros((ticks(kernel) + ticks(user)) / 10)
        }

        let before = thread_cpu();
        for _ in 0..1000 {
            assert!(is_host_process_alive(std::process::id()));
            assert!(host_process_start_time(std::process::id()).is_some());
        }
        let cpu = thread_cpu() - before;
        eprintln!("1000 Windows liveness/start-identity probes consumed {cpu:?} of thread CPU");
        assert!(
            cpu < std::time::Duration::from_millis(500),
            "PID probe CPU budget exceeded: {cpu:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn far_unused_pid_is_not_alive() {
        // Invalid positive PIDs are absent, never negative process groups or
        // uncertain live holders (the launch recovery fixtures use these IDs).
        assert!(!is_process_alive(i32::MAX as u32));
        assert!(!is_process_alive(u32::MAX - 7));
        assert_eq!(super::host_process_liveness(u32::MAX - 7), Some(false));
    }

    /// A person's terminal in a gwt that an agent started stays the person's.
    #[test]
    fn only_the_gwt_that_starts_windows_ends_the_look_for_a_session() {
        let line = |argv: &[&str]| argv.iter().map(Into::into).collect::<Vec<_>>();
        for keeps in [
            &["/Applications/gwt.app/Contents/MacOS/gwt"][..],
            &["C:\\Program Files\\gwt\\GWT.exe"],
            &["/usr/bin/gwtd", "daemon", "start"],
            &["gwtd", crate::seat_host::SEAT_HOST_ARG],
        ] {
            assert!(super::keeps_windows(&line(keeps)), "{keeps:?}");
        }
        for other in [
            &[][..],
            &["gwtd"],
            &["gwtd", "hook", "event", "Stop"],
            &["claude", "daemon"],
            &["/bin/zsh", "-l"],
        ] {
            assert!(!super::keeps_windows(&line(other)), "{other:?}");
        }
    }
}
