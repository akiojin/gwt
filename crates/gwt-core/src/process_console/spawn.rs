//! `spawn_logged` — the single entry point for spawning external processes
//! while emitting summary tracing events and forwarding stdout / stderr
//! lines to [`ProcessConsoleHub`].
//!
//! SPEC-1924 FR-039: every caller of `Command::new` / `.spawn()` /
//! `.output()` in gwt is expected to migrate to this wrapper. The two
//! intentional exceptions (and how to express them) are:
//!
//! - Detached spawn that intentionally backgrounds (current
//!   `crates/gwt/src/launch_runtime.rs:491-493` and
//!   `crates/gwt-agent/src/prepare.rs:766-768`): pass
//!   `SpawnOptions { detach: true, .. }` so the wrapper still emits a
//!   `start` summary, forwards lines until the child detaches, and
//!   emits a best-effort `exit_code = null` summary at end.
//! - Stdio::null sinks (e.g. `crates/gwt-git/src/worktree.rs:533-534`):
//!   pass `SpawnOptions { capture_stdout: false, capture_stderr: false, .. }`
//!   so the wrapper still emits start / end summary tracing but does not
//!   forward any line.

use std::ffi::OsString;
use std::future::Future;
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command as TokioCommand;

use super::hub::ProcessConsoleHub;
use super::kind::ProcessKind;
use super::line::{ProcessLine, ProcessLinePart, ProcessStream};
use super::redact;

const SUMMARY_TARGET: &str = "gwt.process.summary";
const PROCESS_CLEANUP_GRACE: Duration = Duration::from_secs(1);

#[cfg(windows)]
const DEADLINE_TERMINATION_EXIT_CODE: u32 = 0x4757_5444;

/// Evidence retained inside a `TimedOut` IO error without changing its text.
#[derive(Debug, Default)]
pub struct ProcessDeadlineExpired {
    child_was_running: bool,
    stop_requested: bool,
    exit_status: Option<ExitStatus>,
}

impl ProcessDeadlineExpired {
    /// The direct child was running at expiry, our stop request succeeded,
    /// and cleanup finished within budget with a successful reap carrying
    /// the corresponding termination status.
    /// Ordinary exit/crash, pipe-only expiry, and failed reap give no permit.
    /// On Unix an unrelated concurrent SIGKILL has the same observable status.
    pub fn interrupted_child_reaped(&self) -> bool {
        self.child_was_running
            && self.stop_requested
            && self
                .exit_status
                .as_ref()
                .is_some_and(deadline_termination_status)
    }
}

impl std::fmt::Display for ProcessDeadlineExpired {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("process deadline expired")
    }
}

impl std::error::Error for ProcessDeadlineExpired {}

#[cfg(test)]
thread_local! {
    static TEST_POST_REAP_DELAY_MS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

static SPAWN_ID: AtomicU64 = AtomicU64::new(1);

#[cfg(any(test, feature = "test-support"))]
type SpawnReadyHook = (ReadyBudget, Box<dyn FnOnce() + Send>);

/// How a readiness hook places the deadline once the fixture is ready.
#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Copy)]
enum ReadyBudget {
    /// The production split: collection ends at the cleanup reserve.
    Shared(Duration),
    /// Collection expires at readiness; only cleanup gets this window.
    StopAtReadiness { cleanup: Duration },
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static TEST_SPAWN_READY: std::cell::RefCell<Option<SpawnReadyHook>> = const { std::cell::RefCell::new(None) };
}

/// Start the next synchronous deadline spawn's budget after a fixture signals
/// readiness. Only the test clock origin changes; spawning and tree cleanup are
/// real. The hook is consumed once on this thread, and restored even on panic.
#[cfg(any(test, feature = "test-support"))]
pub fn with_spawn_ready_for_tests<T>(
    budget: Duration,
    ready: impl FnOnce() + Send + 'static,
    run: impl FnOnce() -> T,
) -> T {
    with_ready_hook(ReadyBudget::Shared(budget), Box::new(ready), run)
}

/// Expire the next synchronous deadline spawn as soon as the fixture signals
/// readiness, giving only the real tree termination and reap `cleanup`.
/// A reap verdict then reflects termination, not how much of a shared budget
/// a loaded host left for cleanup.
#[cfg(any(test, feature = "test-support"))]
pub fn with_spawn_stopped_at_ready_for_tests<T>(
    cleanup: Duration,
    ready: impl FnOnce() + Send + 'static,
    run: impl FnOnce() -> T,
) -> T {
    with_ready_hook(
        ReadyBudget::StopAtReadiness { cleanup },
        Box::new(ready),
        run,
    )
}

#[cfg(any(test, feature = "test-support"))]
fn with_ready_hook<T>(
    budget: ReadyBudget,
    ready: Box<dyn FnOnce() + Send>,
    run: impl FnOnce() -> T,
) -> T {
    struct Restore(Option<SpawnReadyHook>);
    impl Drop for Restore {
        fn drop(&mut self) {
            TEST_SPAWN_READY.with(|slot| *slot.borrow_mut() = self.0.take());
        }
    }
    let _restore =
        Restore(TEST_SPAWN_READY.with(|slot| slot.borrow_mut().replace((budget, ready))));
    run()
}

/// Knobs that control how `spawn_logged` runs the child process.
#[derive(Debug, Clone)]
pub struct SpawnOptions {
    /// Human-readable command label rendered in summary tracing (e.g.
    /// `"gh pr list"`). The label may differ from the actual argv.
    pub label: String,
    /// Stable internal caller label for GitHub budget attribution.
    pub github_caller: Option<String>,
    /// The repository a GitHub call is for, when its arguments do not say.
    pub github_repository: Option<String>,
    /// Working directory passed to the child.
    pub current_dir: Option<PathBuf>,
    /// Extra env entries to set / override.
    pub envs: Vec<(OsString, OsString)>,
    /// Environment variables removed before spawning.
    pub remove_env: Vec<OsString>,
    /// Whether the child inherits the parent environment.
    pub inherit_env: bool,
    /// Whether to pipe and forward stdout. Disable for `Stdio::null()`
    /// callers that only need lifecycle summary.
    pub capture_stdout: bool,
    /// Whether to pipe and forward stderr.
    pub capture_stderr: bool,
    /// Whether captured output is forwarded to the Process Console hub.
    pub forward_output: bool,
    /// Whether a descendant may leave the deadline-bounded process tree.
    pub allow_resident_descendant: bool,
}

impl SpawnOptions {
    pub fn new(label: impl Into<String>) -> Self {
        Self {
            label: super::redact_line(&label.into()),
            github_caller: None,
            github_repository: None,
            current_dir: None,
            envs: Vec::new(),
            remove_env: Vec::new(),
            inherit_env: true,
            capture_stdout: true,
            capture_stderr: true,
            forward_output: true,
            allow_resident_descendant: false,
        }
    }

    pub fn github_caller(mut self, caller: impl Into<String>) -> Self {
        self.github_caller = Some(caller.into());
        self
    }

    pub fn github_repository(mut self, repository: impl Into<String>) -> Self {
        self.github_repository = Some(repository.into());
        self
    }

    pub fn current_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.current_dir = Some(dir.into());
        self
    }

    pub fn env(mut self, key: impl Into<OsString>, value: impl Into<OsString>) -> Self {
        self.envs.push((key.into(), value.into()));
        self
    }

    /// Hands the caller thread's environment overrides (SPEC #4072) to the
    /// child, which would otherwise inherit only the process environment.
    /// Explicit `env` / `env_remove` entries win. HOME stays with the readers
    /// that resolve it through `gwt_home()`: a child receives it only when
    /// the caller passes it explicitly.
    fn with_scoped_env(mut self) -> Self {
        if !self.inherit_env {
            return self;
        }
        let same_name = |left: &std::ffi::OsStr, right: &str| {
            if cfg!(windows) {
                left.to_string_lossy().eq_ignore_ascii_case(right)
            } else {
                left == right
            }
        };
        for (key, value) in crate::env::overrides().iter() {
            if same_name(std::ffi::OsStr::new("HOME"), key)
                || self.envs.iter().any(|(named, _)| same_name(named, key))
                || self.remove_env.iter().any(|named| same_name(named, key))
            {
                continue;
            }
            self = match value {
                Some(value) => self.env(key, value),
                None => self.env_remove(key),
            };
        }
        self
    }

    pub fn env_remove(mut self, key: impl Into<OsString>) -> Self {
        self.remove_env.push(key.into());
        self
    }

    pub fn inherit_env(mut self, inherit: bool) -> Self {
        self.inherit_env = inherit;
        self
    }

    pub fn capture(mut self, stdout: bool, stderr: bool) -> Self {
        self.capture_stdout = stdout;
        self.capture_stderr = stderr;
        self
    }

    pub fn forward_output(mut self, forward: bool) -> Self {
        self.forward_output = forward;
        self
    }

    /// Let the command start a resident process that survives its deadline.
    ///
    /// Deadline expiry still terminates the command and every ordinary
    /// descendant. On Windows the Job additionally permits
    /// `CREATE_BREAKAWAY_FROM_JOB`; on Unix a descendant leaves by starting
    /// its own session, which needs no permission.
    pub fn allow_resident_descendant(mut self, allow: bool) -> Self {
        self.allow_resident_descendant = allow;
        self
    }
}

/// Outcome of a `spawn_logged` call.
#[derive(Debug)]
pub struct SpawnOutput {
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub stdout_lines: u64,
    pub stderr_lines: u64,
}

impl SpawnOutput {
    pub fn success(&self) -> bool {
        matches!(self.exit_code, Some(0))
    }
}

/// Synchronous wrapper around [`spawn_logged`].
///
/// Builds a transient current-thread tokio runtime to drive the async
/// pipeline. Calls from an existing runtime use a scoped thread so they
/// cannot nest `block_on`. Async callers should prefer [`spawn_logged`].
pub fn spawn_logged_blocking(
    hub: &ProcessConsoleHub,
    kind: ProcessKind,
    program: impl Into<OsString>,
    args: &[impl AsRef<std::ffi::OsStr>],
    options: SpawnOptions,
) -> std::io::Result<SpawnOutput> {
    if let Some(deadline) = crate::operation_deadline::current() {
        return spawn_logged_blocking_with_deadline(hub, kind, program, args, options, deadline);
    }
    let program = program.into();
    let args: Vec<OsString> = args.iter().map(|arg| arg.as_ref().to_owned()).collect();
    block_on_spawn(spawn_logged(
        hub,
        kind,
        program,
        &args,
        options.with_scoped_env(),
    ))
}

/// Capture a `gh` child whose quota accounting is owned by the caller.
///
/// Reuses the normal guard, process resolution, absolute operation deadline,
/// and tree cleanup, without spending or reconciling the GitHub budget twice.
/// Captured text is returned verbatim and is not forwarded to the Console.
pub fn capture_gh_blocking(
    program: impl Into<OsString>,
    args: &[impl AsRef<std::ffi::OsStr>],
    options: SpawnOptions,
) -> std::io::Result<SpawnOutput> {
    let program = program.into();
    let args: Vec<OsString> = args.iter().map(|arg| arg.as_ref().to_owned()).collect();
    let hub = ProcessConsoleHub::new();
    block_on_spawn(spawn_logged_inner(
        &hub,
        ProcessKind::Gh,
        program,
        &args,
        options.forward_output(false).with_scoped_env(),
        crate::operation_deadline::current(),
        false,
    ))
}

/// Synchronous wrapper around [`spawn_logged_with_deadline`].
pub fn spawn_logged_blocking_with_deadline(
    hub: &ProcessConsoleHub,
    kind: ProcessKind,
    program: impl Into<OsString>,
    args: &[impl AsRef<std::ffi::OsStr>],
    options: SpawnOptions,
    deadline: Instant,
) -> std::io::Result<SpawnOutput> {
    let program = program.into();
    let args: Vec<OsString> = args.iter().map(|arg| arg.as_ref().to_owned()).collect();
    block_on_spawn(spawn_logged_with_deadline(
        hub,
        kind,
        program,
        &args,
        options.with_scoped_env(),
        deadline,
    ))
}

fn block_on_spawn(
    future: impl Future<Output = std::io::Result<SpawnOutput>> + Send,
) -> std::io::Result<SpawnOutput> {
    let run = || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        runtime.block_on(future)
    };
    if tokio::runtime::Handle::try_current().is_err() {
        return run();
    }
    // A blocking-pool thread also has a Tokio handle. Use the same safe
    // boundary there rather than rejecting a valid synchronous caller.
    let deadline = crate::operation_deadline::current();
    let span = tracing::Span::current();
    let dispatch = tracing::dispatcher::get_default(Clone::clone);
    let env_overrides = crate::env::overrides();
    let console_scope = super::ProcessConsoleScope::current();
    #[cfg(any(test, feature = "test-support"))]
    let mut ready = TEST_SPAWN_READY.with(|slot| slot.borrow_mut().take());
    #[cfg(test)]
    let post_reap_delay = TEST_POST_REAP_DELAY_MS.with(std::cell::Cell::get);
    let result = std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("gwt-process-spawn".into())
            .spawn_scoped(scope, || {
                tracing::dispatcher::with_default(&dispatch, || {
                    let _span = span.enter();
                    let _deadline =
                        deadline.map(crate::operation_deadline::ScopedOperationDeadline::enter);
                    let _env_overrides = env_overrides.install();
                    let _console_scope = super::ProcessConsoleScope::enter(console_scope);
                    #[cfg(any(test, feature = "test-support"))]
                    TEST_SPAWN_READY.with(|slot| *slot.borrow_mut() = ready.take());
                    #[cfg(test)]
                    TEST_POST_REAP_DELAY_MS.with(|slot| slot.set(post_reap_delay));
                    let result = run();
                    #[cfg(any(test, feature = "test-support"))]
                    {
                        ready = TEST_SPAWN_READY.with(|slot| slot.borrow_mut().take());
                    }
                    result
                })
            })
            .map_err(|error| {
                std::io::Error::new(
                    error.kind(),
                    format!("blocking process spawn thread could not start: {error}"),
                )
            })?
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    });
    #[cfg(any(test, feature = "test-support"))]
    TEST_SPAWN_READY.with(|slot| *slot.borrow_mut() = ready);
    result
}

/// Spawn `program` with `args`, forwarding lines to `hub` and emitting
/// `gwt.process.summary` tracing events at start / end.
pub async fn spawn_logged(
    hub: &ProcessConsoleHub,
    kind: ProcessKind,
    program: impl Into<OsString>,
    args: &[impl AsRef<std::ffi::OsStr>],
    options: SpawnOptions,
) -> std::io::Result<SpawnOutput> {
    spawn_logged_inner(hub, kind, program, args, options, None, true).await
}

/// Spawn a logged child under one absolute deadline.
///
/// The deadline covers process completion and stdout/stderr EOF. On expiry the
/// dedicated process tree is terminated and direct-child reap is attempted
/// within the original deadline. [`ProcessDeadlineExpired`] records whether
/// stopping and reaping the running child were confirmed.
pub async fn spawn_logged_with_deadline(
    hub: &ProcessConsoleHub,
    kind: ProcessKind,
    program: impl Into<OsString>,
    args: &[impl AsRef<std::ffi::OsStr>],
    options: SpawnOptions,
    deadline: Instant,
) -> std::io::Result<SpawnOutput> {
    spawn_logged_inner(hub, kind, program, args, options, Some(deadline), true).await
}

/// Give `gh` the token of the account this process writes with, when that is
/// not the person's (github-identity-separation FR-010, FR-013).
async fn use_github_identity(
    options: &mut SpawnOptions,
    args: &[impl AsRef<std::ffi::OsStr>],
    deadline: Option<Instant>,
) -> std::io::Result<()> {
    let Some(identity) = crate::github_identity::current() else {
        return Ok(());
    };
    let mut call = crate::github_identity::GitHubCall::new(&gh_arg_strings(args));
    if let Some(repository) = &options.github_repository {
        call.repository = Some(repository.clone());
    }
    if call.reads_as_owner {
        return Ok(());
    }
    // Getting a token can ask the credential store and GitHub.
    let asked = tokio::task::spawn_blocking(move || identity.credential(&call));
    let answer = match deadline {
        Some(deadline) => tokio::time::timeout_at(deadline.into(), asked)
            .await
            .map_err(|_| deadline_error(ProcessDeadlineExpired::default()))?,
        None => asked.await,
    }
    .map_err(std::io::Error::other)?
    .map_err(std::io::Error::other)?;
    if let Some(credential) = answer {
        let [first, rest @ ..] = crate::github_identity::TOKEN_VARIABLES;
        options.envs.retain(|(name, _)| {
            !crate::github_identity::TOKEN_VARIABLES
                .iter()
                .any(|own| name == own)
        });
        options.envs.push((first.into(), credential.token.into()));
        options.remove_env.extend(rest.map(OsString::from));
    }
    Ok(())
}

async fn spawn_logged_inner(
    hub: &ProcessConsoleHub,
    kind: ProcessKind,
    program: impl Into<OsString>,
    args: &[impl AsRef<std::ffi::OsStr>],
    mut options: SpawnOptions,
    deadline: Option<Instant>,
    manage_gh_quota: bool,
) -> std::io::Result<SpawnOutput> {
    let preflight_started = Instant::now();
    #[cfg(any(test, feature = "test-support"))]
    let has_ready_hook =
        deadline.is_some() && TEST_SPAWN_READY.with(|slot| slot.borrow().is_some());
    let expired = deadline.is_some_and(|deadline| Instant::now() >= deadline);
    #[cfg(any(test, feature = "test-support"))]
    let expired = expired && !has_ready_hook;
    if expired {
        trace_pm_worktree_list_stage(
            &options,
            "worktree-list.preflight",
            preflight_started,
            deadline,
            false,
        );
        return Err(deadline_error(ProcessDeadlineExpired::default()));
    }
    // Issue #3675 AC-2: in test builds (armed via
    // `forbid_unsandboxed_gh_spawns_for_tests`), a `gh` spawn with no sandbox
    // marker in the environment is refused before it can reach the real
    // GitHub API — and before the quota gate, so a refusal never depends on
    // (or pollutes) quota state.
    if matches!(kind, ProcessKind::Gh) {
        if let Some(detail) = super::gh_guard::unsandboxed_gh_denial(&options.label) {
            tracing::warn!(
                target: SUMMARY_TARGET,
                kind = kind.as_str(),
                label = %options.label,
                detail = %detail,
                "gh call refused: unsandboxed spawn in a guarded test build"
            );
            return Err(std::io::Error::other(detail));
        }
    }
    if matches!(kind, ProcessKind::Gh) {
        use_github_identity(&mut options, args, deadline).await?;
    }
    // Issue #3604 AC-3: an exhausted GitHub budget refuses the call here, so a
    // rate-limited window stops producing spawns, log noise, and generic
    // "network error" reports until its measured reset passes. Issue #3928
    // AC-1: the window another process persisted counts too, so a fresh
    // gwtd does not re-spawn into the secondary limit the last one just hit.
    let gh_quota =
        (manage_gh_quota && matches!(kind, ProcessKind::Gh)).then(|| gh_arg_strings(args));
    if let Some(args) = &gh_quota {
        let ledger = crate::github_budget::BudgetLedger::global();
        let now = crate::timestamp::UtcTimestamp::now();
        if let Some(detail) = crate::github_budget::suppressed_spawn_detail(
            crate::github_quota::global(),
            &ledger,
            args,
            now,
        ) {
            tracing::warn!(
                target: SUMMARY_TARGET,
                kind = kind.as_str(),
                label = %options.label,
                detail = %detail,
                "gh call suppressed: GitHub budget exhausted"
            );
            return Err(std::io::Error::other(detail));
        }
        // Issue #3891 AC-3: count the spend in the machine-local ledger so
        // the per-minute (secondary) limit can be approximated across the
        // short-lived gwtd processes that share this account. Issue #3928
        // AC-4: with its source, so the count can be broken down by caller.
        let source = match options.github_caller.as_deref() {
            Some(caller) => crate::github_budget::spawn_source_for_caller(args, caller),
            None => crate::github_budget::spawn_source(args),
        };
        ledger.record_gh_spawn(args, &source, now);
    }
    let program = program.into();
    let spawn_id = SPAWN_ID.fetch_add(1, Ordering::Relaxed);
    let started_at = Instant::now();
    if matches!(kind, ProcessKind::Git) {
        // Issue #3629 AC-7: feed the per-thread git spawn counter so "must
        // not spawn git" regression assertions cover this route too.
        crate::process::note_thread_git_spawn();
    }

    trace_process_start(kind, spawn_id, &options, &program);

    // SPEC-2809 (revised) — push the command line as a banner so the
    // Console window shows e.g. `$ gh pr list ...` instead of an opaque
    // `spawn_id` marker. The synthetic line uses the kind's hub so a
    // gh / docker / runner spawn lands under the right tab.
    if options.forward_output {
        push_command_banner_to_hub(
            hub,
            kind,
            spawn_id,
            &options.label,
            options.current_dir.as_deref(),
        );
    }

    let mut request = crate::process::ProcessPlanRequest::new(&program)
        .args(args.iter().map(|arg| arg.as_ref()))
        .inherit_env(options.inherit_env);
    if let Some(dir) = &options.current_dir {
        request = request.current_dir(dir);
    }
    for (key, value) in &options.envs {
        request = request.env(key, value);
    }
    for key in &options.remove_env {
        request = request.env_remove(key);
    }
    let mut command = match crate::process::resolved_tokio_command(request) {
        Ok(command) => command,
        Err(error) => {
            let error = process_resolution_io_error(error);
            finish_failed_launch(
                hub,
                kind,
                spawn_id,
                &options.label,
                started_at,
                &error,
                options.forward_output,
            );
            return Err(error);
        }
    };
    command.stdin(Stdio::null());
    command.stdout(if options.capture_stdout {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    command.stderr(if options.capture_stderr {
        Stdio::piped()
    } else {
        Stdio::null()
    });

    let mut process_tree = match ChildProcessTree::prepare(
        &mut command,
        deadline.is_some(),
        options.allow_resident_descendant,
    ) {
        Ok(process_tree) => process_tree,
        Err(error) => {
            finish_failed_launch(
                hub,
                kind,
                spawn_id,
                &options.label,
                started_at,
                &error,
                options.forward_output,
            );
            return Err(error);
        }
    };

    let spawn_started = Instant::now();
    let spawned = command.spawn();
    trace_pm_worktree_list_stage(
        &options,
        "worktree-list.spawn",
        spawn_started,
        deadline,
        spawned.is_ok(),
    );
    let mut child = match spawned {
        Ok(child) => child,
        Err(error) => {
            finish_failed_launch(
                hub,
                kind,
                spawn_id,
                &options.label,
                started_at,
                &error,
                options.forward_output,
            );
            return Err(error);
        }
    };
    if let Some(pid) = deadline.and_then(|_| child.id()) {
        if let Err(error) = process_tree.after_spawn(pid) {
            let _ = cleanup_child_process(&mut process_tree, &mut child, deadline).await;
            finish_failed_launch(
                hub,
                kind,
                spawn_id,
                &options.label,
                started_at,
                &error,
                options.forward_output,
            );
            return Err(error);
        }
    }
    #[cfg(any(test, feature = "test-support"))]
    let ready_hook = deadline.and_then(|_| TEST_SPAWN_READY.with(|slot| slot.borrow_mut().take()));
    #[cfg(any(test, feature = "test-support"))]
    let mut stopped_at_ready = None;
    #[cfg(any(test, feature = "test-support"))]
    let deadline = match ready_hook {
        Some((ReadyBudget::Shared(budget), ready)) => {
            ready();
            // test-hygiene: allow-wall-clock-deadline test seam: the shared budget starts at observed readiness so fixture startup is never charged to it
            Some(Instant::now() + budget)
        }
        Some((ReadyBudget::StopAtReadiness { cleanup }, ready)) => {
            ready();
            let ready_at = Instant::now();
            stopped_at_ready = Some(ready_at);
            // test-hygiene: allow-wall-clock-deadline test seam: collection already expired at readiness; the caller's window bounds only real cleanup
            Some(ready_at + cleanup)
        }
        None => deadline,
    };
    #[cfg(not(any(test, feature = "test-support")))]
    let stopped_at_ready = None;
    let collection_deadline =
        stopped_at_ready.or_else(|| deadline.map(deadline_before_cleanup_reserve));
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let forward_output = options.forward_output;
    let wait_started = Instant::now();
    let collected = {
        let collect = async {
            let stdout_future = async move {
                Ok::<_, std::io::Error>(match stdout {
                    Some(stdout) => {
                        forward_stream(
                            stdout,
                            hub.clone(),
                            kind,
                            spawn_id,
                            ProcessStream::Stdout,
                            forward_output,
                        )
                        .await
                    }
                    None => (String::new(), 0),
                })
            };
            let stderr_future = async move {
                Ok::<_, std::io::Error>(match stderr {
                    Some(stderr) => {
                        forward_stream(
                            stderr,
                            hub.clone(),
                            kind,
                            spawn_id,
                            ProcessStream::Stderr,
                            forward_output,
                        )
                        .await
                    }
                    None => (String::new(), 0),
                })
            };
            tokio::try_join!(child.wait(), stdout_future, stderr_future)
        };
        tokio::pin!(collect);
        match collection_deadline {
            Some(deadline) => tokio::time::timeout_at(deadline.into(), &mut collect)
                .await
                .ok(),
            None => Some(collect.await),
        }
    };
    trace_pm_worktree_list_stage(
        &options,
        "worktree-list.wait",
        wait_started,
        deadline,
        matches!(&collected, Some(Ok(_))),
    );

    let Some(collected) = collected else {
        let child_was_running = matches!(child.try_wait(), Ok(None));
        let stop_requested = child_was_running && request_deadline_child_stop(&mut child);
        let cleanup = cleanup_child_process(&mut process_tree, &mut child, deadline).await;
        if !cleanup.completed {
            trace_cleanup_grace_exceeded(spawn_id, options.forward_output);
        }
        let duration_ms = started_at.elapsed().as_millis() as u64;
        if options.forward_output {
            push_command_summary_to_hub(hub, kind, spawn_id, &options.label, None, duration_ms);
        }
        trace_process_end(
            kind,
            spawn_id,
            &options,
            None,
            duration_ms,
            0,
            0,
            false,
            true,
        );
        return Err(deadline_error(ProcessDeadlineExpired {
            child_was_running,
            stop_requested,
            exit_status: if cleanup.completed {
                cleanup.exit_status
            } else {
                None
            },
        }));
    };
    let (status, (stdout, stdout_lines), (stderr, stderr_lines)) = match collected {
        Ok(collected) => collected,
        Err(error) => {
            if !cleanup_child_process(&mut process_tree, &mut child, deadline)
                .await
                .completed
            {
                trace_cleanup_grace_exceeded(spawn_id, options.forward_output);
            }
            finish_failed_launch(
                hub,
                kind,
                spawn_id,
                &options.label,
                started_at,
                &error,
                options.forward_output,
            );
            return Err(error);
        }
    };
    if let Err(error) = process_tree.release_without_termination() {
        finish_failed_launch(
            hub,
            kind,
            spawn_id,
            &options.label,
            started_at,
            &error,
            options.forward_output,
        );
        return Err(error);
    }

    let duration_ms = started_at.elapsed().as_millis() as u64;
    let exit_code = status.code();

    if options.forward_output {
        push_command_summary_to_hub(hub, kind, spawn_id, &options.label, exit_code, duration_ms);
    }
    trace_process_end(
        kind,
        spawn_id,
        &options,
        exit_code,
        duration_ms,
        stdout_lines,
        stderr_lines,
        status.success(),
        false,
    );

    let stderr = if let Some(gh_args) = &gh_quota {
        reconcile_github_quota(
            hub,
            &program,
            &options,
            gh_args,
            status.success(),
            stderr,
            deadline,
        )
        .await
    } else {
        stderr
    };

    Ok(SpawnOutput {
        exit_code,
        stdout,
        stderr,
        stdout_lines,
        stderr_lines,
    })
}

fn trace_pm_worktree_list_stage(
    options: &SpawnOptions,
    stage: &'static str,
    started: Instant,
    deadline: Option<Instant>,
    success: bool,
) {
    if options.label == "git worktree list --porcelain" {
        let remaining_budget_ms =
            deadline.map(|deadline| deadline.saturating_duration_since(started).as_millis() as u64);
        tracing::info!(
            target: "gwt.pm.refresh", stage,
            duration_ms = started.elapsed().as_secs_f64() * 1000.0,
            ?remaining_budget_ms, success, "PM refresh stage"
        );
    }
}

fn gh_arg_strings(args: &[impl AsRef<std::ffi::OsStr>]) -> Vec<String> {
    args.iter()
        .map(|arg| arg.as_ref().to_string_lossy().into_owned())
        .collect()
}

/// Issue #3604 AC-1 / AC-2: turn a bare `gh` rate-limit refusal into an
/// identified failure that carries its reset window, and remember the window so
/// the pre-spawn gate can suppress the calls that would follow it.
///
/// `gh` never prints the reset time, so the window comes from `gh api
/// rate_limit` — a free endpoint that spends neither budget, which is also why
/// this reconcile is a structural no-op for [`crate::github_quota::GitHubQuota::Free`]
/// argv and therefore cannot recurse.
async fn reconcile_github_quota(
    hub: &ProcessConsoleHub,
    program: &OsString,
    options: &SpawnOptions,
    args: &[String],
    success: bool,
    stderr: String,
    deadline: Option<Instant>,
) -> String {
    use crate::github_quota::{self, GitHubQuota};

    let quota = github_quota::classify_gh_args(args);
    settle_sign_in(options, quota, success, &stderr);
    if quota == GitHubQuota::Free {
        return stderr;
    }
    if success {
        // The budget answered, so any recorded block over-estimated its window
        // — in this process and, Issue #3928, in the persisted schedule too.
        github_quota::global().record_success(quota);
        crate::github_budget::BudgetLedger::global().clear_block(quota);
        return stderr;
    }
    if !github_quota::is_rate_limit_stderr(&stderr) {
        return stderr;
    }

    let now = crate::timestamp::UtcTimestamp::now();
    let probe = probe_rate_limit(hub, program, options, quota, deadline).await;
    // Issue #3891: the refusal is also visible to the next process, which can
    // then throttle its non-essential reads instead of re-discovering it.
    // Issue #3928 AC-1: the ledger owns the window's length (exponential per
    // consecutive refusal), so the gate and the report use what it returns.
    let block = crate::github_budget::BudgetLedger::global()
        .record_block(&github_quota::block_from_probe(quota, probe, now), now);
    let annotated = github_quota::annotate_rate_limited_stderr(&block, &stderr, now);
    github_quota::global().record_exhaustion(block);
    annotated
}

/// Remember what this call showed about the person's own sign-in. A call with
/// another token, a GitHub App's or the environment's, shows nothing.
fn settle_sign_in(
    options: &SpawnOptions,
    quota: crate::github_quota::GitHubQuota,
    success: bool,
    stderr: &str,
) {
    use crate::{github_budget::BudgetLedger, github_identity::TOKEN_VARIABLES, github_sign_in};

    let given = options
        .envs
        .iter()
        .any(|(name, _)| TOKEN_VARIABLES.iter().any(|own| name == own));
    if given || github_sign_in::environment_has_token() {
        return;
    }
    if !success {
        github_sign_in::refused(&BudgetLedger::global(), stderr);
    } else if quota != crate::github_quota::GitHubQuota::Free {
        // `gh` answers some calls without asking GitHub.
        github_sign_in::accepted(&BudgetLedger::global());
    }
}

async fn probe_rate_limit(
    hub: &ProcessConsoleHub,
    program: &OsString,
    options: &SpawnOptions,
    quota: crate::github_quota::GitHubQuota,
    deadline: Option<Instant>,
) -> Option<crate::github_quota::RateLimitBlock> {
    let mut probe_options = SpawnOptions::new("gh api rate_limit").forward_output(false);
    if let Some(dir) = &options.current_dir {
        probe_options = probe_options.current_dir(dir.clone());
    }
    // Boxed so the (runtime-unreachable) self-reference stays finitely sized.
    let output = Box::pin(spawn_logged_inner(
        hub,
        ProcessKind::Gh,
        program.clone(),
        crate::github_quota::RATE_LIMIT_PROBE_ARGS,
        probe_options,
        // The probe must not outlive its caller's operation budget: a scan
        // stage that already ran out of time cannot afford one more spawn.
        deadline,
        true,
    ))
    .await
    .ok()?;
    if !output.success() {
        return None;
    }
    let now = crate::timestamp::UtcTimestamp::now();
    if let Some(snapshot) = crate::github_budget::parse_rate_limit_probe_all(&output.stdout, now) {
        crate::github_budget::BudgetLedger::global().record_probe(&snapshot);
    }
    crate::github_quota::parse_rate_limit_probe(&output.stdout, quota)
}

fn trace_process_start(
    kind: ProcessKind,
    spawn_id: u64,
    options: &SpawnOptions,
    program: &std::ffi::OsStr,
) {
    if options.forward_output {
        tracing::info!(
            target: SUMMARY_TARGET,
            kind = kind.as_str(),
            spawn_id,
            label = %options.label,
            program = %program.to_string_lossy(),
            phase = "start",
            "process start",
        );
    } else {
        // Silent process execution is intentionally invisible to every UI
        // surface. Keep only non-sensitive correlation metadata at Debug.
        tracing::debug!(
            target: SUMMARY_TARGET,
            kind = kind.as_str(),
            spawn_id,
            phase = "start",
            "silent process start",
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn trace_process_end(
    kind: ProcessKind,
    spawn_id: u64,
    options: &SpawnOptions,
    exit_code: Option<i32>,
    duration_ms: u64,
    stdout_lines: u64,
    stderr_lines: u64,
    success: bool,
    timed_out: bool,
) {
    if options.forward_output {
        tracing::info!(
            target: SUMMARY_TARGET,
            kind = kind.as_str(),
            spawn_id,
            label = %options.label,
            phase = "end",
            exit_code = exit_code.map(i64::from),
            duration_ms,
            stdout_lines,
            stderr_lines,
            success,
            timed_out,
            "process end",
        );
    } else {
        tracing::debug!(
            target: SUMMARY_TARGET,
            kind = kind.as_str(),
            spawn_id,
            phase = "end",
            exit_code = exit_code.map(i64::from),
            duration_ms,
            success,
            timed_out,
            "silent process end",
        );
    }
}

fn trace_cleanup_grace_exceeded(spawn_id: u64, forward_output: bool) {
    if forward_output {
        tracing::warn!(
            target: SUMMARY_TARGET,
            spawn_id,
            cleanup_grace_ms = PROCESS_CLEANUP_GRACE.as_millis() as u64,
            "process cleanup exceeded its grace period",
        );
    } else {
        tracing::debug!(
            target: SUMMARY_TARGET,
            spawn_id,
            "silent process cleanup exceeded its grace period",
        );
    }
}

fn push_command_banner_to_hub(
    hub: &ProcessConsoleHub,
    kind: ProcessKind,
    spawn_id: u64,
    label: &str,
    current_dir: Option<&std::path::Path>,
) {
    let banner = match current_dir {
        Some(dir) => format!("$ {label} (cwd={})", dir.display()),
        None => format!("$ {label}"),
    };
    hub.push(
        ProcessLine::new(kind, spawn_id, ProcessStream::Stdout, banner)
            .with_part(ProcessLinePart::Command),
    );
}

fn push_command_summary_to_hub(
    hub: &ProcessConsoleHub,
    kind: ProcessKind,
    spawn_id: u64,
    label: &str,
    exit_code: Option<i32>,
    duration_ms: u64,
) {
    if kind == ProcessKind::Git {
        crate::process::notify_git_command_finished(label, duration_ms);
    }
    let exit = exit_code.map_or_else(|| "?".to_string(), |code| code.to_string());
    hub.push(
        ProcessLine::new(
            kind,
            spawn_id,
            ProcessStream::Stdout,
            format!("→ exit={exit} ({duration_ms}ms)"),
        )
        .with_part(ProcessLinePart::End {
            exit_code,
            duration_ms,
        }),
    );
}

fn finish_failed_launch(
    hub: &ProcessConsoleHub,
    kind: ProcessKind,
    spawn_id: u64,
    label: &str,
    started_at: Instant,
    error: &std::io::Error,
    forward_output: bool,
) {
    let duration_ms = started_at.elapsed().as_millis() as u64;
    if forward_output {
        hub.push(ProcessLine::new(
            kind,
            spawn_id,
            ProcessStream::Stderr,
            redact::redact_line(&format!("process launch failed: {error}")),
        ));
        push_command_summary_to_hub(hub, kind, spawn_id, label, None, duration_ms);
        tracing::info!(
            target: SUMMARY_TARGET,
            kind = kind.as_str(),
            spawn_id = spawn_id,
            label = %label,
            phase = "end",
            exit_code = Option::<i64>::None,
            duration_ms = duration_ms,
            stdout_lines = 0_u64,
            stderr_lines = 1_u64,
            success = false,
            error = %error,
            "process end",
        );
    } else {
        tracing::debug!(
            target: SUMMARY_TARGET,
            kind = kind.as_str(),
            spawn_id,
            phase = "end",
            duration_ms,
            success = false,
            "silent process launch failed",
        );
    }
}

fn process_resolution_io_error(error: crate::process::ProcessResolveFailure) -> std::io::Error {
    let kind = match error.kind {
        crate::process::ProcessResolveFailureKind::NotFound => std::io::ErrorKind::NotFound,
        crate::process::ProcessResolveFailureKind::UnsafeExecutable => {
            std::io::ErrorKind::PermissionDenied
        }
    };
    std::io::Error::new(kind, error)
}

fn deadline_error(evidence: ProcessDeadlineExpired) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::TimedOut, evidence)
}

fn request_deadline_child_stop(child: &mut tokio::process::Child) -> bool {
    #[cfg(unix)]
    {
        child.start_kill().is_ok()
    }
    #[cfg(windows)]
    {
        child.raw_handle().is_some_and(|handle| {
            // SAFETY: Tokio owns this live process handle for the duration of
            // the call. A distinct exit code separates our stop from exit(1).
            unsafe {
                windows::Win32::System::Threading::TerminateProcess(
                    windows::Win32::Foundation::HANDLE(handle),
                    DEADLINE_TERMINATION_EXIT_CODE,
                )
                .is_ok()
            }
        })
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = child;
        false
    }
}

fn deadline_termination_status(status: &ExitStatus) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        status.signal() == Some(libc::SIGKILL)
    }
    #[cfg(windows)]
    {
        status.code() == Some(DEADLINE_TERMINATION_EXIT_CODE as i32)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = status;
        false
    }
}

fn deadline_before_cleanup_reserve(deadline: Instant) -> Instant {
    let now = Instant::now();
    let remaining = deadline.saturating_duration_since(now);
    let reserve = remaining.mul_f32(0.25).min(PROCESS_CLEANUP_GRACE);
    deadline
        .checked_sub(reserve)
        .map(|candidate| candidate.max(now))
        .unwrap_or(now)
}

struct CleanupOutcome {
    completed: bool,
    exit_status: Option<ExitStatus>,
}

async fn cleanup_child_process(
    process_tree: &mut ChildProcessTree,
    child: &mut tokio::process::Child,
    deadline: Option<Instant>,
) -> CleanupOutcome {
    match deadline {
        Some(deadline) => {
            cleanup_child_process_after_tree_termination_until(
                deadline,
                process_tree.terminate(),
                child,
            )
            .await
        }
        None => {
            cleanup_child_process_after_tree_termination(
                PROCESS_CLEANUP_GRACE,
                process_tree.terminate(),
                child,
            )
            .await
        }
    }
}

async fn cleanup_child_process_after_tree_termination<F>(
    grace: Duration,
    tree_termination: F,
    child: &mut tokio::process::Child,
) -> CleanupOutcome
where
    F: Future<Output = ()>,
{
    let mut exit_status = None;
    let completed = run_cleanup_with_grace(grace, async {
        tree_termination.await;
        let _ = child.start_kill();
        exit_status = child.wait().await.ok();
        test_post_reap_delay().await;
    })
    .await;
    CleanupOutcome {
        completed,
        exit_status,
    }
}

async fn cleanup_child_process_after_tree_termination_until<F>(
    deadline: Instant,
    tree_termination: F,
    child: &mut tokio::process::Child,
) -> CleanupOutcome
where
    F: Future<Output = ()>,
{
    let mut exit_status = None;
    let completed = run_cleanup_until(deadline, async {
        tree_termination.await;
        let _ = child.start_kill();
        exit_status = child.wait().await.ok();
        test_post_reap_delay().await;
    })
    .await;
    CleanupOutcome {
        completed,
        exit_status,
    }
}

#[cfg(test)]
async fn test_post_reap_delay() {
    let delay_ms = TEST_POST_REAP_DELAY_MS.with(std::cell::Cell::get);
    if delay_ms > 0 {
        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
    }
}

#[cfg(not(test))]
async fn test_post_reap_delay() {}

async fn run_cleanup_with_grace<F>(grace: Duration, cleanup: F) -> bool
where
    F: Future<Output = ()>,
{
    tokio::time::timeout(grace, cleanup).await.is_ok()
}

async fn run_cleanup_until<F>(deadline: Instant, cleanup: F) -> bool
where
    F: Future<Output = ()>,
{
    tokio::time::timeout_at(deadline.into(), cleanup)
        .await
        .is_ok()
}

struct ChildProcessTree {
    #[cfg(unix)]
    pid: Option<u32>,
    #[cfg(windows)]
    job: Option<crate::process_tree::WindowsJobObject>,
    #[cfg(not(any(unix, windows)))]
    pid: Option<u32>,
}

impl ChildProcessTree {
    #[cfg_attr(not(windows), allow(unused_variables))]
    fn prepare(
        command: &mut TokioCommand,
        deadline_enabled: bool,
        allow_resident_descendant: bool,
    ) -> std::io::Result<Self> {
        if deadline_enabled {
            command.kill_on_drop(true);
        }
        #[cfg(unix)]
        {
            if deadline_enabled {
                command.process_group(0);
            }
            Ok(Self { pid: None })
        }
        #[cfg(windows)]
        {
            let job = if deadline_enabled {
                let job = if allow_resident_descendant {
                    crate::process_tree::WindowsJobObject::new_allowing_breakaway()
                } else {
                    crate::process_tree::WindowsJobObject::new()
                }
                .map_err(windows_job_io_error)?;
                crate::process_tree::WindowsJobObject::configure_suspended(command.as_std_mut());
                Some(job)
            } else {
                None
            };
            Ok(Self { job })
        }
        #[cfg(not(any(unix, windows)))]
        {
            Ok(Self { pid: None })
        }
    }

    fn after_spawn(&mut self, pid: u32) -> std::io::Result<()> {
        #[cfg(unix)]
        {
            self.pid = Some(pid);
            Ok(())
        }
        #[cfg(windows)]
        {
            self.job
                .as_mut()
                .expect("deadline process owns a Windows Job")
                .assign_and_resume(pid)
                .map_err(windows_job_io_error)
        }
        #[cfg(not(any(unix, windows)))]
        {
            self.pid = Some(pid);
            Ok(())
        }
    }

    async fn terminate(&mut self) {
        #[cfg(unix)]
        if let Some(pid) = self.pid.take() {
            terminate_process_tree(pid).await;
        }
        #[cfg(windows)]
        if let Some(mut job) = self.job.take() {
            let _ = job.terminate();
        }
        #[cfg(not(any(unix, windows)))]
        if let Some(pid) = self.pid.take() {
            terminate_process_tree(pid).await;
        }
    }

    fn terminate_on_drop(&mut self) {
        #[cfg(unix)]
        if let Some(pid) = self.pid.take() {
            terminate_process_tree_on_drop(pid);
        }
        #[cfg(windows)]
        if let Some(mut job) = self.job.take() {
            let _ = job.terminate();
        }
        #[cfg(not(any(unix, windows)))]
        if let Some(pid) = self.pid.take() {
            terminate_process_tree_on_drop(pid);
        }
    }

    fn release_without_termination(&mut self) -> std::io::Result<()> {
        #[cfg(unix)]
        {
            self.pid = None;
            Ok(())
        }
        #[cfg(windows)]
        {
            if let Some(job) = self.job.take() {
                job.release_without_termination()
                    .map_err(windows_job_io_error)?;
            }
            Ok(())
        }
        #[cfg(not(any(unix, windows)))]
        {
            self.pid = None;
            Ok(())
        }
    }
}

impl Drop for ChildProcessTree {
    fn drop(&mut self) {
        self.terminate_on_drop();
    }
}

#[cfg(unix)]
async fn terminate_process_tree(pid: u32) {
    terminate_process_tree_on_drop(pid);
}

#[cfg(unix)]
fn terminate_process_tree_on_drop(pid: u32) {
    let process_group = -(pid as libc::pid_t);
    // SAFETY: the deadline command was placed in its own process group and a
    // negative pid targets only that group.
    unsafe {
        libc::kill(process_group, libc::SIGKILL);
    }
}

#[cfg(not(any(unix, windows)))]
async fn terminate_process_tree(_pid: u32) {}

#[cfg(not(any(unix, windows)))]
fn terminate_process_tree_on_drop(_pid: u32) {}

#[cfg(windows)]
fn windows_job_io_error(error: crate::process_tree::WindowsJobError) -> std::io::Error {
    std::io::Error::other(error)
}

async fn forward_stream<R>(
    mut reader: R,
    hub: ProcessConsoleHub,
    kind: ProcessKind,
    spawn_id: u64,
    stream: ProcessStream,
    forward_output: bool,
) -> (String, u64)
where
    R: AsyncRead + Unpin,
{
    let mut bytes = Vec::with_capacity(4096);
    if reader.read_to_end(&mut bytes).await.is_err() {
        // Fall through; whatever we collected so far is still useful.
    }
    // Hold the caller-facing buffer as the raw text exactly as the
    // child wrote it. `gh auth token` needs the secret to land in the
    // caller's hands unchanged.
    let buf = String::from_utf8_lossy(&bytes).into_owned();

    // Split for the hub: newlines AND carriage returns are treated as
    // line boundaries (the latter so that `docker pull` / `git clone`
    // progress bars surface as discrete entries rather than one giant
    // string). Empty fragments are dropped — they only mark boundary
    // adjacency, not content.
    let mut total_lines: u64 = 0;
    if forward_output {
        for piece in buf.split(['\n', '\r']) {
            if piece.is_empty() {
                continue;
            }
            // SPEC-2809 FR-008 — ANSI strip then redaction for hub-facing
            // text. The caller-facing `buf` keeps the raw bytes so
            // `gh auth token` and other secret-handling helpers still
            // receive the original value.
            let stripped = super::strip_ansi::strip_ansi(piece);
            let redacted = redact::redact_line(&stripped);
            hub.push(ProcessLine::new(kind, spawn_id, stream, redacted));
            total_lines += 1;
        }
    }
    (buf, total_lines)
}

#[cfg(test)]
mod tests {
    fn assert_blocking_spawns_succeed() {
        let hub = ProcessConsoleHub::new();
        let (program, args) = echo_command();
        let out = spawn_logged_blocking(
            &hub,
            ProcessKind::Git,
            &program,
            &args,
            SpawnOptions::new("runtime boundary echo"),
        )
        .expect("sync spawn is safe");
        assert!(out.success());
        assert!(out.stdout.contains("hello world"));
        let out = spawn_logged_blocking_with_deadline(
            &hub,
            ProcessKind::Git,
            &program,
            &args,
            SpawnOptions::new("runtime boundary deadline echo"),
            // test-hygiene: allow-wall-clock-deadline Bound real process completion; captured output, not elapsed time, determines the verdict.
            Instant::now() + QUICK_PROCESS_FIXTURE_BUDGET,
        )
        .expect("explicit deadline spawn is safe");
        assert!(out.success());
    }

    #[test]
    fn blocking_spawns_are_safe_inside_current_thread_runtime() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async { assert_blocking_spawns_succeed() });
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn blocking_spawns_are_safe_inside_multithread_runtime() {
        assert_blocking_spawns_succeed();
        tokio::task::spawn_blocking(assert_blocking_spawns_succeed)
            .await
            .expect("blocking pool callers stay supported");
    }

    #[tokio::test]
    async fn blocking_spawns_preserve_ambient_deadlines_inside_runtime() {
        let _deadline = crate::operation_deadline::ScopedOperationDeadline::enter(Instant::now());
        let options = SpawnOptions::new("expired runtime boundary");
        let args: &[&str] = &[];
        let error = spawn_logged_blocking(
            &ProcessConsoleHub::new(),
            ProcessKind::Git,
            "must-not-start",
            args,
            options.clone(),
        )
        .expect_err("ambient expiry must prevent spawning");
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        let error = capture_gh_blocking("must-not-start", args, options)
            .expect_err("quota-owner capture preserves the same deadline");
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
    }

    #[test]
    fn blocking_spawns_preserve_scoped_tracing_dispatch() {
        // Keep interest dynamic when a subscriber-free sibling first registers a callsite.
        let _interest_guard = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
        let trace = CapturedTrace::default();
        let subscriber = tracing_subscriber::fmt()
            .without_time()
            .with_ansi(false)
            .with_writer(trace.clone())
            .finish();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        tracing::subscriber::with_default(subscriber, || {
            // In a fresh test process, a subscriber-free sibling registers the
            // shared callsites first while this scoped subscriber is alive.
            std::thread::spawn(assert_blocking_spawns_succeed)
                .join()
                .unwrap();
            assert!(trace.contents().is_empty());
            runtime.block_on(async { assert_blocking_spawns_succeed() });
        });
        assert!(trace.contents().contains("runtime boundary echo"));
        assert!(trace.contents().contains("runtime boundary deadline echo"));
    }

    #[test]
    fn git_completion_observer_covers_both_summary_paths_only_for_git() {
        thread_local! {
            static OBSERVED: std::cell::RefCell<Vec<(String, u64)>> = const { std::cell::RefCell::new(Vec::new()) };
        }
        fn observe(label: &str, duration_ms: u64) {
            OBSERVED.with(|observed| observed.borrow_mut().push((label.to_string(), duration_ms)));
        }
        crate::process::set_git_command_observer(observe);
        std::thread::spawn(|| {
            let hub = ProcessConsoleHub::new();
            crate::process::push_command_summary_to_hub(
                ProcessKind::Git,
                1,
                "git rev-parse --git-common-dir",
                Some(0),
                120,
            );
            push_command_summary_to_hub(&hub, ProcessKind::Git, 2, "git status", Some(0), 340);
            crate::process::push_command_summary_to_hub(
                ProcessKind::Docker,
                3,
                "docker ps",
                Some(0),
                500,
            );
            push_command_summary_to_hub(&hub, ProcessKind::Docker, 4, "docker ps", Some(0), 500);
            OBSERVED.with(|observed| {
                assert_eq!(
                    *observed.borrow(),
                    vec![
                        ("git rev-parse --git-common-dir".to_string(), 120),
                        ("git status".to_string(), 340)
                    ]
                )
            });
        })
        .join()
        .unwrap();
    }

    use std::ffi::OsString;
    use std::io::Write;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use super::*;

    /// Budget for a process that should finish immediately.
    ///
    /// The full Windows crate suite starts many subprocesses concurrently, and
    /// llvm-cov adds enough startup overhead for a `cmd /C echo` fixture to
    /// exceed the previous two-second budget. The observed full-suite failure
    /// crossed two seconds while the focused fixture completed in 70ms. This
    /// gives immediate commands room to start. The timeout behavior is covered
    /// by dedicated tests with deliberately short deadlines.
    const QUICK_PROCESS_FIXTURE_BUDGET: Duration = Duration::from_secs(15);

    /// Upper bound proving a 60-second fixture was stopped before it completed
    /// naturally. This is intentionally much larger than the 150ms operation
    /// deadline: synchronous process startup cannot be preempted and took 2.45s
    /// in the full Windows suite, so a tighter wall-clock assertion tests host
    /// load instead of scoped-deadline propagation.
    const FINITE_SLEEP_TERMINATION_BOUND: Duration = Duration::from_secs(30);

    #[cfg(unix)]
    #[test]
    fn readiness_hook_survives_a_failed_spawn_before_retry() {
        let directory = tempfile::tempdir().unwrap();
        let ready_count = Arc::new(AtomicU64::new(0));
        let observed = Arc::clone(&ready_count);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            with_spawn_ready_for_tests(
                QUICK_PROCESS_FIXTURE_BUDGET,
                move || {
                    observed.fetch_add(1, Ordering::SeqCst);
                },
                || {
                    let hub = ProcessConsoleHub::new();
                    let spawn = |program: &std::ffi::OsStr| {
                        spawn_logged_blocking_with_deadline(
                            &hub,
                            ProcessKind::Docker,
                            program,
                            &["-c", "exit 0"],
                            SpawnOptions::new("readiness retry").forward_output(false),
                            // The readiness hook starts the budget after a child spawns.
                            Instant::now(),
                        )
                    };
                    let error = spawn(directory.path().join("missing").as_os_str()).unwrap_err();
                    assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
                    assert_eq!(ready_count.load(Ordering::SeqCst), 0);
                    assert!(spawn(std::ffi::OsStr::new("/bin/sh")).unwrap().success());
                    assert_eq!(ready_count.load(Ordering::SeqCst), 1);
                },
            )
        });
    }

    struct PostReapDelayGuard(u64);

    impl PostReapDelayGuard {
        fn set(delay: Duration) -> Self {
            let previous = TEST_POST_REAP_DELAY_MS.with(|slot| {
                let previous = slot.get();
                slot.set(delay.as_millis() as u64);
                previous
            });
            Self(previous)
        }
    }

    impl Drop for PostReapDelayGuard {
        fn drop(&mut self) {
            TEST_POST_REAP_DELAY_MS.with(|slot| slot.set(self.0));
        }
    }

    #[derive(Clone, Default)]
    struct CapturedTrace(Arc<Mutex<Vec<u8>>>);

    impl CapturedTrace {
        fn contents(&self) -> String {
            String::from_utf8_lossy(
                &self
                    .0
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            )
            .into_owned()
        }
    }

    impl Write for CapturedTrace {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl<'writer> tracing_subscriber::fmt::MakeWriter<'writer> for CapturedTrace {
        type Writer = Self;

        fn make_writer(&'writer self) -> Self::Writer {
            self.clone()
        }
    }

    /// Every place a command is shown in: the log and the Console.
    #[test]
    fn a_command_is_shown_without_the_secrets_in_it() {
        let secret = "not-a-real-one";
        let url = format!("https://name:{secret}@host.invalid/owner/repo.git");
        let trace = CapturedTrace::default();
        let subscriber = tracing_subscriber::fmt()
            .without_time()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(trace.clone())
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            // `check-ref-format` reads no repository and contacts nobody.
            let args = ["check-ref-format", url.as_str()];
            crate::process::run_git_logged(&args, None).unwrap();
            crate::process::run_git_logged_with_stdin(&args, None, b"").unwrap();
            spawn_logged_blocking(
                &crate::process_console::global(),
                ProcessKind::Git,
                "git",
                &args,
                SpawnOptions::new(format!("git {}", args.join(" "))),
            )
            .unwrap();
        });
        let mut shown = trace.contents();
        // Another test's subscriber can switch single events off, so the number
        // of them is not fixed; none may show the secret.
        assert!(shown.contains("check-ref-format"), "{shown}");
        for line in crate::process_console::global().snapshot_kind(ProcessKind::Git) {
            shown.push_str(&line.message);
        }
        assert!(!shown.contains(secret), "{shown}");
        assert!(shown.contains("host.invalid/owner/repo.git"), "{shown}");
    }

    #[tokio::test(start_paused = true)]
    async fn cleanup_future_is_abandoned_after_grace() {
        let completed = run_cleanup_with_grace(
            Duration::from_millis(100),
            tokio::time::sleep(Duration::from_secs(1)),
        )
        .await;

        assert!(!completed, "stalled cleanup must report incomplete");
    }

    #[tokio::test]
    async fn stalled_tree_termination_uses_cleanup_grace() {
        let (program, args) = if cfg!(windows) {
            (
                "ping",
                vec!["-n".to_string(), "30".to_string(), "127.0.0.1".to_string()],
            )
        } else {
            ("sleep", vec!["30".to_string()])
        };
        #[allow(clippy::disallowed_methods)]
        let mut command = TokioCommand::new(program);
        crate::process::configure_hidden_tokio_command(&mut command);
        command
            .args(args)
            .kill_on_drop(true)
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut child = command.spawn().expect("spawn cleanup test child");

        // Keep the real child setup and reap outside the virtual cleanup window.
        tokio::time::pause();
        let completed = cleanup_child_process_after_tree_termination(
            Duration::from_millis(100),
            tokio::time::sleep(Duration::from_secs(1)),
            &mut child,
        )
        .await;
        tokio::time::resume();

        assert!(
            !completed.completed,
            "stalled tree termination must report incomplete"
        );
        assert!(
            completed.exit_status.is_none(),
            "no successful reap occurred"
        );
        let _ = child.start_kill();
        let _ = child.wait().await;
    }

    #[cfg(any(unix, windows))]
    #[tokio::test(flavor = "current_thread")]
    async fn deadline_cleanup_does_not_extend_the_absolute_hard_cap() {
        // Finish real process IO before pausing Tokio time. The process-tree
        // tests below cover termination; this test isolates the cleanup cap.
        let (program, args) = echo_command();
        #[allow(clippy::disallowed_methods)]
        let mut command = TokioCommand::new(program);
        crate::process::configure_hidden_tokio_command(&mut command);
        command
            .args(args)
            .kill_on_drop(true)
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut tree =
            ChildProcessTree::prepare(&mut command, false, false).expect("empty process tree");
        let mut child = command.spawn().expect("spawn cleanup fixture");
        // test-hygiene: allow-wall-clock-deadline HANG_GUARD only diagnoses a wedged echo fixture before virtual time starts; it never decides the verdict.
        tokio::time::timeout(crate::deadline_budget::HANG_GUARD, child.wait())
            .await
            .expect("cleanup fixture hung")
            .expect("reap cleanup fixture");

        tokio::time::pause();
        let started = tokio::time::Instant::now();
        let deadline = (started + Duration::from_millis(700)).into_std();
        tokio::time::advance(Duration::from_millis(600)).await;
        let _delay = PostReapDelayGuard::set(Duration::from_millis(900));
        let completed = cleanup_child_process(&mut tree, &mut child, Some(deadline)).await;

        assert!(
            !completed.completed,
            "the original deadline must interrupt cleanup"
        );
        assert!(
            completed.exit_status.is_some(),
            "actual reap differs from cleanup completion"
        );
        assert!(
            // test-hygiene: allow-wall-clock-deadline Paused Tokio virtual clock: elapsed advances only by explicit advance/auto-advance, so host load cannot change this verdict.
            started.elapsed() < Duration::from_millis(900),
            "cleanup restarted its budget instead of using the remaining virtual time"
        );
    }

    fn echo_command() -> (String, Vec<String>) {
        if cfg!(windows) {
            (
                "cmd".to_string(),
                vec!["/C".to_string(), "echo hello world".to_string()],
            )
        } else {
            (
                "sh".to_string(),
                vec!["-c".to_string(), "echo hello world".to_string()],
            )
        }
    }

    fn stderr_command() -> (String, Vec<String>) {
        if cfg!(windows) {
            (
                "cmd".to_string(),
                vec!["/C".to_string(), "echo oops 1>&2".to_string()],
            )
        } else {
            (
                "sh".to_string(),
                vec!["-c".to_string(), "echo oops 1>&2".to_string()],
            )
        }
    }

    fn failing_command() -> (String, Vec<String>) {
        if cfg!(windows) {
            (
                "cmd".to_string(),
                vec!["/C".to_string(), "exit 7".to_string()],
            )
        } else {
            (
                "sh".to_string(),
                vec!["-c".to_string(), "exit 7".to_string()],
            )
        }
    }

    #[tokio::test]
    async fn spawn_logged_forwards_stdout_to_hub() {
        let hub = ProcessConsoleHub::new();
        let (cmd, args) = echo_command();
        let out = spawn_logged(
            &hub,
            ProcessKind::Git,
            cmd,
            &args,
            SpawnOptions::new("test echo"),
        )
        .await
        .unwrap();
        assert!(out.success());
        assert!(out.stdout.contains("hello world"));
        assert_eq!(out.stdout_lines, 1);
        let lines = hub.snapshot_kind(ProcessKind::Git);
        assert_eq!(lines.len(), 3);
        assert!(lines[0].message.starts_with("$ test echo"));
        assert_eq!(lines[1].stream, ProcessStream::Stdout);
        assert!(lines[1].message.contains("hello world"));
        assert!(lines[2].message.starts_with("→ exit=0"));
    }

    #[tokio::test]
    async fn spawn_logged_forwards_stderr_separately() {
        let hub = ProcessConsoleHub::new();
        let (cmd, args) = stderr_command();
        let out = spawn_logged(
            &hub,
            ProcessKind::Docker,
            cmd,
            &args,
            SpawnOptions::new("test stderr"),
        )
        .await
        .unwrap();
        assert!(out.success());
        assert_eq!(out.stderr_lines, 1);
        let lines = hub.snapshot_kind(ProcessKind::Docker);
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[1].stream, ProcessStream::Stderr);
    }

    #[tokio::test]
    async fn spawn_logged_surfaces_non_zero_exit() {
        let hub = ProcessConsoleHub::new();
        let (cmd, args) = failing_command();
        let out = spawn_logged(
            &hub,
            ProcessKind::Gh,
            cmd,
            &args,
            SpawnOptions::new("test fail"),
        )
        .await
        .unwrap();
        assert!(!out.success());
        assert_eq!(out.exit_code, Some(7));
    }

    #[tokio::test]
    async fn spawn_logged_closes_the_console_lifecycle_when_launch_fails() {
        let hub = ProcessConsoleHub::new();
        let error = spawn_logged(
            &hub,
            ProcessKind::AgentBootstrap,
            "this-binary-does-not-exist-gwt-process-console-test",
            &[] as &[&str],
            SpawnOptions::new("missing executable"),
        )
        .await
        .expect_err("missing executable must fail");

        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
        let lines = hub.snapshot_kind(ProcessKind::AgentBootstrap);
        assert_eq!(
            lines.len(),
            3,
            "banner, diagnostic, and footer must be emitted"
        );
        assert!(lines[0].message.starts_with("$ missing executable"));
        assert_eq!(lines[1].stream, ProcessStream::Stderr);
        assert!(lines[1].message.contains("process launch failed"));
        assert_eq!(lines[2].stream, ProcessStream::Stdout);
        assert!(lines[2].message.starts_with("→ exit=?"));
    }

    #[tokio::test]
    async fn spawn_logged_redacts_secrets_in_hub_but_keeps_raw_for_caller() {
        let hub = ProcessConsoleHub::new();
        let token = "ghp_abcdef0123456789ABCDEF";
        let (cmd, args) = if cfg!(windows) {
            (
                "cmd".to_string(),
                vec!["/C".to_string(), format!("echo got {token} here")],
            )
        } else {
            (
                "sh".to_string(),
                vec!["-c".to_string(), format!("echo got {token} here")],
            )
        };
        let out = spawn_logged(
            &hub,
            ProcessKind::Gh,
            cmd,
            &args,
            SpawnOptions::new("test redact"),
        )
        .await
        .unwrap();
        assert!(out.success());
        // SpawnOutput retains the raw value so that gh auth token /
        // similar helpers receive the real secret.
        assert!(
            out.stdout.contains(token),
            "caller-facing stdout should keep raw token: {:?}",
            out.stdout
        );
        // Hub line is redacted (SPEC-1924 FR-041).
        let lines = hub.snapshot_kind(ProcessKind::Gh);
        let output_line = lines
            .iter()
            .find(|line| line.message.contains("***redacted***"))
            .expect("redacted child output line");
        assert!(
            !output_line.message.contains(token),
            "hub line: {:?}",
            output_line.message
        );
    }

    #[tokio::test]
    async fn spawn_logged_capture_off_skips_line_forward() {
        let hub = ProcessConsoleHub::new();
        let (cmd, args) = echo_command();
        let options = SpawnOptions::new("test null").capture(false, false);
        let out = spawn_logged(&hub, ProcessKind::Git, cmd, &args, options)
            .await
            .unwrap();
        assert!(out.success());
        assert!(out.stdout.is_empty());
        assert_eq!(out.stdout_lines, 0);
        let lines = hub.snapshot_kind(ProcessKind::Git);
        assert_eq!(lines.len(), 2, "capture off keeps lifecycle only");
        assert!(lines[0].message.starts_with("$ test null"));
        assert!(lines[1].message.starts_with("→ exit=0"));
    }

    #[test]
    fn spawn_options_capture_environment_contract() {
        let options = SpawnOptions::new("env contract")
            .env("KEEP", "preserved")
            .env_remove("DROP")
            .inherit_env(false);

        assert_eq!(
            options.envs,
            vec![(OsString::from("KEEP"), OsString::from("preserved"))]
        );
        assert_eq!(options.remove_env, vec![OsString::from("DROP")]);
        assert!(!options.inherit_env);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn spawn_logged_can_clear_inherited_environment() {
        let output = spawn_logged(
            &ProcessConsoleHub::new(),
            ProcessKind::Git,
            "/usr/bin/env",
            &[] as &[&str],
            SpawnOptions::new("cleared environment")
                .env("GWT_PROCESS_KEEP", "preserved")
                .inherit_env(false),
        )
        .await
        .expect("spawn env with a cleared inherited environment");

        assert!(output.success());
        assert!(output.stdout.contains("GWT_PROCESS_KEEP=preserved"));
        assert!(
            !output.stdout.lines().any(|line| line.starts_with("PATH=")),
            "inherited PATH must not leak into the child: {}",
            output.stdout
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn spawn_logged_can_remove_one_inherited_environment_variable() {
        let output = spawn_logged(
            &ProcessConsoleHub::new(),
            ProcessKind::Git,
            "/usr/bin/env",
            &[] as &[&str],
            SpawnOptions::new("removed environment").env_remove("PATH"),
        )
        .await
        .expect("spawn env with PATH removed");

        assert!(output.success());
        assert!(
            !output.stdout.lines().any(|line| line.starts_with("PATH=")),
            "removed PATH must not reach the child: {}",
            output.stdout
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_blocking_spawn_hands_the_thread_overrides_to_the_child() {
        let home = tempfile::tempdir().unwrap();
        let _home = crate::test_support::ScopedGwtHome::set(home.path());
        let _pin =
            crate::test_support::ScopedEnvOverride::set("GWT_SPEC_4072_CHILD_PROBE", "pinned");
        let _hidden = crate::test_support::ScopedEnvOverride::unset("USER");
        let _explicit =
            crate::test_support::ScopedEnvOverride::set("GWT_SPEC_4072_EXPLICIT", "pin");
        let output = spawn_logged_blocking(
            &ProcessConsoleHub::new(),
            ProcessKind::Git,
            "/usr/bin/env",
            &[] as &[&str],
            SpawnOptions::new("scoped environment").env("GWT_SPEC_4072_EXPLICIT", "caller"),
        )
        .expect("spawn env with thread overrides");

        let has = |line: &str| output.stdout.lines().any(|seen| seen == line);
        assert!(has("GWT_SPEC_4072_CHILD_PROBE=pinned"), "{}", output.stdout);
        assert!(has("GWT_SPEC_4072_EXPLICIT=caller"), "{}", output.stdout);
        assert!(
            !output.stdout.lines().any(|line| line.starts_with("USER=")),
            "a hidden variable must not reach the child: {}",
            output.stdout
        );
        assert!(
            !has(&format!("HOME={}", home.path().display())),
            "the HOME pin is not handed to a child implicitly: {}",
            output.stdout
        );
    }

    #[tokio::test]
    async fn spawn_logged_can_capture_sensitive_stdout_without_forwarding_it() {
        let hub = ProcessConsoleHub::new();
        let sensitive = "https://user:unredacted-secret@github.com/akiojin/gwt.git";
        let (cmd, args) = if cfg!(windows) {
            (
                "cmd".to_string(),
                vec!["/C".to_string(), format!("echo {sensitive}")],
            )
        } else {
            (
                "sh".to_string(),
                vec!["-c".to_string(), format!("echo {sensitive}")],
            )
        };
        let out = spawn_logged(
            &hub,
            ProcessKind::Git,
            cmd,
            &args,
            SpawnOptions::new("sensitive git config").forward_output(false),
        )
        .await
        .expect("capture sensitive output");

        assert!(out.stdout.contains(sensitive));
        assert_eq!(out.stdout_lines, 0);
        assert!(hub.snapshot_kind(ProcessKind::Git).is_empty());
    }

    #[test]
    fn silent_success_timeout_and_spawn_failure_emit_no_hub_or_ui_events() {
        use tracing_subscriber::prelude::*;

        // The silent DEBUG callsites are shared with subscriber-free spawn tests too.
        let _interest_guard = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
        let supplied_hub = ProcessConsoleHub::new();
        let candidate_global = ProcessConsoleHub::new();
        let installed_global = super::super::hub::set_global(candidate_global.clone());
        let global_before = candidate_global
            .snapshot_kind(ProcessKind::IndexRunner)
            .len();
        let (ui_tx, mut ui_rx) = tokio::sync::mpsc::unbounded_channel();
        let trace = CapturedTrace::default();
        let subscriber = tracing_subscriber::registry()
            .with(crate::logging::ui_forwarder::UiForwarderLayer::new(ui_tx))
            .with(
                tracing_subscriber::fmt::layer()
                    .without_time()
                    .with_ansi(false)
                    .with_writer(trace.clone()),
            );
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");

        tracing::subscriber::with_default(subscriber, || {
            std::thread::spawn(|| {
                let (program, args) = echo_command();
                let output = spawn_logged_blocking(
                    &ProcessConsoleHub::new(),
                    ProcessKind::IndexRunner,
                    &program,
                    &args,
                    SpawnOptions::new("cold silent callsites").forward_output(false),
                )
                .unwrap();
                assert!(output.success());
            })
            .join()
            .unwrap();
            assert!(trace.contents().is_empty());
            let (success_program, success_args) = echo_command();
            runtime
                .block_on(spawn_logged(
                    &supplied_hub,
                    ProcessKind::IndexRunner,
                    success_program,
                    &success_args,
                    SpawnOptions::new("secret label ghp_abcdef0123456789").forward_output(false),
                ))
                .expect("silent success");

            let (timeout_program, timeout_args): (&str, &[&str]) = if cfg!(windows) {
                ("ping", &["-t", "127.0.0.1"])
            } else {
                ("sh", &["-c", "while :; do sleep 60; done"])
            };
            let timeout = with_spawn_stopped_at_ready_for_tests(
                crate::deadline_budget::HANG_GUARD,
                || {},
                || {
                    runtime.block_on(spawn_logged_with_deadline(
                        &supplied_hub,
                        ProcessKind::IndexRunner,
                        timeout_program,
                        timeout_args,
                        SpawnOptions::new("private timeout path C:\\secret").forward_output(false),
                        Instant::now(),
                    ))
                },
            )
            .expect_err("silent timeout");
            assert_eq!(timeout.kind(), std::io::ErrorKind::TimedOut);
            assert!(deadline_evidence(&timeout).interrupted_child_reaped());

            runtime
                .block_on(spawn_logged(
                    &supplied_hub,
                    ProcessKind::IndexRunner,
                    "this-binary-does-not-exist-silent-process-test",
                    &[] as &[&str],
                    SpawnOptions::new("private missing executable").forward_output(false),
                ))
                .expect_err("silent spawn failure");
        });

        assert!(
            supplied_hub
                .snapshot_kind(ProcessKind::IndexRunner)
                .is_empty(),
            "silent lifecycle must not reach the supplied hub"
        );
        if installed_global {
            assert_eq!(
                candidate_global
                    .snapshot_kind(ProcessKind::IndexRunner)
                    .len(),
                global_before,
                "silent lifecycle must not reach the global hub"
            );
        }
        assert!(
            ui_rx.try_recv().is_err(),
            "Debug-only silent lifecycle must not reach UiForwarder"
        );
        let trace = trace.contents();
        for message in [
            "silent process start",
            "silent process end",
            "silent process launch failed",
        ] {
            assert!(
                trace.contains(message),
                "missing lifecycle event: {message}"
            );
        }
        for sensitive in [
            "ghp_abcdef0123456789",
            r"C:\secret",
            "this-binary-does-not-exist-silent-process-test",
        ] {
            assert!(
                !trace.contains(sensitive),
                "silent Debug lifecycle leaked sensitive context: {trace}"
            );
        }
    }

    fn deadline_evidence(error: &std::io::Error) -> &ProcessDeadlineExpired {
        assert_eq!(error.to_string(), "process deadline expired");
        error
            .get_ref()
            .and_then(|cause| cause.downcast_ref::<ProcessDeadlineExpired>())
            .expect("deadline error retains typed evidence")
    }

    #[test]
    fn deadline_evidence_rejects_cleanup_that_exceeds_its_budget_after_reap() {
        let (program, args) = if cfg!(windows) {
            ("ping", vec!["-n", "30", "127.0.0.1"])
        } else {
            ("sleep", vec!["30"])
        };
        let _delay = PostReapDelayGuard::set(Duration::from_secs(2));
        // The readiness hook replaces the caller deadline with a 1s budget
        // started after spawn, so the passed instant is never consulted.
        let error = with_spawn_ready_for_tests(
            Duration::from_secs(1),
            || {},
            || {
                spawn_logged_blocking_with_deadline(
                    &ProcessConsoleHub::new(),
                    ProcessKind::IndexRunner,
                    program,
                    &args,
                    SpawnOptions::new("deadline cleanup incomplete"),
                    Instant::now(),
                )
            },
        )
        .expect_err("fixture exceeds its deadline");
        assert!(!deadline_evidence(&error).interrupted_child_reaped());
    }

    #[cfg(unix)]
    #[test]
    fn deadline_evidence_rejects_crash_or_failed_reap_after_stop_request() {
        use std::os::unix::process::ExitStatusExt;
        for status in [
            Some(std::process::ExitStatus::from_raw(7 << 8)),
            Some(std::process::ExitStatus::from_raw(libc::SIGSEGV)),
            None,
        ] {
            let evidence = ProcessDeadlineExpired {
                child_was_running: true,
                stop_requested: true,
                exit_status: status,
            };
            assert!(!evidence.interrupted_child_reaped());
        }
    }

    #[cfg(windows)]
    #[test]
    fn deadline_evidence_rejects_crash_or_failed_reap_after_stop_request_windows() {
        use std::os::windows::process::ExitStatusExt;
        for status in [
            Some(std::process::ExitStatus::from_raw(1)),
            Some(std::process::ExitStatus::from_raw(0xc000_0005)),
            None,
        ] {
            let evidence = ProcessDeadlineExpired {
                child_was_running: true,
                stop_requested: true,
                exit_status: status,
            };
            assert!(!evidence.interrupted_child_reaped());
        }
    }

    #[test]
    fn spawn_logged_deadline_succeeds_before_expiry() {
        let hub = ProcessConsoleHub::new();
        let (cmd, args) = echo_command();
        // A current-thread runtime polls on this thread, so the readiness hook
        // starts the budget after the child spawns instead of at test start.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let out = with_spawn_ready_for_tests(
            QUICK_PROCESS_FIXTURE_BUDGET,
            || {},
            || {
                runtime.block_on(spawn_logged_with_deadline(
                    &hub,
                    ProcessKind::Git,
                    cmd,
                    &args,
                    SpawnOptions::new("test deadline echo"),
                    Instant::now(),
                ))
            },
        )
        .expect("command before deadline");
        assert!(out.success());
        assert!(out.stdout.contains("hello world"));
    }

    #[test]
    fn spawn_logged_blocking_stops_finite_sleep_at_scoped_deadline() {
        let (program, args) = if cfg!(windows) {
            (
                "cmd".to_string(),
                vec!["/C".to_string(), "ping -n 61 127.0.0.1 >NUL".to_string()],
            )
        } else {
            (
                "sh".to_string(),
                vec!["-c".to_string(), "sleep 60".to_string()],
            )
        };
        let started = std::time::Instant::now();
        let _deadline = crate::operation_deadline::ScopedOperationDeadline::enter(
            started + Duration::from_millis(150),
        );

        let error = spawn_logged_blocking(
            &ProcessConsoleHub::new(),
            ProcessKind::Gh,
            program,
            &args,
            SpawnOptions::new("test scoped deadline sleep"),
        )
        .expect_err("scoped deadline must stop a finite sleep before completion");

        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        assert!(
            // test-hygiene: allow-wall-clock-deadline Discriminator, not latency: a call that waits for the fixture cannot return before its 60s, and the bound sits 30s from either outcome.
            started.elapsed() < FINITE_SLEEP_TERMINATION_BOUND,
            "finite sleep outlived the scoped deadline: {:?}",
            started.elapsed()
        );
    }

    /// github-api-budget FR-012: `gh` refusing the person's sign-in is
    /// remembered; refusing another token says nothing about the person.
    #[cfg(unix)]
    #[tokio::test]
    async fn gh_refusing_the_persons_sign_in_is_remembered() {
        use crate::github_sign_in::{problem, SignInProblem};
        let home = tempfile::tempdir().expect("tempdir");
        let _home = crate::test_support::ScopedGwtHome::set(home.path());
        let _no_token = crate::github_identity::TOKEN_VARIABLES
            .map(crate::test_support::ScopedEnvOverride::unset);
        let refused = |options: SpawnOptions| async {
            let args = ["-c", "echo 'HTTP 401: Bad credentials' >&2; exit 1"];
            let hub = ProcessConsoleHub::new();
            let output = spawn_logged(&hub, ProcessKind::Gh, "sh", &args, options).await;
            assert!(!output.expect("sh runs").success());
            problem(&crate::github_budget::BudgetLedger::global())
        };
        let app = SpawnOptions::new("test app token").env("GH_TOKEN", "ghs_app");
        assert_eq!(refused(app).await, None);
        assert_eq!(
            refused(SpawnOptions::new("test sign-in")).await,
            Some(SignInProblem::SignedOut)
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn expired_deadline_does_not_spawn_child() {
        let directory = tempfile::tempdir().expect("tempdir");
        let sentinel = directory.path().join("spawned");
        let args = vec![
            "-c".to_string(),
            "touch \"$1\"".to_string(),
            "gwt-expired-deadline".to_string(),
            sentinel.to_string_lossy().into_owned(),
        ];
        let error = spawn_logged_with_deadline(
            &ProcessConsoleHub::new(),
            ProcessKind::Gh,
            "sh",
            &args,
            SpawnOptions::new("test expired deadline"),
            Instant::now(),
        )
        .await
        .expect_err("expired deadline must fail before spawn");
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        assert!(!deadline_evidence(&error).interrupted_child_reaped());
        assert!(!sentinel.exists());
    }

    #[cfg(unix)]
    #[test]
    fn deadline_terminates_and_reaps_child_process_tree() {
        let directory = tempfile::tempdir().expect("tempdir");
        let parent_file = directory.path().join("parent.pid");
        let descendant_file = directory.path().join("descendant.pid");
        let args = vec![
            "-c".to_string(),
            "echo $$ > \"$1\"; sleep 30 & echo $! > \"$2\"; wait".to_string(),
            "gwt-deadline-tree".to_string(),
            parent_file.to_string_lossy().into_owned(),
            descendant_file.to_string_lossy().into_owned(),
        ];
        let ready_parent = parent_file.clone();
        let ready_descendant = descendant_file.clone();
        // A current-thread runtime polls on this thread, so the readiness hook
        // expires collection once both pids are recorded and alive, instead of
        // at a fixed offset from test start that a slow `sh` startup could
        // outrun (#4740). Only termination and reap get the hang guard.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let error = with_spawn_stopped_at_ready_for_tests(
            crate::deadline_budget::HANG_GUARD,
            move || {
                for pid in [
                    wait_for_pid_file(&ready_parent),
                    wait_for_pid_file(&ready_descendant),
                ] {
                    // SAFETY: signal 0 only probes the pid; nothing is delivered.
                    let alive = unsafe { libc::kill(pid as libc::pid_t, 0) } == 0;
                    assert!(
                        alive,
                        "fixture process {pid} must be alive before the deadline"
                    );
                }
            },
            || {
                runtime.block_on(spawn_logged_with_deadline(
                    &ProcessConsoleHub::new(),
                    ProcessKind::Gh,
                    "sh",
                    &args,
                    SpawnOptions::new("test deadline tree"),
                    Instant::now(),
                ))
            },
        )
        .expect_err("long-running process tree must time out");
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        assert!(deadline_evidence(&error).interrupted_child_reaped());

        let parent = read_pid(&parent_file);
        let descendant = read_pid(&descendant_file);
        wait_for_process_exit(parent);
        wait_for_process_exit(descendant);
    }

    #[cfg(unix)]
    #[test]
    fn deadline_covers_descendant_held_output_pipe_without_reader_task_leak() {
        let directory = tempfile::tempdir().expect("tempdir");
        let descendant_file = directory.path().join("descendant.pid");
        let args = vec![
            "-c".to_string(),
            "sleep 30 & echo $! > \"$1\"; exit 0".to_string(),
            "gwt-deadline-pipe".to_string(),
            descendant_file.to_string_lossy().into_owned(),
        ];
        let hub = ProcessConsoleHub::new();
        let ready_descendant = descendant_file.clone();
        // A current-thread runtime polls on this thread, so the readiness hook
        // starts the budget once the pipe-holding descendant is recorded and
        // alive, not at a fixed offset from test start that a slow `sh`
        // startup could outrun (#4740). The descendant sleeps far past the
        // budget, so only the deadline can end the wait for pipe EOF.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let error = with_spawn_ready_for_tests(
            Duration::from_secs(2),
            move || {
                let pid = wait_for_pid_file(&ready_descendant);
                // SAFETY: signal 0 only probes the pid; nothing is delivered.
                let alive = unsafe { libc::kill(pid as libc::pid_t, 0) } == 0;
                assert!(alive, "pipe-holding descendant {pid} must be alive");
            },
            || {
                runtime.block_on(spawn_logged_with_deadline(
                    &hub,
                    ProcessKind::Gh,
                    "sh",
                    &args,
                    SpawnOptions::new("test descendant pipe"),
                    Instant::now(),
                ))
            },
        )
        .expect_err("descendant-held pipe must share the deadline");
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        assert!(!deadline_evidence(&error).interrupted_child_reaped());
        wait_for_process_exit(read_pid(&descendant_file));
        let line_count = hub.snapshot_kind(ProcessKind::Gh).len();
        runtime.block_on(async { tokio::time::sleep(Duration::from_millis(100)).await });
        assert_eq!(hub.snapshot_kind(ProcessKind::Gh).len(), line_count);
    }

    #[cfg(windows)]
    #[test]
    fn deadline_terminates_and_reaps_child_process_tree_windows() {
        // T-IDX-418 (SPEC #1939 Phase 70d): Windows counterpart of the POSIX
        // deadline tree test — the descendant a child backgrounds must not
        // survive the deadline-driven Job Object close.
        let directory = tempfile::tempdir().expect("tempdir");
        let parent_file = directory.path().join("parent.pid");
        let descendant_file = directory.path().join("descendant.pid");
        let script = format!(
            "Set-Content -Path '{}' -Value $PID -Encoding ascii; \
             $child = Start-Process ping -ArgumentList '-t','127.0.0.1' \
             -PassThru -WindowStyle Hidden; \
             Set-Content -Path '{}' -Value $child.Id -Encoding ascii; \
             Wait-Process -Id $child.Id",
            parent_file.display(),
            descendant_file.display()
        );
        let args = vec!["-NoProfile".to_string(), "-Command".to_string(), script];
        let ready_parent = parent_file.clone();
        let ready_descendant = descendant_file.clone();
        // Expire at observed readiness and give termination and reap the hang
        // guard: the shared budget's 1s cleanup reserve was not enough on a
        // loaded Windows runner (#4740), and that reserve is not under test here.
        let error = with_spawn_stopped_at_ready_for_tests(
            crate::deadline_budget::HANG_GUARD,
            move || {
                let parent = wait_for_pid_file(&ready_parent);
                let descendant = wait_for_pid_file(&ready_descendant);
                assert!(
                    process_is_alive_windows(parent),
                    "fixture root must be alive"
                );
                assert!(
                    process_is_alive_windows(descendant),
                    "fixture descendant must be alive before the deadline"
                );
            },
            || {
                spawn_logged_blocking_with_deadline(
                    &ProcessConsoleHub::new(),
                    ProcessKind::Gh,
                    "powershell",
                    &args,
                    SpawnOptions::new("test deadline tree windows").current_dir(directory.path()),
                    Instant::now(),
                )
            },
        )
        .expect_err("long-running windows process tree must time out");
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        assert!(
            deadline_evidence(&error).interrupted_child_reaped(),
            "{:?}",
            deadline_evidence(&error)
        );

        let parent = wait_for_pid_file(&parent_file);
        let descendant = wait_for_pid_file(&descendant_file);
        wait_for_process_exit_windows(parent);
        wait_for_process_exit_windows(descendant);
    }

    #[cfg(windows)]
    #[test]
    fn deadline_reaps_windows_descendant_after_root_exits_first_with_pipe_open() {
        let directory = tempfile::tempdir().expect("tempdir");
        let parent_file = directory.path().join("parent-pipe.pid");
        let descendant_file = directory.path().join("descendant-pipe.pid");
        let script = format!(
            "Set-Content -Path '{}' -Value $PID -Encoding ascii; \
             $child = Start-Process powershell -ArgumentList '-NoProfile','-Command',\
             'while ($true) {{ Start-Sleep -Seconds 60 }}' -PassThru -NoNewWindow; \
             Set-Content -Path '{}' -Value $child.Id -Encoding ascii; exit 0",
            parent_file.display(),
            descendant_file.display()
        );
        let args = vec!["-NoProfile".to_string(), "-Command".to_string(), script];
        let ready_parent = parent_file.clone();
        let ready_descendant = descendant_file.clone();
        let error = with_spawn_ready_for_tests(
            Duration::ZERO,
            move || {
                let parent = wait_for_pid_file(&ready_parent);
                let descendant = wait_for_pid_file(&ready_descendant);
                wait_for_process_exit_windows(parent);
                assert!(
                    process_is_alive_windows(descendant),
                    "descendant must still hold the pipe after the root exits"
                );
            },
            || {
                spawn_logged_blocking_with_deadline(
                    &ProcessConsoleHub::new(),
                    ProcessKind::IndexRunner,
                    "powershell",
                    &args,
                    SpawnOptions::new("windows root exits before pipe descendant")
                        .forward_output(false)
                        .current_dir(directory.path()),
                    Instant::now(),
                )
            },
        )
        .expect_err("descendant-held pipe must keep collection pending until deadline");

        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        assert!(!deadline_evidence(&error).interrupted_child_reaped());
        let descendant = wait_for_pid_file(&descendant_file);
        wait_for_process_exit_windows(descendant);
    }

    #[cfg(windows)]
    #[test]
    fn successful_deadline_spawn_releases_job_without_killing_detached_descendant() {
        let directory = tempfile::tempdir().expect("tempdir");
        let descendant_file = directory.path().join("detached.pid");
        let stdout_file = directory.path().join("detached.stdout");
        let stderr_file = directory.path().join("detached.stderr");
        let script = format!(
            "$child = Start-Process ping -ArgumentList '-n','60','127.0.0.1' \
             -PassThru -WindowStyle Hidden -RedirectStandardOutput '{}' \
             -RedirectStandardError '{}'; \
             Set-Content -Path '{}' -Value $child.Id -Encoding ascii; exit 0",
            stdout_file.display(),
            stderr_file.display(),
            descendant_file.display(),
        );
        let args = vec!["-NoProfile".to_string(), "-Command".to_string(), script];

        // This tests Job release, not PowerShell cold-start speed. A
        // current-thread runtime polls on this thread, so the readiness hook
        // starts the hang guard after the root spawns; the passed instant is
        // never consulted.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let output = with_spawn_ready_for_tests(
            crate::deadline_budget::HANG_GUARD,
            || {},
            || {
                runtime.block_on(spawn_logged_with_deadline(
                    &ProcessConsoleHub::new(),
                    ProcessKind::IndexRunner,
                    "powershell",
                    &args,
                    SpawnOptions::new("windows detached success")
                        .capture(false, false)
                        .forward_output(false)
                        .current_dir(directory.path()),
                    Instant::now(),
                ))
            },
        )
        .expect("root process succeeds before deadline");
        assert!(output.success());

        let descendant = wait_for_pid_file(&descendant_file);
        assert!(
            process_is_alive_windows(descendant),
            "successful Job release must preserve detached descendants"
        );
        let _ = crate::process::hidden_command("powershell")
            .args([
                "-NoProfile",
                "-Command",
                &format!("Stop-Process -Id {descendant} -Force -ErrorAction SilentlyContinue"),
            ])
            .status();
        wait_for_process_exit_windows(descendant);
    }

    /// Observe fixture readiness before starting the deadline under test.
    /// The outer guard diagnoses a hung fixture, not a slow process startup.
    fn wait_for_pid_file(path: &std::path::Path) -> u32 {
        // test-hygiene: allow-wall-clock-deadline Hang guard for a fixture that never records its pid; the observed pid file decides.
        let deadline = Instant::now() + crate::deadline_budget::HANG_GUARD;
        // test-hygiene: allow-wall-clock-deadline Hang guard for a fixture that never records its pid; the observed pid file decides.
        while std::time::Instant::now() < deadline {
            if let Some(pid) = std::fs::read_to_string(path)
                .ok()
                .and_then(|raw| raw.trim().parse::<u32>().ok())
            {
                return pid;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!(
            "descendant pid file was not written at {} - the fixture process              never reached its pid-recording statement",
            path.display()
        );
    }

    #[cfg(windows)]
    fn wait_for_process_exit_windows(pid: u32) {
        // test-hygiene: allow-wall-clock-deadline Hang guard for a process that never exits; the observed exit decides.
        let deadline = Instant::now() + crate::deadline_budget::HANG_GUARD;
        let filter = format!("PID eq {pid}");
        // test-hygiene: allow-wall-clock-deadline Hang guard for a process that never exits; the observed exit decides.
        while std::time::Instant::now() < deadline {
            let output = crate::process::hidden_command("tasklist")
                .args(["/FI", filter.as_str(), "/NH"])
                .output()
                .expect("probe process via tasklist");
            let listing = String::from_utf8_lossy(&output.stdout);
            if !listing.contains(&pid.to_string()) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("process {pid} remained alive after deadline cleanup");
    }

    #[cfg(windows)]
    fn process_is_alive_windows(pid: u32) -> bool {
        let filter = format!("PID eq {pid}");
        let output = crate::process::hidden_command("tasklist")
            .args(["/FI", filter.as_str(), "/NH"])
            .output()
            .expect("probe process via tasklist");
        String::from_utf8_lossy(&output.stdout).contains(&pid.to_string())
    }

    #[cfg(unix)]
    fn read_pid(path: &std::path::Path) -> u32 {
        std::fs::read_to_string(path)
            .unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
            .trim()
            .parse()
            .expect("numeric pid")
    }

    #[cfg(unix)]
    fn wait_for_process_exit(pid: u32) {
        // test-hygiene: allow-wall-clock-deadline Hang guard for a process that never exits; the observed exit decides.
        let deadline = std::time::Instant::now() + crate::deadline_budget::HANG_GUARD;
        // test-hygiene: allow-wall-clock-deadline Hang guard for a process that never exits; the observed exit decides.
        while std::time::Instant::now() < deadline {
            let status = crate::process::hidden_command("kill")
                .args(["-0", &pid.to_string()])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .expect("probe process");
            if !status.success() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("process {pid} remained alive after deadline cleanup");
    }
}
