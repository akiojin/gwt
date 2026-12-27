//! Process execution helpers.

mod windows_resolver;

pub use windows_resolver::{
    resolve_process_plan, resolve_process_plan_for_platform, ProcessPlanRequest, ProcessPlatform,
    ProcessResolveFailure, ProcessResolveFailureKind, ResolvedProcessPlan,
    WINDOWS_CMD_WRAPPER_EXPRESSION_ENV,
};

use std::{
    ffi::OsStr,
    process::{Command, Output},
};

use crate::error::{GwtError, Result};

/// Convert a completed process `Output` into a trimmed stdout `String`,
/// returning an error when the exit status is non-zero.
fn capture_output(cmd: &str, output: Output) -> Result<String> {
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(GwtError::Other(format!(
            "{cmd} exited with {}: {stderr}",
            output.status
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Run a command and capture its stdout as a trimmed `String`.
///
/// Returns an error if the command fails to start or exits with a non-zero
/// status.
pub fn run_command(cmd: &str, args: &[&str]) -> Result<String> {
    let output = hidden_command(cmd)
        .args(args)
        .output()
        .map_err(GwtError::Io)?;
    capture_output(cmd, output)
}

/// Run a command with additional environment variables and capture its stdout.
pub fn run_command_with_env(cmd: &str, args: &[&str], env: &[(String, String)]) -> Result<String> {
    let mut command = hidden_command(cmd);
    command.args(args);
    for (key, value) in env {
        command.env(key, value);
    }
    let output = command.output().map_err(GwtError::Io)?;
    capture_output(cmd, output)
}

// =====================================================================
// SPEC-1924 Phase C-git — synchronous git wrapper that emits
// `gwt.process.summary` start/end tracing and pushes captured stdout /
// stderr lines into the `ProcessConsoleHub`. Drop-in replacement for the
// common `hidden_command("git").args(...).current_dir(...).output()`
// idiom; preserves the std::process::Output return so callers do not
// need to change their downstream logic.
// =====================================================================

use std::sync::atomic::{AtomicU64, Ordering};

static GIT_SPAWN_COUNTER: AtomicU64 = AtomicU64::new(1);
static GIT_COMMAND_OBSERVER: std::sync::OnceLock<fn(&str, u64)> = std::sync::OnceLock::new();

/// Observe logged Git completions on any thread: command label and wall time in ms.
/// The first observer remains installed for the lifetime of the process.
pub fn set_git_command_observer(observer: fn(&str, u64)) {
    let _ = GIT_COMMAND_OBSERVER.set(observer);
}

pub(crate) fn notify_git_command_finished(label: &str, duration_ms: u64) {
    if let Some(observer) = GIT_COMMAND_OBSERVER.get() {
        observer(label, duration_ms);
    }
}

fn next_git_spawn_id() -> u64 {
    note_thread_git_spawn();
    GIT_SPAWN_COUNTER.fetch_add(1, Ordering::Relaxed)
}

thread_local! {
    static THREAD_GIT_SPAWN_COUNT: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static THREAD_GIT_DURATION_MS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Cumulative wall time of synchronous logged Git commands on this thread.
pub fn thread_git_duration_ms() -> u64 {
    THREAD_GIT_DURATION_MS.with(std::cell::Cell::get)
}

/// Record one git subprocess spawned by the current thread.
///
/// Issue #3629 AC-7: the per-thread counter is the regression seam for "this
/// operation must not spawn git" assertions — unlike the global spawn-id
/// counter it is immune to concurrently running tests.
pub(crate) fn note_thread_git_spawn() {
    THREAD_GIT_SPAWN_COUNT.with(|count| count.set(count.get() + 1));
}

/// Number of git subprocesses the current thread has spawned through the
/// logged wrappers ([`run_git_logged`], [`run_git_logged_with_stdin`], and the
/// `process_console` git spawns driven from this thread).
pub fn thread_git_spawn_count() -> u64 {
    THREAD_GIT_SPAWN_COUNT.with(std::cell::Cell::get)
}

/// Spawn `git` with `args` in `current_dir`, capture stdout / stderr,
/// emit Process facet summary tracing, and forward redacted lines to
/// the hub (kind = `Git`).
///
/// Returns the same `std::process::Output` as `Command::output()` so the
/// caller's existing `status.success()` / `stdout` / `stderr` handling
/// keeps working unchanged.
pub fn run_git_logged(
    args: &[&str],
    current_dir: Option<&std::path::Path>,
) -> std::io::Result<std::process::Output> {
    run_git_logged_inner(args, current_dir, false)
}

/// Logged Git discovery whose repository is determined only by `current_dir`.
/// Preserves the environment isolation of callers previously using
/// [`scrub_git_env`] on a raw command.
pub fn run_git_logged_scrubbed(
    args: &[&str],
    current_dir: Option<&std::path::Path>,
) -> std::io::Result<std::process::Output> {
    run_git_logged_inner(args, current_dir, true)
}

fn run_git_logged_inner(
    args: &[&str],
    current_dir: Option<&std::path::Path>,
    scrub: bool,
) -> std::io::Result<std::process::Output> {
    let spawn_id = next_git_spawn_id();
    let label = crate::process_console::redact_line(&format!("git {}", args.join(" ")));
    let started_at = std::time::Instant::now();

    tracing::info!(
        target: "gwt.process.summary",
        kind = "git",
        spawn_id = spawn_id,
        label = %label,
        phase = "start",
        "process start",
    );

    // SPEC-2809 (revised) — push the actual command line as a banner
    // into the hub so the Console window shows `$ git rev-parse ...`
    // instead of an opaque `spawn_id=N` marker. The frontend detects
    // the `$ ` prefix and styles it as an invocation header.
    push_command_banner_to_hub(
        crate::process_console::ProcessKind::Git,
        spawn_id,
        &label,
        current_dir,
    );

    let mut command = hidden_command("git");
    command.args(args);
    if let Some(dir) = current_dir {
        command.current_dir(dir);
    }
    if scrub {
        scrub_git_env(&mut command);
    }
    command.envs(crate::github_identity::git_push_environment(
        args,
        current_dir,
    )?);
    let result = command.output();

    let (exit_code, success, stdout_lines, stderr_lines) = match &result {
        Ok(output) => {
            forward_git_lines(spawn_id, &output.stdout, &output.stderr);
            let stdout_lines = String::from_utf8_lossy(&output.stdout).lines().count() as u64;
            let stderr_lines = String::from_utf8_lossy(&output.stderr).lines().count() as u64;
            (
                output.status.code(),
                output.status.success(),
                stdout_lines,
                stderr_lines,
            )
        }
        Err(_) => (None, false, 0, 0),
    };

    let duration_ms = started_at.elapsed().as_millis() as u64;
    THREAD_GIT_DURATION_MS.with(|total| total.set(total.get().saturating_add(duration_ms)));
    push_command_summary_to_hub(
        crate::process_console::ProcessKind::Git,
        spawn_id,
        &label,
        exit_code,
        duration_ms,
    );

    tracing::info!(
        target: "gwt.process.summary",
        kind = "git",
        spawn_id = spawn_id,
        label = %label,
        phase = "end",
        exit_code = exit_code.map(|c| c as i64),
        duration_ms = duration_ms,
        stdout_lines = stdout_lines,
        stderr_lines = stderr_lines,
        success = success,
        "process end",
    );

    result
}

/// SPEC-2359 W-16 (FR-387): `run_git_logged` variant that pipes `stdin`
/// into the child — required by `git cat-file --batch-check`, which reads
/// its object list from stdin so one spawn resolves many blobs.
pub fn run_git_logged_with_stdin(
    args: &[&str],
    current_dir: Option<&std::path::Path>,
    stdin: &[u8],
) -> std::io::Result<std::process::Output> {
    use std::io::Write;

    let spawn_id = next_git_spawn_id();
    let label = crate::process_console::redact_line(&format!("git {}", args.join(" ")));
    let started_at = std::time::Instant::now();

    tracing::info!(
        target: "gwt.process.summary",
        kind = "git",
        spawn_id = spawn_id,
        label = %label,
        phase = "start",
        "process start",
    );
    push_command_banner_to_hub(
        crate::process_console::ProcessKind::Git,
        spawn_id,
        &label,
        current_dir,
    );

    let mut command = hidden_command("git");
    command.args(args);
    if let Some(dir) = current_dir {
        command.current_dir(dir);
    }
    command
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let result = (|| {
        let mut child = command.spawn()?;
        let pipe = child.stdin.take();
        // Git answers while it still reads. Writing all of stdin before the
        // first read of stdout stops both sides once a pipe buffer is full.
        let (written, output) = std::thread::scope(|scope| {
            let writer = scope.spawn(move || match pipe {
                Some(mut pipe) => pipe.write_all(stdin),
                None => Ok(()),
            });
            let output = child.wait_with_output();
            let written = writer
                .join()
                .unwrap_or_else(|_| Err(std::io::Error::other("git stdin writer panicked")));
            (written, output)
        });
        let output = output?;
        match written {
            // An early argument rejection can close stdin before our write.
            // Keep its exit status/stderr so callers can handle that refusal.
            Err(error)
                if error.kind() != std::io::ErrorKind::BrokenPipe || output.status.success() =>
            {
                Err(error)
            }
            _ => Ok(output),
        }
    })();

    let (exit_code, success, stdout_lines, stderr_lines) = match &result {
        Ok(output) => {
            forward_git_lines(spawn_id, &output.stdout, &output.stderr);
            let stdout_lines = String::from_utf8_lossy(&output.stdout).lines().count() as u64;
            let stderr_lines = String::from_utf8_lossy(&output.stderr).lines().count() as u64;
            (
                output.status.code(),
                output.status.success(),
                stdout_lines,
                stderr_lines,
            )
        }
        Err(_) => (None, false, 0, 0),
    };

    let duration_ms = started_at.elapsed().as_millis() as u64;
    THREAD_GIT_DURATION_MS.with(|total| total.set(total.get().saturating_add(duration_ms)));
    push_command_summary_to_hub(
        crate::process_console::ProcessKind::Git,
        spawn_id,
        &label,
        exit_code,
        duration_ms,
    );
    tracing::info!(
        target: "gwt.process.summary",
        kind = "git",
        spawn_id = spawn_id,
        label = %label,
        phase = "end",
        exit_code = exit_code.map(|c| c as i64),
        duration_ms = duration_ms,
        stdout_lines = stdout_lines,
        stderr_lines = stderr_lines,
        success = success,
        "process end",
    );

    result
}

/// Shared helper: push a synthetic banner line (the command string
/// prefixed with `$ `) as the first line of a new spawn. Used by
/// `run_git_logged` and `spawn_logged` so the Console window can render
/// a per-invocation header without needing a separate metadata channel.
pub fn push_command_banner_to_hub(
    kind: crate::process_console::ProcessKind,
    spawn_id: u64,
    label: &str,
    current_dir: Option<&std::path::Path>,
) {
    let hub = crate::process_console::global();
    let banner = match current_dir {
        Some(dir) => format!("$ {} (cwd={})", label, dir.display()),
        None => format!("$ {label}"),
    };
    hub.push(
        crate::process_console::ProcessLine::new(
            kind,
            spawn_id,
            crate::process_console::ProcessStream::Stdout,
            banner,
        )
        .with_part(crate::process_console::ProcessLinePart::Command),
    );
}

/// Shared helper: push a synthetic summary line at spawn end with the
/// exit code + duration so the Console window shows a closing footer
/// per command.
pub fn push_command_summary_to_hub(
    kind: crate::process_console::ProcessKind,
    spawn_id: u64,
    label: &str,
    exit_code: Option<i32>,
    duration_ms: u64,
) {
    if kind == crate::process_console::ProcessKind::Git {
        notify_git_command_finished(label, duration_ms);
    }
    let hub = crate::process_console::global();
    let exit = match exit_code {
        Some(code) => code.to_string(),
        None => "?".to_string(),
    };
    let footer = format!("→ exit={exit} ({duration_ms}ms)");
    hub.push(
        crate::process_console::ProcessLine::new(
            kind,
            spawn_id,
            crate::process_console::ProcessStream::Stdout,
            footer,
        )
        .with_part(crate::process_console::ProcessLinePart::End {
            exit_code,
            duration_ms,
        }),
    );
}

fn forward_git_lines(spawn_id: u64, stdout: &[u8], stderr: &[u8]) {
    let hub = crate::process_console::global();
    forward_bytes_to_hub(
        &hub,
        spawn_id,
        crate::process_console::ProcessStream::Stdout,
        stdout,
    );
    forward_bytes_to_hub(
        &hub,
        spawn_id,
        crate::process_console::ProcessStream::Stderr,
        stderr,
    );
}

fn forward_bytes_to_hub(
    hub: &crate::process_console::ProcessConsoleHub,
    spawn_id: u64,
    stream: crate::process_console::ProcessStream,
    bytes: &[u8],
) {
    if bytes.is_empty() {
        return;
    }
    // The Console keeps the newest lines only, so of an output that is longer
    // than that (the patches of a whole history) the start is not even cleaned
    // up: it would be gone before anyone looks (Issue #8631).
    let is_end = |byte: &u8| matches!(byte, b'\n' | b'\r');
    let mut newest = bytes
        .rsplit(is_end)
        .filter(|piece| !piece.is_empty())
        .take(hub.capacity())
        .collect::<Vec<_>>();
    newest.reverse();
    for piece in newest {
        let piece = &String::from_utf8_lossy(piece);
        // Match the redact + ANSI strip discipline of the async
        // `spawn_logged` path so the hub never sees raw secrets or
        // ANSI sequences.
        let sanitized =
            crate::process_console::redact_line(&crate::process_console::strip_ansi(piece));
        hub.push(crate::process_console::ProcessLine::new(
            crate::process_console::ProcessKind::Git,
            spawn_id,
            stream,
            sanitized,
        ));
    }
}

/// Check whether a command exists on `$PATH`.
pub fn command_exists(cmd: &str) -> bool {
    which::which(cmd).is_ok()
}

/// Create a non-interactive command that does not create an extra console
/// window when spawned from the Windows GUI front door.
/// Inherited Git selection is removed before callers add explicit child env.
pub fn hidden_command<S: AsRef<OsStr>>(program: S) -> Command {
    // The one sanctioned raw constructor; every other call site must go
    // through this helper (enforced via clippy.toml disallowed-methods).
    #[allow(clippy::disallowed_methods)]
    let mut command = Command::new(program.as_ref());
    configure_hidden_command(&mut command);
    apply_scoped_env(&mut command);
    scrub_git_env(&mut command);
    if is_git_program(program.as_ref()) {
        command.env(GIT_OPTIONAL_LOCKS, "0");
    }
    // Test subprocesses can fetch through production code as well as through
    // fixture helpers. Set their defaults at the common boundary (Issue #4426).
    #[cfg(any(test, all(feature = "test-support", debug_assertions)))]
    command.envs(noninteractive_git_environment());
    command
}

/// Hands the caller thread's environment overrides (SPEC #4072) to the child,
/// which would otherwise inherit only the process environment. Applied first,
/// so the Git scrub and the caller's explicit `env` / `env_remove` win. HOME
/// stays with the readers that resolve it through `gwt_home()`: a child
/// receives it only when the caller passes it explicitly.
fn apply_scoped_env(command: &mut Command) {
    for (key, value) in crate::env::overrides().iter() {
        // Override keys are already upper-cased on Windows.
        if key == "HOME" {
            continue;
        }
        match value {
            Some(value) => command.env(key, value),
            None => command.env_remove(key),
        };
    }
}

/// Authentication must fail instead of opening a terminal or credential GUI.
/// Keep inherited settings and append an empty helper to the highest-priority
/// inherited configuration, including Git -c settings propagated into hooks.
pub fn noninteractive_git_environment() -> [(String, String); 4] {
    let mut parameters = crate::env::var("GIT_CONFIG_PARAMETERS").unwrap_or_default();
    if !parameters.is_empty() {
        parameters.push(' ');
    }
    parameters.push_str("'credential.helper='");
    [
        ("GIT_TERMINAL_PROMPT".into(), "0".into()),
        // Empty also blocks fallback to core.askpass and SSH_ASKPASS.
        ("GIT_ASKPASS".into(), String::new()),
        ("GCM_INTERACTIVE".into(), "never".into()),
        ("GIT_CONFIG_PARAMETERS".into(), parameters),
    ]
}

/// Resolve a process request with the current platform rules and build a
/// hidden `std::process::Command` from the resulting spawn plan.
pub fn resolved_command(
    request: ProcessPlanRequest,
) -> std::result::Result<Command, ProcessResolveFailure> {
    let plan = resolve_process_plan(request)?;
    let mut command = hidden_command(&plan.program);
    apply_resolved_std_plan(&mut command, &plan);
    if is_git_program(plan.program.as_os_str()) && !plan_sets_env(&plan, GIT_OPTIONAL_LOCKS) {
        command.env(GIT_OPTIONAL_LOCKS, "0");
    }
    Ok(command)
}

/// Resolve a process request with the current platform rules and build a
/// hidden `tokio::process::Command` from the same spawn plan used by the
/// synchronous adapter.
pub fn resolved_tokio_command(
    request: ProcessPlanRequest,
) -> std::result::Result<tokio::process::Command, ProcessResolveFailure> {
    let plan = resolve_process_plan(request)?;
    #[allow(clippy::disallowed_methods)]
    let mut command = tokio::process::Command::new(&plan.program);
    configure_hidden_tokio_command(&mut command);
    // Same order as `hidden_command`: the caller's pins first, so the scrub
    // and the plan's removals and explicit values win.
    apply_scoped_env(command.as_std_mut());
    for key in GIT_ENV_SCRUB_KEYS {
        command.env_remove(key);
    }
    #[cfg(any(test, all(feature = "test-support", debug_assertions)))]
    command.envs(noninteractive_git_environment());
    apply_resolved_tokio_plan(&mut command, &plan);
    if is_git_program(plan.program.as_os_str()) && !plan_sets_env(&plan, GIT_OPTIONAL_LOCKS) {
        command.env(GIT_OPTIONAL_LOCKS, "0");
    }
    Ok(command)
}

/// Issue #7327: gwt runs Git in managed worktrees concurrently with the
/// agent's own `git add` / `git commit`. Read-only scans such as `git status`
/// otherwise take `index.lock` to write refreshed stat info back, and the
/// agent's commit then fails with "Unable to create index.lock: File exists".
/// `GIT_OPTIONAL_LOCKS=0` disables only those optional locks; writes that need
/// the index lock still take it.
const GIT_OPTIONAL_LOCKS: &str = "GIT_OPTIONAL_LOCKS";

fn is_git_program(program: &OsStr) -> bool {
    std::path::Path::new(program)
        .file_stem()
        .is_some_and(|stem| stem.eq_ignore_ascii_case("git"))
}

fn plan_sets_env(plan: &ResolvedProcessPlan, key: &str) -> bool {
    plan.env
        .iter()
        .any(|(name, _)| name.as_os_str() == OsStr::new(key))
}

fn apply_resolved_std_plan(command: &mut Command, plan: &ResolvedProcessPlan) {
    if !plan.inherit_env {
        command.env_clear();
    }
    for key in &plan.remove_env {
        command.env_remove(key);
    }
    command.envs(plan.env.iter().cloned());
    command.args(&plan.args);
    if let Some(cwd) = &plan.cwd {
        command.current_dir(cwd);
    }
}

fn apply_resolved_tokio_plan(command: &mut tokio::process::Command, plan: &ResolvedProcessPlan) {
    if !plan.inherit_env {
        command.env_clear();
    }
    for key in &plan.remove_env {
        command.env_remove(key);
    }
    command.envs(plan.env.iter().cloned());
    command.args(&plan.args);
    if let Some(cwd) = &plan.cwd {
        command.current_dir(cwd);
    }
}

/// Apply platform-specific non-interactive process flags.
pub fn configure_hidden_command(command: &mut Command) -> &mut Command {
    let flags = hidden_creation_flags();
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;

        disinherit_std_handles();
        command.creation_flags(flags);
    }
    #[cfg(not(windows))]
    {
        let _ = flags;
    }
    command
}

/// Apply platform-specific non-interactive process flags to a Tokio command.
///
/// Same contract as [`configure_hidden_command`], for the async spawn path
/// (`process_console::spawn_logged` and friends).
pub fn configure_hidden_tokio_command(
    command: &mut tokio::process::Command,
) -> &mut tokio::process::Command {
    let flags = hidden_creation_flags();
    #[cfg(windows)]
    {
        disinherit_std_handles();
        command.creation_flags(flags);
    }
    #[cfg(not(windows))]
    {
        let _ = flags;
    }
    command
}

/// Issue #4105: keep this process's standard handles out of its children.
///
/// The standard library always calls `CreateProcess` with
/// `bInheritHandles = TRUE`, so every inheritable handle in this process is
/// copied into each child — including the stdout / stderr pipe a shell, a
/// test harness, or Claude Code handed us — even when the child's own stdio
/// is redirected to NUL. A detached child (the `verify.lease.hold` holder,
/// the runtime daemon) then keeps the pipe's write end open, and whoever
/// reads our output to EOF waits for that child instead of for us. Clearing
/// `HANDLE_FLAG_INHERIT` on our own standard handles closes the leak;
/// `Stdio::inherit` keeps working because the standard library duplicates
/// the handle as inheritable for that one spawn. Unix needs nothing: every
/// descriptor is `CLOEXEC` there.
///
/// Best effort: a standard handle that is absent (GUI subsystem) or refuses
/// the flag change is simply left alone.
#[cfg(windows)]
fn disinherit_std_handles() {
    use std::os::windows::io::AsRawHandle;

    use windows::Win32::Foundation::{
        SetHandleInformation, HANDLE, HANDLE_FLAGS, HANDLE_FLAG_INHERIT,
    };

    let handles = [
        std::io::stdin().as_raw_handle(),
        std::io::stdout().as_raw_handle(),
        std::io::stderr().as_raw_handle(),
    ];
    for raw in handles {
        let handle = HANDLE(raw);
        if handle.is_invalid() {
            continue;
        }
        // SAFETY: `handle` is one of this process's live standard handles;
        // changing its inherit flag does not affect its use in this process.
        let _ = unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0)) };
    }
}

#[cfg(windows)]
fn hidden_creation_flags() -> u32 {
    0x08000000
}

#[cfg(not(windows))]
fn hidden_creation_flags() -> u32 {
    0
}

/// Drop `GIT_*` env vars from `cmd` that override path-specific lookup.
///
/// When `git` runs from a hook context (e.g. husky pre-commit), it exports
/// `GIT_DIR`, `GIT_WORK_TREE`, `GIT_INDEX_FILE`, etc. Subprocesses inherit
/// them, and these env vars take precedence over `-C`/`current_dir`, so a
/// child `git` command nominally targeting a tempdir actually operates on
/// the calling repo. Apply this helper to a `Command` whose target is
/// determined by `current_dir` so the invocation stays hermetic.
pub fn scrub_git_env(cmd: &mut Command) -> &mut Command {
    for key in GIT_ENV_SCRUB_KEYS {
        cmd.env_remove(key);
    }
    cmd
}

/// The variables [`scrub_git_env`] removes.
///
/// Exposed as data because a caller that builds a child's environment as a
/// list instead of mutating a [`Command`] — daemon-hosted verification does,
/// Issue #4409 — has to remove the same set, and a second hand-written copy
/// would drift.
pub const GIT_ENV_SCRUB_KEYS: [&str; 8] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_PREFIX",
    "GIT_NAMESPACE",
    "GIT_COMMON_DIR",
];

/// Get the version string of a command by running `<cmd> --version`.
pub fn get_command_version(cmd: &str) -> Result<String> {
    run_command(cmd, &["--version"])
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIT_FIXTURE_CHILD: &str = "GWT_TEST_GIT_FIXTURE_CHILD";

    fn run_git_fixture_child(test: &str, environment: &[(&str, &OsStr)]) {
        let output = hidden_command(std::env::current_exe().unwrap())
            .args(["--exact", test])
            .env(GIT_FIXTURE_CHILD, test)
            .envs(environment.iter().copied())
            .output()
            .expect("run isolated Git fixture");
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "isolated Git fixture failed: {output:?}"
        );
    }

    #[test]
    fn a_long_output_leaves_its_newest_lines_in_the_console() {
        use crate::process_console::{ProcessConsoleHub, ProcessKind, ProcessStream};
        let hub = ProcessConsoleHub::with_capacity(3);
        let mut lines = hub.subscribe();
        forward_bytes_to_hub(
            &hub,
            7,
            ProcessStream::Stdout,
            b"1\n2\r\n\n3\n\x1b[31m4\x1b[0m\n5",
        );
        let kept = hub.snapshot_kind(ProcessKind::Git);
        let kept = kept.iter().map(|line| line.message.as_str());
        assert_eq!(kept.collect::<Vec<_>>(), ["3", "4", "5"]);
        assert_eq!(lines.try_recv().unwrap().message, "3");
    }

    /// Git prints while it still reads, so neither side may wait for the other
    /// to finish.
    #[test]
    fn git_stdin_and_output_larger_than_a_pipe_both_pass() {
        let _lock = crate::test_support::env_lock().lock().unwrap();
        let repo = tempfile::tempdir().unwrap();
        assert!(run_git_logged(&["init", "-q"], Some(repo.path()))
            .unwrap()
            .status
            .success());
        let mut input = String::new();
        for number in 0..20_000 {
            input.push_str(&format!("{number:040x}\n"));
        }
        let output = run_git_logged_with_stdin(
            &["cat-file", "--batch-check"],
            Some(repo.path()),
            input.as_bytes(),
        )
        .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            output.stdout.split(|byte| *byte == b'\n').count(),
            20_001,
            "one answer a line"
        );
    }

    #[test]
    fn git_stdin_keeps_failed_child_diagnostics_after_broken_pipe() {
        let _lock = crate::test_support::env_lock().lock().unwrap();
        // Both commands exit without consuming stdin. Exceed pipe capacity so
        // the write fails regardless of which process the scheduler runs first.
        let input = vec![b'x'; 8 * 1024 * 1024];
        let output = run_git_logged_with_stdin(&["--gwt-pr-list-unsupported-option"], None, &input)
            .expect("retain the failed child's diagnostic after its stdin closes");
        assert_eq!(output.status.code(), Some(129));
        assert!(String::from_utf8_lossy(&output.stderr).contains("gwt-pr-list-unsupported-option"));

        // A successful early exit cannot excuse failing to deliver its input.
        let error = run_git_logged_with_stdin(&["--version"], None, &input).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe);
    }

    #[test]
    fn test_commands_disable_git_credentials_and_preserve_inherited_config() {
        let test =
            "process::tests::test_commands_disable_git_credentials_and_preserve_inherited_config";
        if std::env::var(GIT_FIXTURE_CHILD).as_deref() != Ok(test) {
            run_git_fixture_child(
                test,
                &[
                    ("GIT_CONFIG_COUNT", OsStr::new("1")),
                    ("GIT_CONFIG_KEY_0", OsStr::new("test.retained")),
                    ("GIT_CONFIG_VALUE_0", OsStr::new("yes")),
                    (
                        "GIT_CONFIG_PARAMETERS",
                        OsStr::new("'test.alsoRetained=kept'"),
                    ),
                    ("GIT_ASKPASS", OsStr::new("inherited-askpass-must-not-run")),
                ],
            );
            return;
        }
        let mut command = hidden_command("git");
        let environment: std::collections::HashMap<_, _> = command.get_envs().collect();
        assert_eq!(
            environment.get(OsStr::new("GIT_TERMINAL_PROMPT")),
            Some(&Some(OsStr::new("0")))
        );
        assert_eq!(
            environment.get(OsStr::new("GCM_INTERACTIVE")),
            Some(&Some(OsStr::new("never")))
        );
        assert_eq!(
            environment.get(OsStr::new("GIT_ASKPASS")),
            Some(&Some(OsStr::new("")))
        );
        assert_eq!(
            environment.get(OsStr::new("GIT_CONFIG_COUNT")),
            None,
            "the inherited config count must remain untouched"
        );
        assert_eq!(
            environment.get(OsStr::new("GIT_CONFIG_PARAMETERS")),
            Some(&Some(OsStr::new(
                "'test.alsoRetained=kept' 'credential.helper='"
            )))
        );
        let output = command
            .args(["config", "--get", "test.retained"])
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "yes");

        let output = hidden_command("git")
            .args(["config", "--get", "test.alsoRetained"])
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "kept");

        let asynchronous = resolved_tokio_command(ProcessPlanRequest::new("git")).unwrap();
        let async_environment: std::collections::HashMap<_, _> =
            asynchronous.as_std().get_envs().collect();
        for (key, value) in noninteractive_git_environment() {
            assert_eq!(
                async_environment.get(OsStr::new(&key)),
                Some(&Some(OsStr::new(&value))),
                "async test subprocess default: {key}"
            );
        }
    }

    /// Issue #7327 / #6214: a gwt read-only Git scan (`git status`) must not
    /// take the optional `index.lock` to refresh stat info, or a concurrent
    /// user `git commit` in the same managed worktree fails with
    /// "Unable to create index.lock: File exists".
    #[test]
    fn gwt_git_scans_do_not_take_the_optional_index_lock() {
        let test = "process::tests::gwt_git_scans_do_not_take_the_optional_index_lock";
        if std::env::var(GIT_FIXTURE_CHILD).as_deref() != Ok(test) {
            // An inherited opt-in must not leak into gwt's own scans.
            run_git_fixture_child(test, &[("GIT_OPTIONAL_LOCKS", OsStr::new("1"))]);
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path();
        let git = |args: &[&str]| {
            let output = hidden_command("git")
                .args(args)
                .current_dir(repo)
                .env("GIT_OPTIONAL_LOCKS", "1")
                .output()
                .unwrap();
            assert!(output.status.success(), "{args:?}: {output:?}");
        };
        git(&["init", "--quiet"]);
        std::fs::write(repo.join("tracked.txt"), "content\n").unwrap();
        git(&["add", "tracked.txt"]);
        git(&[
            "-c",
            "user.name=gwt",
            "-c",
            "user.email=gwt@example.invalid",
            "commit",
            "--quiet",
            "-m",
            "seed",
        ]);
        // Same content, new mtime: the cached stat info is stale, so a
        // status scan with optional locks enabled rewrites the index.
        let file = std::fs::File::options()
            .write(true)
            .open(repo.join("tracked.txt"))
            .unwrap();
        file.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(3600))
            .unwrap();
        drop(file);
        let index_before = std::fs::read(repo.join(".git/index")).unwrap();

        let output = run_git_logged(&["status", "--porcelain=v1"], Some(repo)).unwrap();

        assert!(output.status.success(), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        assert_eq!(
            std::fs::read(repo.join(".git/index")).unwrap(),
            index_before,
            "gwt's read-only git status refreshed the index under index.lock"
        );
    }

    #[test]
    fn fixture_git_init_cannot_reinitialize_an_inherited_bare_repository() {
        let test =
            "process::tests::fixture_git_init_cannot_reinitialize_an_inherited_bare_repository";
        if std::env::var(GIT_FIXTURE_CHILD).as_deref() == Ok(test) {
            let fixture = std::env::var_os("GWT_TEST_GIT_FIXTURE_DIR").unwrap();
            let output = hidden_command("git")
                .args(["init", "--quiet"])
                .current_dir(fixture)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let bare = temp.path().join("shared.git");
        let fixture = temp.path().join("fixture");
        let inherited_worktree = temp.path().join("inherited-worktree");
        std::fs::create_dir_all(&fixture).unwrap();
        std::fs::create_dir_all(&inherited_worktree).unwrap();
        let mut seed = hidden_command("git");
        scrub_git_env(&mut seed);
        assert!(seed
            .args(["init", "--bare", "--quiet"])
            .arg(&bare)
            .status()
            .unwrap()
            .success());
        let config = std::fs::read(bare.join("config")).unwrap();
        run_git_fixture_child(
            test,
            &[
                ("GWT_TEST_GIT_FIXTURE_DIR", fixture.as_os_str()),
                ("GIT_DIR", bare.as_os_str()),
                ("GIT_WORK_TREE", inherited_worktree.as_os_str()),
                ("GIT_INDEX_FILE", bare.join("fixture-index").as_os_str()),
            ],
        );
        assert!(
            fixture.join(".git/config").is_file(),
            "git init escaped the fixture"
        );
        assert_eq!(std::fs::read(bare.join("config")).unwrap(), config);
    }

    #[test]
    fn process_constructors_scrub_git_overrides_and_preserve_explicit_environment() {
        let program = std::env::current_exe().unwrap();
        let hidden = hidden_command(&program);
        let resolved = resolved_command(ProcessPlanRequest::new(&program)).unwrap();
        let tokio = resolved_tokio_command(ProcessPlanRequest::new(&program)).unwrap();
        for command in [&hidden, &resolved, tokio.as_std()] {
            let environment = command
                .get_envs()
                .collect::<std::collections::HashMap<_, _>>();
            for key in GIT_ENV_SCRUB_KEYS {
                assert_eq!(environment.get(OsStr::new(key)), Some(&None), "{key}");
            }
        }
        let explicit = resolved_command(
            ProcessPlanRequest::new(&program).env("GIT_DIR", "explicit-repository"),
        )
        .unwrap();
        assert_eq!(
            explicit
                .get_envs()
                .find(|(key, _)| *key == "GIT_DIR")
                .unwrap()
                .1,
            Some(OsStr::new("explicit-repository")),
        );
    }

    fn echo_command(text: &str) -> (String, Vec<String>) {
        if cfg!(windows) {
            (
                "cmd".to_string(),
                vec!["/C".to_string(), format!("echo {text}")],
            )
        } else {
            (
                "printf".to_string(),
                vec!["%s\\n".to_string(), text.to_string()],
            )
        }
    }

    fn failing_command() -> (String, Vec<String>) {
        if cfg!(windows) {
            (
                "cmd".to_string(),
                vec!["/C".to_string(), "exit 1".to_string()],
            )
        } else {
            ("false".to_string(), Vec::new())
        }
    }

    fn env_echo_command(var_name: &str) -> (String, Vec<String>) {
        if cfg!(windows) {
            (
                "cmd".to_string(),
                vec!["/C".to_string(), format!("echo %{var_name}%")],
            )
        } else {
            (
                "sh".to_string(),
                vec!["-c".to_string(), format!("echo ${var_name}")],
            )
        }
    }

    #[test]
    fn run_command_captures_stdout() {
        let (cmd, args) = echo_command("hello");
        let arg_refs = args.iter().map(String::as_str).collect::<Vec<_>>();
        let result = run_command(&cmd, &arg_refs).unwrap();
        assert_eq!(result, "hello");
    }

    #[test]
    fn run_command_trims_output() {
        let (cmd, args) = echo_command("  padded  ");
        let arg_refs = args.iter().map(String::as_str).collect::<Vec<_>>();
        let result = run_command(&cmd, &arg_refs).unwrap();
        assert_eq!(result, "padded");
    }

    #[test]
    fn run_command_returns_error_on_failure() {
        let (cmd, args) = failing_command();
        let arg_refs = args.iter().map(String::as_str).collect::<Vec<_>>();
        let result = run_command(&cmd, &arg_refs);
        assert!(result.is_err());
    }

    #[test]
    fn run_command_returns_io_error_for_missing_binary() {
        let result = run_command("this_binary_does_not_exist_gwt_test", &[]);
        assert!(result.is_err());
    }

    #[test]
    fn run_command_with_env_passes_env_vars() {
        let (cmd, args) = env_echo_command("GWT_TEST_VAR");
        let arg_refs = args.iter().map(String::as_str).collect::<Vec<_>>();
        let result = run_command_with_env(
            &cmd,
            &arg_refs,
            &[("GWT_TEST_VAR".into(), "hello_env".into())],
        )
        .unwrap();
        assert_eq!(result, "hello_env");
    }

    #[test]
    fn run_command_with_env_returns_error_on_failure() {
        let (cmd, args) = failing_command();
        let arg_refs = args.iter().map(String::as_str).collect::<Vec<_>>();
        let result = run_command_with_env(&cmd, &arg_refs, &[]);
        assert!(result.is_err());
    }

    #[test]
    fn command_exists_finds_echo() {
        assert!(command_exists("git"));
    }

    #[test]
    fn command_exists_returns_false_for_missing() {
        assert!(!command_exists("this_binary_does_not_exist_gwt_test"));
    }

    #[test]
    fn get_command_version_returns_version_string() {
        // `git --version` is universally available in dev environments
        let version = get_command_version("git").unwrap();
        assert!(version.contains("git version"));
    }

    #[test]
    fn hidden_creation_flags_match_platform() {
        if cfg!(windows) {
            assert_eq!(hidden_creation_flags(), 0x08000000);
        } else {
            assert_eq!(hidden_creation_flags(), 0);
        }
    }

    /// SPEC #4072: a fixture pins child-visible variables for its own thread,
    /// so the common child-process boundary has to hand them over.
    #[test]
    fn hidden_command_hands_the_callers_env_overrides_to_the_child() {
        let _pinned = crate::env::ScopedEnvOverride::set("GWT_SPEC_4072_CHILD_PROBE", "pinned");
        let _hidden = crate::env::ScopedEnvOverride::unset("GWT_SPEC_4072_CHILD_HIDDEN");
        let _home = crate::env::ScopedEnvOverride::set("HOME", "fixture-home");

        let command = hidden_command("git");
        let child_env = |name: &str| {
            command
                .get_envs()
                .find(|(key, _)| *key == OsStr::new(name))
                .map(|(_, value)| value.map(OsStr::to_os_string))
        };

        assert_eq!(
            child_env("GWT_SPEC_4072_CHILD_PROBE"),
            Some(Some("pinned".into()))
        );
        assert_eq!(child_env("GWT_SPEC_4072_CHILD_HIDDEN"), Some(None));
        // HOME reaches a child only when the caller passes it explicitly.
        assert_eq!(child_env("HOME"), None);
    }

    /// The Tokio adapter resolves with the caller's pins, so its child has to
    /// receive the same values as the synchronous adapter's child.
    #[test]
    fn resolved_tokio_command_hands_the_callers_env_overrides_to_the_child() {
        let _pinned = crate::env::ScopedEnvOverride::set("GWT_SPEC_4072_CHILD_PROBE", "pinned");
        let _hidden = crate::env::ScopedEnvOverride::unset("GWT_SPEC_4072_CHILD_HIDDEN");
        let _home = crate::env::ScopedEnvOverride::set("HOME", "fixture-home");

        let child_env = |command: &tokio::process::Command, name: &str| {
            command
                .as_std()
                .get_envs()
                .find(|(key, _)| *key == OsStr::new(name))
                .map(|(_, value)| value.map(OsStr::to_os_string))
        };

        let request = || ProcessPlanRequest::new(std::env::current_exe().expect("test binary"));
        let command = resolved_tokio_command(request()).expect("resolve the test binary");
        assert_eq!(
            child_env(&command, "GWT_SPEC_4072_CHILD_PROBE"),
            Some(Some("pinned".into()))
        );
        assert_eq!(
            child_env(&command, "GWT_SPEC_4072_CHILD_HIDDEN"),
            Some(None)
        );
        assert_eq!(child_env(&command, "HOME"), None);

        // An explicit request value still wins over the pin.
        let explicit =
            resolved_tokio_command(request().env("GWT_SPEC_4072_CHILD_PROBE", "explicit"))
                .expect("resolve the test binary");
        assert_eq!(
            child_env(&explicit, "GWT_SPEC_4072_CHILD_PROBE"),
            Some(Some("explicit".into()))
        );
    }

    /// Regression test for Issue #3293: a child spawned through
    /// `hidden_command` must run under CREATE_NO_WINDOW, i.e. its console
    /// has no window (`GetConsoleWindow()` returns NULL in the child).
    #[cfg(windows)]
    #[test]
    fn hidden_command_child_has_no_console_window() {
        let script = "Add-Type -Namespace W -Name K -MemberDefinition '[DllImport(\"kernel32.dll\")] public static extern System.IntPtr GetConsoleWindow();'; [W.K]::GetConsoleWindow().ToInt64()";
        let output = hidden_command("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .output()
            .expect("spawn powershell");
        assert!(
            output.status.success(),
            "powershell failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let handle: i64 = String::from_utf8_lossy(&output.stdout)
            .trim()
            .parse()
            .expect("numeric console window handle");
        assert_eq!(
            handle, 0,
            "child console window handle must be NULL under CREATE_NO_WINDOW"
        );
    }

    /// Regression test for Issue #4105: building a command through
    /// `hidden_command` must leave this process's standard handles
    /// non-inheritable, otherwise every child — including detached ones whose
    /// own stdio is redirected to NUL — receives a copy of our stdout / stderr
    /// pipe and keeps it open past our exit.
    #[cfg(windows)]
    #[test]
    fn hidden_command_leaves_std_handles_non_inheritable() {
        use std::os::windows::io::AsRawHandle;

        use windows::Win32::Foundation::{GetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT};

        let _ = hidden_command("cmd");
        let handles = [
            ("stdin", std::io::stdin().as_raw_handle()),
            ("stdout", std::io::stdout().as_raw_handle()),
            ("stderr", std::io::stderr().as_raw_handle()),
        ];
        for (name, raw) in handles {
            let handle = HANDLE(raw);
            if handle.is_invalid() {
                continue;
            }
            let mut flags = 0u32;
            // SAFETY: `handle` is a live standard handle of this process and
            // `flags` outlives the call.
            let queried = unsafe { GetHandleInformation(handle, &mut flags) };
            if queried.is_err() {
                continue;
            }
            assert_eq!(
                flags & HANDLE_FLAG_INHERIT.0,
                0,
                "{name} must not be inheritable after hidden_command"
            );
        }
    }

    #[test]
    fn hidden_command_captures_stdout() {
        let (cmd, args) = echo_command("hidden hello");
        let output = hidden_command(&cmd)
            .args(args)
            .output()
            .expect("run hidden command");

        assert!(output.status.success());
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            "hidden hello"
        );
    }
}
