//! Container information and lifecycle management.
//!
//! Provides data structures for representing Docker containers and functions
//! to list, start, stop, and restart them via the Docker CLI.

use std::{
    ffi::OsString,
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
    process::{Output, Stdio},
    sync::mpsc::{self, RecvTimeoutError},
    thread,
    time::{Duration, Instant},
};

use gwt_core::{GwtError, Result};
use tracing::debug;

/// Status of a Docker container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerStatus {
    Created,
    Running,
    Paused,
    Stopped,
    Exited,
}

impl ContainerStatus {
    /// Parse a status string from `docker ps --format`.
    pub fn from_docker_state(s: &str) -> Self {
        match s.to_lowercase().as_str() {
            "created" => Self::Created,
            "running" => Self::Running,
            "paused" => Self::Paused,
            "exited" => Self::Exited,
            _ => Self::Stopped,
        }
    }

    pub fn is_running(&self) -> bool {
        matches!(self, Self::Running)
    }
}

/// Information about a Docker container.
#[derive(Debug, Clone)]
pub struct ContainerInfo {
    /// Short container ID.
    pub id: String,
    /// Container name.
    pub name: String,
    /// Current status.
    pub status: ContainerStatus,
    /// Image name.
    pub image: String,
    /// Published ports (e.g. "0.0.0.0:8080->80/tcp").
    pub ports: String,
}

/// Output stream emitted by a Docker command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandOutputStream {
    Stdout,
    Stderr,
}

/// Status of a Docker Compose service.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ComposeServiceStatus {
    Unknown,
    Running,
    Stopped,
    Exited,
    #[default]
    NotFound,
}

fn docker_binary() -> OsString {
    gwt_core::env::var_os("GWT_DOCKER_BIN").unwrap_or_else(|| OsString::from("docker"))
}

/// Puts `$ docker …` on the hub, so the Console window's docker tab shows the
/// command instead of a number (SPEC-2809).
fn emit_docker_start(
    hub: &gwt_core::process_console::ProcessConsoleHub,
    action: &str,
    args: &[&str],
) -> gwt_core::process_console::RunningCommand {
    let running = gwt_core::process_console::RunningCommand::start(
        hub,
        gwt_core::process_console::ProcessKind::Docker,
        format!("docker {}", args.join(" ")),
        None,
    );
    tracing::info!(
        target: "gwt.process.summary",
        kind = "docker",
        spawn_id = running.spawn_id(),
        label = %running.label(),
        action = action,
        phase = "start",
        "process start",
    );
    running
}

fn emit_docker_end(
    running: gwt_core::process_console::RunningCommand,
    action: &str,
    exit_code: Option<i32>,
) {
    let spawn_id = running.spawn_id();
    let duration_ms = running.end(exit_code);
    tracing::info!(
        target: "gwt.process.summary",
        kind = "docker",
        spawn_id = spawn_id,
        action = action,
        phase = "end",
        exit_code = exit_code.map(|c| c as i64),
        duration_ms = duration_ms,
        "process end",
    );
}

fn wrap_on_line_with_hub<F>(
    mut original: F,
    hub: gwt_core::process_console::ProcessConsoleHub,
    spawn_id: u64,
) -> impl FnMut(CommandOutputStream, &str)
where
    F: FnMut(CommandOutputStream, &str),
{
    move |stream, line| {
        // Push the line through the existing callback first so callers
        // still see their on_line emissions in their original ordering.
        original(stream, line);
        let process_stream = match stream {
            CommandOutputStream::Stdout => gwt_core::process_console::ProcessStream::Stdout,
            CommandOutputStream::Stderr => gwt_core::process_console::ProcessStream::Stderr,
        };
        // Apply the same `redact_line` + `strip_ansi` discipline the
        // async `spawn_logged` path uses so secrets and ANSI escapes
        // never reach the hub-facing buffer.
        let sanitized =
            gwt_core::process_console::redact_line(&gwt_core::process_console::strip_ansi(line));
        hub.push(gwt_core::process_console::ProcessLine::new(
            gwt_core::process_console::ProcessKind::Docker,
            spawn_id,
            process_stream,
            sanitized,
        ));
    }
}

fn docker_timeout() -> Duration {
    const DEFAULT_TIMEOUT_MS: u64 = 5_000;
    gwt_core::env::var("GWT_DOCKER_TIMEOUT_MS")
        .ok()
        .and_then(|raw| raw.parse::<u64>().ok())
        .filter(|value| *value > 0)
        .map(Duration::from_millis)
        .unwrap_or_else(|| Duration::from_millis(DEFAULT_TIMEOUT_MS))
}

fn docker_compose_up_timeout() -> Duration {
    const DEFAULT_TIMEOUT_MS: u64 = 300_000;
    gwt_core::env::var("GWT_DOCKER_COMPOSE_UP_TIMEOUT_MS")
        .ok()
        .and_then(|raw| raw.parse::<u64>().ok())
        .filter(|value| *value > 0)
        .map(Duration::from_millis)
        .unwrap_or_else(|| Duration::from_millis(DEFAULT_TIMEOUT_MS))
}

fn docker_compose_exec_timeout() -> Duration {
    const DEFAULT_TIMEOUT_MS: u64 = 120_000;
    gwt_core::env::var("GWT_DOCKER_COMPOSE_EXEC_TIMEOUT_MS")
        .ok()
        .and_then(|raw| raw.parse::<u64>().ok())
        .filter(|value| *value > 0)
        .map(Duration::from_millis)
        .unwrap_or_else(|| Duration::from_millis(DEFAULT_TIMEOUT_MS))
}

/// Stopping waits for the program inside: Docker gives it 10 seconds before it
/// is ended, longer when the Compose file says so. The generic 5 seconds cut
/// that short and reported a failure for a stop that went on.
fn docker_compose_stop_timeout() -> Duration {
    const DEFAULT_TIMEOUT_MS: u64 = 120_000;
    gwt_core::env::var("GWT_DOCKER_COMPOSE_STOP_TIMEOUT_MS")
        .ok()
        .and_then(|raw| raw.parse::<u64>().ok())
        .filter(|value| *value > 0)
        .map(Duration::from_millis)
        .unwrap_or_else(|| Duration::from_millis(DEFAULT_TIMEOUT_MS))
}

/// Timeout for launch-critical, read-only status queries (`compose ps`,
/// `compose logs`, command availability checks). The generic 5s
/// `docker_timeout()` proved too aggressive on busy hosts (Issue #3029:
/// a normally-0.2s `compose ps` exceeded 5s while ChromaDB indexing
/// saturated the CPU, aborting the whole agent launch).
fn docker_status_timeout() -> Duration {
    const DEFAULT_TIMEOUT_MS: u64 = 30_000;
    gwt_core::env::var("GWT_DOCKER_STATUS_TIMEOUT_MS")
        .ok()
        .and_then(|raw| raw.parse::<u64>().ok())
        .filter(|value| *value > 0)
        .map(Duration::from_millis)
        .unwrap_or_else(|| Duration::from_millis(DEFAULT_TIMEOUT_MS))
}

fn is_docker_timeout_error(error: &GwtError) -> bool {
    matches!(error, GwtError::Docker(message) if message.contains(" timed out after "))
}

/// Run a read-only status query with `docker_status_timeout()`, retrying
/// once when the first attempt times out. Non-zero exits and other
/// failures propagate immediately — only transient load-induced timeouts
/// are retried.
fn run_docker_status_query_with_retry(
    args: &[&str],
    action: &str,
    current_dir: Option<&std::path::Path>,
) -> Result<Output> {
    let timeout = docker_status_timeout();
    retry_docker_status_query(action, timeout, || {
        run_docker_with_timeout_in_dir_and_timeout(args, action, current_dir, timeout)
    })
}

// Keep retry decisions independent of process scheduling and wall-clock timing.
fn retry_docker_status_query<T>(
    action: &str,
    timeout: Duration,
    mut run: impl FnMut() -> Result<T>,
) -> Result<T> {
    match run() {
        Err(error) if is_docker_timeout_error(&error) => {
            tracing::warn!(
                category = "docker",
                action = action,
                timeout_ms = timeout.as_millis() as u64,
                "docker status query timed out; retrying once"
            );
            run()
        }
        result => result,
    }
}

fn run_docker_with_timeout(args: &[&str], action: &str) -> Result<Output> {
    run_docker_with_timeout_in_dir(args, action, None)
}

fn run_docker_with_timeout_in_dir(
    args: &[&str],
    action: &str,
    current_dir: Option<&std::path::Path>,
) -> Result<Output> {
    run_docker_with_timeout_in_dir_and_timeout(args, action, current_dir, docker_timeout())
}

fn run_docker_with_timeout_in_dir_and_timeout(
    args: &[&str],
    action: &str,
    current_dir: Option<&std::path::Path>,
    timeout: Duration,
) -> Result<Output> {
    run_docker_with_output_streaming_in_dir_and_timeout(
        args,
        action,
        current_dir,
        timeout,
        &[],
        |_, _| {},
    )
}

#[derive(Debug)]
struct CommandOutputLine {
    stream: CommandOutputStream,
    line: String,
}

fn spawn_output_reader(
    reader: impl Read + Send + 'static,
    stream: CommandOutputStream,
    tx: mpsc::Sender<CommandOutputLine>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let reader = BufReader::new(reader);
        for line in reader.lines().map_while(std::result::Result::ok) {
            if tx.send(CommandOutputLine { stream, line }).is_err() {
                break;
            }
        }
    })
}

fn push_output_line(buf: &mut Vec<u8>, line: &str) {
    buf.extend_from_slice(line.as_bytes());
    buf.push(b'\n');
}

fn handle_command_output_line<F>(
    line: CommandOutputLine,
    stdout: &mut Vec<u8>,
    stderr: &mut Vec<u8>,
    on_line: &mut F,
) where
    F: FnMut(CommandOutputStream, &str),
{
    match line.stream {
        CommandOutputStream::Stdout => push_output_line(stdout, &line.line),
        CommandOutputStream::Stderr => push_output_line(stderr, &line.line),
    }
    on_line(line.stream, &line.line);
}

fn drain_output_lines<F>(
    rx: &mpsc::Receiver<CommandOutputLine>,
    stdout: &mut Vec<u8>,
    stderr: &mut Vec<u8>,
    on_line: &mut F,
) where
    F: FnMut(CommandOutputStream, &str),
{
    while let Ok(line) = rx.try_recv() {
        handle_command_output_line(line, stdout, stderr, on_line);
    }
}

fn run_docker_with_output_streaming_in_dir_and_timeout<F>(
    args: &[&str],
    action: &str,
    current_dir: Option<&std::path::Path>,
    timeout: Duration,
    envs: &[(String, String)],
    on_line: F,
) -> Result<Output>
where
    F: FnMut(CommandOutputStream, &str),
{
    run_container_runtime_with_output_streaming_in_dir_and_timeout(
        &docker_binary(),
        args,
        action,
        current_dir,
        timeout,
        envs,
        on_line,
    )
}

fn run_container_runtime_with_output_streaming_in_dir_and_timeout<F>(
    runtime_binary: &std::ffi::OsStr,
    args: &[&str],
    action: &str,
    current_dir: Option<&std::path::Path>,
    timeout: Duration,
    envs: &[(String, String)],
    on_line: F,
) -> Result<Output>
where
    F: FnMut(CommandOutputStream, &str),
{
    // SPEC-2809 / SPEC-1924 Phase D-docker — chain the existing callback
    // with a `ProcessConsoleHub` push so the docker tab of the Console
    // window and the Logs Process facet observe every line. The timeout
    // / streaming loop below is unchanged because rewriting it as async
    // would risk regressing compose timeout semantics.
    let hub = gwt_core::process_console::global();
    let running = emit_docker_start(&hub, action, args);
    let result = stream_container_runtime(
        runtime_binary,
        args,
        action,
        current_dir,
        timeout,
        envs,
        wrap_on_line_with_hub(on_line, hub, running.spawn_id()),
    );
    if let Err(error) = &result {
        running.say(&error.to_string());
    }
    let exit_code = result.as_ref().ok().and_then(|output| output.status.code());
    emit_docker_end(running, action, exit_code);
    result
}

fn stream_container_runtime<F>(
    runtime_binary: &std::ffi::OsStr,
    args: &[&str],
    action: &str,
    current_dir: Option<&std::path::Path>,
    timeout: Duration,
    envs: &[(String, String)],
    mut on_line: F,
) -> Result<Output>
where
    F: FnMut(CommandOutputStream, &str),
{
    let mut command = gwt_core::process::hidden_command(runtime_binary);
    command
        .args(args)
        .envs(envs.iter().map(|(key, value)| (key, value)))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(dir) = current_dir {
        command.current_dir(dir);
    }
    let mut child = crate::retry_executable_file_busy(|| command.spawn())
        .map_err(|e| GwtError::Docker(format!("failed to run {action}: {e}")))?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| GwtError::Docker(format!("failed to capture stdout for {action}")))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| GwtError::Docker(format!("failed to capture stderr for {action}")))?;
    let (tx, rx) = mpsc::channel::<CommandOutputLine>();
    let stdout_handle = spawn_output_reader(stdout, CommandOutputStream::Stdout, tx.clone());
    let stderr_handle = spawn_output_reader(stderr, CommandOutputStream::Stderr, tx);

    let deadline = Instant::now() + timeout;
    let mut collected_stdout = Vec::new();
    let mut collected_stderr = Vec::new();

    let status = loop {
        drain_output_lines(
            &rx,
            &mut collected_stdout,
            &mut collected_stderr,
            &mut on_line,
        );
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_handle.join();
                    let _ = stderr_handle.join();
                    drain_output_lines(
                        &rx,
                        &mut collected_stdout,
                        &mut collected_stderr,
                        &mut on_line,
                    );
                    return Err(GwtError::Docker(format!(
                        "{action} timed out after {}ms",
                        timeout.as_millis()
                    )));
                }
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stdout_handle.join();
                let _ = stderr_handle.join();
                drain_output_lines(
                    &rx,
                    &mut collected_stdout,
                    &mut collected_stderr,
                    &mut on_line,
                );
                return Err(GwtError::Docker(format!(
                    "failed while waiting for {action}: {e}"
                )));
            }
        }

        match rx.recv_timeout(Duration::from_millis(10)) {
            Ok(line) => handle_command_output_line(
                line,
                &mut collected_stdout,
                &mut collected_stderr,
                &mut on_line,
            ),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {}
        }
    };

    let _ = stdout_handle.join();
    let _ = stderr_handle.join();
    drain_output_lines(
        &rx,
        &mut collected_stdout,
        &mut collected_stderr,
        &mut on_line,
    );

    Ok(Output {
        status,
        stdout: collected_stdout,
        stderr: collected_stderr,
    })
}

fn compose_parent_dir(compose_file: &Path) -> &Path {
    compose_file.parent().unwrap_or_else(|| Path::new("."))
}

fn compose_parent_dir_for_files(compose_files: &[PathBuf]) -> &Path {
    compose_files
        .first()
        .map(|file| compose_parent_dir(file))
        .unwrap_or_else(|| Path::new("."))
}

fn compose_file_args(compose_files: &[PathBuf]) -> Vec<String> {
    compose_files
        .iter()
        .flat_map(|file| ["-f".to_string(), file.display().to_string()])
        .collect()
}

fn compose_files_label(compose_files: &[PathBuf]) -> String {
    compose_files
        .iter()
        .map(|file| file.display().to_string())
        .collect::<Vec<_>>()
        .join(",")
}

/// Start a compose service in detached mode.
pub fn compose_up(compose_file: &Path, service: &str) -> Result<()> {
    compose_up_with_output(compose_file, service, |_, _| {})
}

/// Start a compose service in detached mode using all provided Compose files.
pub fn compose_up_with_files(compose_files: &[PathBuf], service: &str) -> Result<()> {
    compose_up_with_files_output(compose_files, service, |_, _| {})
}

/// Start a compose service in detached mode and force container recreation.
pub fn compose_up_force_recreate(compose_file: &Path, service: &str) -> Result<()> {
    compose_up_force_recreate_with_output(compose_file, service, |_, _| {})
}

/// Start a compose service with all Compose files and force recreation.
pub fn compose_up_force_recreate_with_files(
    compose_files: &[PathBuf],
    service: &str,
) -> Result<()> {
    compose_up_force_recreate_with_files_output(compose_files, service, |_, _| {})
}

/// Start a compose service in detached mode while streaming stdout/stderr lines.
pub fn compose_up_with_output<F>(compose_file: &Path, service: &str, on_line: F) -> Result<()>
where
    F: FnMut(CommandOutputStream, &str),
{
    compose_up_with_files_output(&[compose_file.to_path_buf()], service, on_line)
}

/// Start a compose service using all Compose files while streaming output.
pub fn compose_up_with_files_output<F>(
    compose_files: &[PathBuf],
    service: &str,
    on_line: F,
) -> Result<()>
where
    F: FnMut(CommandOutputStream, &str),
{
    run_compose_up(compose_files, service, false, on_line)
}

/// Start a compose service in detached mode while forcing recreation and
/// streaming stdout/stderr lines.
pub fn compose_up_force_recreate_with_output<F>(
    compose_file: &Path,
    service: &str,
    on_line: F,
) -> Result<()>
where
    F: FnMut(CommandOutputStream, &str),
{
    compose_up_force_recreate_with_files_output(&[compose_file.to_path_buf()], service, on_line)
}

/// Start a compose service using all Compose files while forcing recreation and
/// streaming stdout/stderr lines.
pub fn compose_up_force_recreate_with_files_output<F>(
    compose_files: &[PathBuf],
    service: &str,
    on_line: F,
) -> Result<()>
where
    F: FnMut(CommandOutputStream, &str),
{
    run_compose_up(compose_files, service, true, on_line)
}

fn run_compose_up<F>(
    compose_files: &[PathBuf],
    service: &str,
    force_recreate: bool,
    mut on_line: F,
) -> Result<()>
where
    F: FnMut(CommandOutputStream, &str),
{
    let action = if force_recreate {
        "docker compose up --force-recreate"
    } else {
        "docker compose up"
    };
    let port_overrides = compose_host_port_overrides(compose_files, service, &mut on_line);
    let mut args = vec!["compose".to_string()];
    args.extend(compose_file_args(compose_files));
    args.extend(["up".to_string(), "-d".to_string()]);
    if force_recreate {
        args.push("--force-recreate".to_string());
    }
    args.push(service.to_string());
    let arg_refs = args.iter().map(String::as_str).collect::<Vec<_>>();
    let output = run_docker_with_output_streaming_in_dir_and_timeout(
        &arg_refs,
        action,
        Some(compose_parent_dir_for_files(compose_files)),
        docker_compose_up_timeout(),
        &port_overrides,
        on_line,
    )?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(GwtError::Docker(if stderr.is_empty() {
            format!("{action} failed")
        } else {
            stderr
        }));
    }
    let compose_file = compose_files_label(compose_files);
    debug!(
        category = "docker",
        service = service,
        compose_file = compose_file,
        force_recreate = force_recreate,
        "compose service started"
    );
    Ok(())
}

/// Issue #3032: Compose projects are per worktree but `${VAR:-3000}:3000`
/// resolves to the same host port in all of them, so the second worktree's
/// `compose up` dies with "port is already allocated". For each such port
/// held by something other than this project, pick a free host port and
/// return `VAR=<port>` for the `compose up` environment. A variable the user
/// set (process environment or the project `.env`) is never overridden.
fn compose_host_port_overrides<F>(
    compose_files: &[PathBuf],
    service: &str,
    on_line: &mut F,
) -> Vec<(String, String)>
where
    F: FnMut(CommandOutputStream, &str),
{
    let contents: Vec<String> = compose_files
        .iter()
        .filter_map(|file| std::fs::read_to_string(file).ok())
        .collect();
    let dotenv = compose_interpolation_env(compose_parent_dir_for_files(compose_files));
    let reserved = crate::port::published_host_ports(&contents, service);
    let allocator = crate::port::PortAllocator::new();
    let mut search_from = 0;
    let mut overrides = Vec::new();
    for port in crate::port::variable_host_ports(&contents, service) {
        if port_variable_is_pinned(&port.variable, &dotenv)
            || crate::port::check_port_available_for(port.default_port, port.protocol)
            || compose_project_publishes(compose_files, &port)
        {
            continue;
        }
        let Some(free_port) = allocator.find_available_for(search_from, port.protocol, &reserved)
        else {
            continue;
        };
        search_from = free_port.saturating_add(1);
        let message = format!(
            "gwt: host port {} is already in use; publishing {}:{} on host port {} ({}={})",
            port.default_port,
            port.service,
            port.container_port,
            free_port,
            port.variable,
            free_port
        );
        tracing::info!(category = "docker", "{message}");
        on_line(CommandOutputStream::Stderr, &message);
        overrides.push((port.variable, free_port.to_string()));
    }
    overrides
}

/// The interpolation files Compose reads for this project: those named by
/// `COMPOSE_ENV_FILES` (comma-separated, relative to the project directory),
/// otherwise the project `.env`.
fn compose_interpolation_env(project_dir: &Path) -> String {
    let selected = gwt_core::env::var("COMPOSE_ENV_FILES").unwrap_or_default();
    let files: Vec<&str> = selected
        .split(',')
        .map(str::trim)
        .filter(|file| !file.is_empty())
        .collect();
    let files = if files.is_empty() {
        vec![".env"]
    } else {
        files
    };
    files
        .into_iter()
        .filter_map(|file| std::fs::read_to_string(project_dir.join(file)).ok())
        .collect::<Vec<_>>()
        .join("\n")
}

fn port_variable_is_pinned(variable: &str, dotenv: &str) -> bool {
    gwt_core::env::var(variable).is_ok()
        || dotenv.lines().any(|line| {
            let line = line.trim_start();
            line.strip_prefix("export ")
                .unwrap_or(line)
                .trim_start()
                .strip_prefix(variable)
                // Compose accepts both `KEY=value` and `KEY: value`.
                .is_some_and(|rest| rest.trim_start().starts_with(['=', ':']))
        })
}

/// Whether the busy default host port is held by this Compose project's own
/// running service, which a restart or recreate will reuse.
fn compose_project_publishes(
    compose_files: &[PathBuf],
    port: &crate::port::VariableHostPort,
) -> bool {
    let mut args = vec!["compose".to_string()];
    args.extend(compose_file_args(compose_files));
    args.push("port".to_string());
    if port.protocol == crate::port::PortProtocol::Udp {
        args.extend(["--protocol".to_string(), "udp".to_string()]);
    }
    args.extend([port.service.clone(), port.container_port.to_string()]);
    let arg_refs = args.iter().map(String::as_str).collect::<Vec<_>>();
    run_docker_with_timeout_in_dir_and_timeout(
        &arg_refs,
        "docker compose port",
        Some(compose_parent_dir_for_files(compose_files)),
        docker_status_timeout(),
    )
    .is_ok_and(|output| {
        output.status.success()
            && String::from_utf8_lossy(&output.stdout)
                .trim()
                .rsplit(':')
                .next()
                .and_then(|published| published.parse::<u16>().ok())
                == Some(port.default_port)
    })
}

fn compose_service_statuses(compose_file: &Path) -> Result<Vec<(String, ComposeServiceStatus)>> {
    compose_service_statuses_with_files(&[compose_file.to_path_buf()])
}

fn compose_service_statuses_with_files(
    compose_files: &[PathBuf],
) -> Result<Vec<(String, ComposeServiceStatus)>> {
    let mut args = vec!["compose".to_string()];
    args.extend(compose_file_args(compose_files));
    args.extend([
        "ps".to_string(),
        "--all".to_string(),
        "--format".to_string(),
        "{{.Service}}\t{{.State}}".to_string(),
    ]);
    let arg_refs = args.iter().map(String::as_str).collect::<Vec<_>>();
    let output = run_docker_status_query_with_retry(
        &arg_refs,
        "docker compose ps",
        Some(compose_parent_dir_for_files(compose_files)),
    )?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(GwtError::Docker(if stderr.is_empty() {
            "docker compose ps failed".to_string()
        } else {
            stderr
        }));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    Ok(stdout
        .lines()
        .filter_map(|line| {
            let mut parts = line.splitn(2, '\t');
            let service = parts.next()?.trim();
            if service.is_empty() {
                return None;
            }
            let status = parts.next().unwrap_or_default().trim().to_ascii_lowercase();
            let status = match status.as_str() {
                "running" => ComposeServiceStatus::Running,
                "exited" => ComposeServiceStatus::Exited,
                // Older tests and fallback scripts emit only service names.
                // Treat a missing state column as "listed by ps", which implies running.
                "" => ComposeServiceStatus::Running,
                _ => ComposeServiceStatus::Stopped,
            };
            Some((service.to_string(), status))
        })
        .collect())
}

/// Return whether a compose service is currently running.
pub fn compose_service_is_running(compose_file: &Path, service: &str) -> Result<bool> {
    Ok(compose_service_status(compose_file, service)? == ComposeServiceStatus::Running)
}

/// Return whether a compose service from all Compose files is currently running.
pub fn compose_service_is_running_with_files(
    compose_files: &[PathBuf],
    service: &str,
) -> Result<bool> {
    Ok(compose_service_status_with_files(compose_files, service)? == ComposeServiceStatus::Running)
}

/// Return the current status of a compose service.
pub fn compose_service_status(compose_file: &Path, service: &str) -> Result<ComposeServiceStatus> {
    Ok(compose_service_statuses(compose_file)?
        .into_iter()
        .find_map(|(candidate, status)| (candidate == service).then_some(status))
        .unwrap_or(ComposeServiceStatus::NotFound))
}

/// Return the current status of a compose service using all Compose files.
pub fn compose_service_status_with_files(
    compose_files: &[PathBuf],
    service: &str,
) -> Result<ComposeServiceStatus> {
    Ok(compose_service_statuses_with_files(compose_files)?
        .into_iter()
        .find_map(|(candidate, status)| (candidate == service).then_some(status))
        .unwrap_or(ComposeServiceStatus::NotFound))
}

/// Return recent logs for a compose service.
pub fn compose_service_logs(compose_file: &Path, service: &str) -> Result<String> {
    let compose_file = compose_file.display().to_string();
    let output = run_docker_with_timeout_in_dir_and_timeout(
        &[
            "compose",
            "-f",
            &compose_file,
            "logs",
            "--no-color",
            "--tail",
            "50",
            service,
        ],
        "docker compose logs",
        Some(compose_parent_dir(std::path::Path::new(&compose_file))),
        docker_status_timeout(),
    )?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(GwtError::Docker(if stderr.is_empty() {
            "docker compose logs failed".to_string()
        } else {
            stderr
        }));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Return whether a compose service can resolve a command inside the container.
pub fn compose_service_has_command(
    compose_file: &Path,
    service: &str,
    command: &str,
) -> Result<bool> {
    compose_service_has_command_with_files(&[compose_file.to_path_buf()], service, command)
}

/// Return whether a compose service can resolve a command using all Compose files.
pub fn compose_service_has_command_with_files(
    compose_files: &[PathBuf],
    service: &str,
    command: &str,
) -> Result<bool> {
    let mut docker_args = vec!["compose".to_string()];
    docker_args.extend(compose_file_args(compose_files));
    docker_args.extend([
        "exec".to_string(),
        "-T".to_string(),
        service.to_string(),
        "sh".to_string(),
        "-lc".to_string(),
        "command -v \"$1\" >/dev/null 2>&1".to_string(),
        "sh".to_string(),
        command.to_string(),
    ]);
    let arg_refs = docker_args.iter().map(String::as_str).collect::<Vec<_>>();
    let output = run_docker_with_timeout_in_dir_and_timeout(
        &arg_refs,
        "docker compose exec command check",
        Some(compose_parent_dir_for_files(compose_files)),
        docker_status_timeout(),
    )?;
    if output.status.success() {
        return Ok(true);
    }

    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if stderr.is_empty() {
        return Ok(false);
    }

    Err(GwtError::Docker(stderr))
}

/// Execute a command inside a compose service and capture stdout/stderr.
///
/// Transport failures such as spawn errors and timeouts return `Err`. A
/// non-zero exit status from the command itself is returned via `Output`.
pub fn compose_service_exec_capture(
    compose_file: &Path,
    service: &str,
    working_dir: Option<&str>,
    args: &[String],
) -> Result<Output> {
    compose_service_exec_capture_with_files(
        &[compose_file.to_path_buf()],
        service,
        working_dir,
        args,
    )
}

/// Execute a command inside a compose service using all Compose files.
pub fn compose_service_exec_capture_with_files(
    compose_files: &[PathBuf],
    service: &str,
    working_dir: Option<&str>,
    args: &[String],
) -> Result<Output> {
    let mut docker_args = vec!["compose".to_string()];
    docker_args.extend(compose_file_args(compose_files));
    docker_args.extend(["exec".to_string(), "-T".to_string()]);
    if let Some(working_dir) = working_dir {
        docker_args.push("-w".to_string());
        docker_args.push(working_dir.to_string());
    }
    docker_args.push(service.to_string());
    docker_args.extend(args.iter().cloned());
    let arg_refs = docker_args.iter().map(String::as_str).collect::<Vec<_>>();

    run_docker_with_timeout_in_dir_and_timeout(
        &arg_refs,
        "docker compose exec",
        Some(compose_parent_dir_for_files(compose_files)),
        docker_compose_exec_timeout(),
    )
}

/// Execute an already-built Compose command with the runtime binary pinned by
/// the caller's resolved launch binding. This preserves the ordinary Compose
/// exec timeout, output logging, and process-console behavior without reading
/// ambient `GWT_DOCKER_BIN` again.
pub fn compose_exec_capture_with_resolved_runtime_args(
    runtime: &crate::detect::ResolvedContainerRuntime,
    compose_files: &[PathBuf],
    args: &[String],
) -> Result<Output> {
    let arg_refs = args.iter().map(String::as_str).collect::<Vec<_>>();
    run_container_runtime_with_output_streaming_in_dir_and_timeout(
        std::ffi::OsStr::new(runtime.binary()),
        &arg_refs,
        "docker compose exec",
        Some(compose_parent_dir_for_files(compose_files)),
        docker_compose_exec_timeout(),
        &[],
        |_, _| {},
    )
}

/// Return whether a compose service executes as root inside the container.
pub fn compose_service_user_is_root(compose_file: &Path, service: &str) -> Result<bool> {
    compose_service_user_is_root_with_files(&[compose_file.to_path_buf()], service)
}

/// Return whether a compose service executes as root using all Compose files.
pub fn compose_service_user_is_root_with_files(
    compose_files: &[PathBuf],
    service: &str,
) -> Result<bool> {
    let output = compose_service_exec_capture_with_files(
        compose_files,
        service,
        None,
        &["sh".to_string(), "-lc".to_string(), "id -u".to_string()],
    )?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if !stderr.is_empty() {
            stderr
        } else if !stdout.is_empty() {
            stdout
        } else {
            "failed to determine container user".to_string()
        };
        return Err(GwtError::Docker(detail));
    }

    Ok(String::from_utf8_lossy(&output.stdout).trim() == "0")
}

/// Stop a compose service.
pub fn compose_stop(compose_file: &Path, service: &str) -> Result<()> {
    compose_stop_with_files(&[compose_file.to_path_buf()], service)
}

/// Stop a compose service using all Compose files.
pub fn compose_stop_with_files(compose_files: &[PathBuf], service: &str) -> Result<()> {
    let mut args = vec!["compose".to_string()];
    args.extend(compose_file_args(compose_files));
    args.extend(["stop".to_string(), service.to_string()]);
    let arg_refs = args.iter().map(String::as_str).collect::<Vec<_>>();
    let output = run_docker_with_timeout_in_dir_and_timeout(
        &arg_refs,
        "docker compose stop",
        Some(compose_parent_dir_for_files(compose_files)),
        docker_compose_stop_timeout(),
    )?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(GwtError::Docker(if stderr.is_empty() {
            "docker compose stop failed".to_string()
        } else {
            stderr
        }));
    }
    Ok(())
}

/// Restart a compose service.
pub fn compose_restart(compose_file: &Path, service: &str) -> Result<()> {
    compose_restart_with_files(&[compose_file.to_path_buf()], service)
}

/// Restart a compose service using all Compose files.
pub fn compose_restart_with_files(compose_files: &[PathBuf], service: &str) -> Result<()> {
    let mut args = vec!["compose".to_string()];
    args.extend(compose_file_args(compose_files));
    args.extend(["restart".to_string(), service.to_string()]);
    let arg_refs = args.iter().map(String::as_str).collect::<Vec<_>>();
    let output = run_docker_with_timeout_in_dir_and_timeout(
        &arg_refs,
        "docker compose restart",
        Some(compose_parent_dir_for_files(compose_files)),
        docker_compose_stop_timeout(),
    )?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(GwtError::Docker(if stderr.is_empty() {
            "docker compose restart failed".to_string()
        } else {
            stderr
        }));
    }
    Ok(())
}

/// One container that Compose made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposeContainer {
    /// The folder of the first Compose file, as Compose recorded it.
    pub working_dir: PathBuf,
    pub service: String,
    pub status: ComposeServiceStatus,
}

/// List every container that Compose made on this computer, stopped ones
/// included, with one command for all projects.
pub fn list_compose_containers() -> Result<Vec<ComposeContainer>> {
    let output = run_docker_status_query_with_retry(
        &[
            "ps",
            "--all",
            "--filter",
            "label=com.docker.compose.service",
            "--format",
            "{{.Label \"com.docker.compose.project.working_dir\"}}\t{{.Label \"com.docker.compose.service\"}}\t{{.State}}",
        ],
        "docker ps",
        None,
    )?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(GwtError::Docker(if stderr.is_empty() {
            "docker ps failed".to_string()
        } else {
            stderr
        }));
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let mut parts = line.splitn(3, '\t').map(str::trim);
            let working_dir = parts.next().filter(|dir| !dir.is_empty())?;
            let service = parts.next().filter(|service| !service.is_empty())?;
            Some(ComposeContainer {
                working_dir: PathBuf::from(working_dir),
                service: service.to_string(),
                status: match parts.next()?.to_ascii_lowercase().as_str() {
                    "running" => ComposeServiceStatus::Running,
                    "exited" => ComposeServiceStatus::Exited,
                    _ => ComposeServiceStatus::Stopped,
                },
            })
        })
        .collect())
}

/// List all containers (including stopped ones).
pub fn list_containers() -> Result<Vec<ContainerInfo>> {
    let output = run_docker_with_timeout(
        &[
            "ps",
            "-a",
            "--format",
            "{{.ID}}\t{{.Names}}\t{{.State}}\t{{.Image}}\t{{.Ports}}",
        ],
        "docker ps",
    )?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(GwtError::Docker(format!("docker ps failed: {stderr}")));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let containers: Vec<ContainerInfo> = stdout
        .lines()
        .filter(|line| !line.is_empty())
        .filter_map(|line| {
            let parts: Vec<&str> = line.splitn(5, '\t').collect();
            if parts.len() < 4 {
                return None;
            }
            Some(ContainerInfo {
                id: parts[0].to_string(),
                name: parts[1].to_string(),
                status: ContainerStatus::from_docker_state(parts[2]),
                image: parts[3].to_string(),
                ports: parts.get(4).unwrap_or(&"").to_string(),
            })
        })
        .collect();

    debug!(
        category = "docker",
        count = containers.len(),
        "listed containers"
    );
    Ok(containers)
}

/// Run a docker lifecycle command (`start`, `stop`, `restart`) on a container.
fn lifecycle(action: &str, id: &str) -> Result<()> {
    let output = run_docker_with_timeout(&[action, id], &format!("docker {action}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(GwtError::Docker(format!(
            "docker {action} failed: {stderr}"
        )));
    }
    debug!(
        category = "docker",
        id = id,
        action = action,
        "container lifecycle"
    );
    Ok(())
}

/// Start a container by ID or name.
pub fn start(id: &str) -> Result<()> {
    lifecycle("start", id)
}

/// Stop a container by ID or name.
pub fn stop(id: &str) -> Result<()> {
    lifecycle("stop", id)
}

/// Restart a container by ID or name.
pub fn restart(id: &str) -> Result<()> {
    lifecycle("restart", id)
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        path::{Path, PathBuf},
        sync::Mutex,
    };

    use tempfile::TempDir;

    use super::*;

    fn test_lock() -> &'static Mutex<()> {
        crate::docker_env_test_lock()
    }

    #[cfg(windows)]
    fn git_bash_path() -> PathBuf {
        [
            std::env::var_os("GWT_TEST_BASH").map(PathBuf::from),
            std::env::var_os("GIT_BASH").map(PathBuf::from),
            Some(PathBuf::from(r"C:\Program Files\Git\bin\bash.exe")),
            Some(PathBuf::from(r"C:\Program Files\Git\usr\bin\bash.exe")),
            Some(PathBuf::from(r"C:\Program Files (x86)\Git\bin\bash.exe")),
            Some(PathBuf::from(
                r"C:\Program Files (x86)\Git\usr\bin\bash.exe",
            )),
        ]
        .into_iter()
        .flatten()
        .find(|path| path.is_file())
        .unwrap_or_else(|| panic!("Git Bash not found for gwt-docker fake docker tests"))
    }

    #[cfg(windows)]
    fn git_bash_script_path(path: &Path) -> String {
        let normalized = path.to_string_lossy().replace('\\', "/");
        let normalized = normalized.strip_prefix("//?/").unwrap_or(&normalized);
        if let Some((drive, rest)) = normalized.split_once(":/") {
            format!("/{}/{}", drive.to_ascii_lowercase(), rest)
        } else {
            normalized.to_string()
        }
    }

    fn shell_script_path(path: &Path) -> String {
        #[cfg(windows)]
        {
            git_bash_script_path(path)
        }

        #[cfg(not(windows))]
        {
            path.display().to_string()
        }
    }

    fn write_fake_docker(script_body: &str) -> (TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("create temp dir");

        #[cfg(windows)]
        {
            let bash_script_path = dir.path().join("docker.sh");
            fs::write(&bash_script_path, script_body).expect("write fake docker shell");

            let script_path = dir.path().join("docker.cmd");
            let wrapper = format!(
                "@echo off\r\n\"{}\" \"{}\" %*\r\n",
                git_bash_path().display(),
                shell_script_path(&bash_script_path)
            );
            fs::write(&script_path, wrapper).expect("write fake docker wrapper");

            (dir, script_path)
        }

        #[cfg(not(windows))]
        {
            let script_path = dir.path().join("docker");
            fs::write(&script_path, script_body).expect("write fake docker");

            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&script_path)
                .expect("stat fake docker")
                .permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&script_path, perms).expect("chmod fake docker");

            (dir, script_path)
        }
    }

    fn with_fake_docker<R>(script_body: &str, f: impl FnOnce(&PathBuf) -> R) -> R {
        let _guard = test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (_dir, script_path) = write_fake_docker(script_body);
        let _docker_bin = gwt_core::env::ScopedEnvOverride::set("GWT_DOCKER_BIN", &script_path);
        f(&script_path)
    }

    /// The docker call under test returns only after the fake docker exited,
    /// so its log is complete by the time a test reads it. Issue #2349's empty
    /// reads were a stray probe truncating the log (fixed by appending), which
    /// no amount of waiting repairs; a retry here only hid a missing record.
    fn read_invocation(path: &PathBuf) -> String {
        fs::read_to_string(path)
            .unwrap_or_else(|err| panic!("read invocation log {}: {err}", path.display()))
    }

    fn invocation_lines_recorded(content: &str, expected: &str) -> bool {
        let expected_lines = expected.lines().collect::<Vec<_>>();
        if expected_lines.is_empty() {
            return true;
        }

        let mut matched = 0;
        for line in content.lines() {
            if line == expected_lines[matched] {
                matched += 1;
                if matched == expected_lines.len() {
                    return true;
                }
            }
        }
        false
    }

    /// Issue #2349 follow-up: a lingering `docker info` availability probe
    /// (e.g. an abandoned timeout thread from another test) can execute the
    /// currently-installed fake docker and write into this test's log. The
    /// recording scripts append (`>>`) so every invocation survives intact,
    /// and this assertion checks that the expected invocation block was
    /// recorded rather than requiring it to be the only one.
    fn assert_invocation_recorded(path: &Path, expected: &str) {
        let content = fs::read_to_string(path).unwrap_or_default();
        assert!(
            invocation_lines_recorded(&content, expected),
            "expected invocation {expected:?} not recorded at {}; log: {content:?}",
            path.display()
        );
    }

    #[test]
    fn invocation_lines_recorded_allows_unrelated_probe_lines_between_args() {
        let content = "compose\n-f\ncompose\n/tmp/docker-compose.yml\nversion\nexec\n-T\napp\n";
        let expected = "compose\n-f\n/tmp/docker-compose.yml\nexec\n-T\napp\n";

        assert!(invocation_lines_recorded(content, expected));
    }

    #[test]
    fn container_status_from_docker_state() {
        assert_eq!(
            ContainerStatus::from_docker_state("created"),
            ContainerStatus::Created
        );
        assert_eq!(
            ContainerStatus::from_docker_state("running"),
            ContainerStatus::Running
        );
        assert_eq!(
            ContainerStatus::from_docker_state("Running"),
            ContainerStatus::Running
        );
        assert_eq!(
            ContainerStatus::from_docker_state("paused"),
            ContainerStatus::Paused
        );
        assert_eq!(
            ContainerStatus::from_docker_state("exited"),
            ContainerStatus::Exited
        );
        assert_eq!(
            ContainerStatus::from_docker_state("unknown"),
            ContainerStatus::Stopped
        );
    }

    #[test]
    fn container_status_is_running() {
        assert!(ContainerStatus::Running.is_running());
        assert!(!ContainerStatus::Created.is_running());
        assert!(!ContainerStatus::Paused.is_running());
        assert!(!ContainerStatus::Stopped.is_running());
        assert!(!ContainerStatus::Exited.is_running());
    }

    #[test]
    fn container_info_fields() {
        let info = ContainerInfo {
            id: "abc123".to_string(),
            name: "my-app".to_string(),
            status: ContainerStatus::Running,
            image: "node:18".to_string(),
            ports: "0.0.0.0:3000->3000/tcp".to_string(),
        };
        assert_eq!(info.id, "abc123");
        assert_eq!(info.name, "my-app");
        assert!(info.status.is_running());
        assert_eq!(info.image, "node:18");
        assert_eq!(info.ports, "0.0.0.0:3000->3000/tcp");
    }

    #[test]
    fn parse_docker_ps_line() {
        let line = "abc123\tmy-app\trunning\tnode:18\t0.0.0.0:3000->3000/tcp";
        let parts: Vec<&str> = line.splitn(5, '\t').collect();
        assert_eq!(parts.len(), 5);
        let info = ContainerInfo {
            id: parts[0].to_string(),
            name: parts[1].to_string(),
            status: ContainerStatus::from_docker_state(parts[2]),
            image: parts[3].to_string(),
            ports: parts[4].to_string(),
        };
        assert_eq!(info.id, "abc123");
        assert!(info.status.is_running());
    }

    #[test]
    fn parse_docker_ps_line_no_ports() {
        let line = "def456\tstopped-app\texited\talpine:3.18\t";
        let parts: Vec<&str> = line.splitn(5, '\t').collect();
        let info = ContainerInfo {
            id: parts[0].to_string(),
            name: parts[1].to_string(),
            status: ContainerStatus::from_docker_state(parts[2]),
            image: parts[3].to_string(),
            ports: parts.get(4).unwrap_or(&"").to_string(),
        };
        assert_eq!(info.status, ContainerStatus::Exited);
        assert!(info.ports.is_empty());
    }

    #[test]
    fn start_invokes_docker_with_expected_arguments() {
        let log_dir = tempfile::tempdir().expect("temp log dir");
        let log_path = log_dir.path().join("args.txt");
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" >> '{}'\n",
            shell_script_path(&log_path)
        );

        with_fake_docker(&script, |_| {
            start("abc123").expect("start container");
        });

        assert_invocation_recorded(&log_path, "start\nabc123\n");
    }

    #[test]
    fn stop_invokes_docker_with_expected_arguments() {
        let log_dir = tempfile::tempdir().expect("temp log dir");
        let log_path = log_dir.path().join("args.txt");
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" >> '{}'\n",
            shell_script_path(&log_path)
        );

        with_fake_docker(&script, |_| {
            stop("abc123").expect("stop container");
        });

        assert_invocation_recorded(&log_path, "stop\nabc123\n");
    }

    #[test]
    fn restart_invokes_docker_with_expected_arguments() {
        let log_dir = tempfile::tempdir().expect("temp log dir");
        let log_path = log_dir.path().join("args.txt");
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" >> '{}'\n",
            shell_script_path(&log_path)
        );

        with_fake_docker(&script, |_| {
            restart("abc123").expect("restart container");
        });

        assert_invocation_recorded(&log_path, "restart\nabc123\n");
    }

    #[test]
    fn lifecycle_returns_docker_stderr_on_failure() {
        let script = "#!/bin/sh\necho 'permission denied' >&2\nexit 17\n";

        let err = with_fake_docker(script, |_| start("abc123").expect_err("start should fail"));

        assert!(
            format!("{err:?}").contains("docker start failed: permission denied"),
            "unexpected error: {err:?}"
        );
    }

    #[test]
    fn list_containers_times_out_when_docker_is_unresponsive() {
        let script = "#!/bin/sh\nif [ \"$1\" = \"ps\" ]; then\n  sleep 1\n  exit 0\nfi\nexit 0\n";

        with_fake_docker(script, |_| {
            let _docker_timeout_ms =
                gwt_core::env::ScopedEnvOverride::set("GWT_DOCKER_TIMEOUT_MS", "50");

            let result = list_containers();

            let err = result.expect_err("list_containers should time out");
            assert!(
                err.to_string().contains("docker ps timed out"),
                "unexpected timeout error: {err}"
            );
        });
    }

    #[test]
    fn compose_up_uses_longer_timeout_than_default_docker_commands() {
        let compose_dir = tempfile::tempdir().expect("temp compose dir");
        let compose_path = compose_dir.path().join("docker-compose.yml");
        fs::write(
            &compose_path,
            "services:\n  app:\n    image: nginx:latest\n",
        )
        .expect("compose");
        let script = "#!/bin/sh\nif [ \"$1\" = \"compose\" ] && [ \"$4\" = \"up\" ]; then\n  sleep 0.05\n  exit 0\nfi\nexit 0\n";

        with_fake_docker(script, |_| {
            // Issue #3021: keep the fake command longer than the default
            // timeout, while leaving broad margin under the compose-up timeout.
            let _docker_timeout_ms =
                gwt_core::env::ScopedEnvOverride::set("GWT_DOCKER_TIMEOUT_MS", "1");
            let _docker_compose_up_timeout_ms =
                gwt_core::env::ScopedEnvOverride::set("GWT_DOCKER_COMPOSE_UP_TIMEOUT_MS", "30000");

            let default_timeout = docker_timeout();
            let compose_up_timeout = docker_compose_up_timeout();
            let result = compose_up(&compose_path, "app");

            // test-hygiene: allow-short-duration parsed override under comparison; nothing waits on it
            assert_eq!(default_timeout, std::time::Duration::from_millis(1));
            assert_eq!(compose_up_timeout, std::time::Duration::from_secs(30));
            result.expect("compose up should use compose-up timeout");
        });
    }

    #[test]
    fn compose_ps_uses_status_timeout_longer_than_default_docker_commands() {
        let compose_dir = tempfile::tempdir().expect("temp compose dir");
        let compose_path = compose_dir.path().join("docker-compose.yml");
        fs::write(
            &compose_path,
            "services:\n  app:\n    image: nginx:latest\n",
        )
        .expect("compose");
        let script = "#!/bin/sh\nif [ \"$1\" = \"compose\" ] && [ \"$4\" = \"ps\" ]; then\n  sleep 0.2\n  printf 'app\\trunning\\n'\n  exit 0\nfi\nexit 0\n";

        with_fake_docker(script, |_| {
            let _docker_timeout_ms =
                gwt_core::env::ScopedEnvOverride::set("GWT_DOCKER_TIMEOUT_MS", "50");
            let _docker_status_timeout_ms =
                gwt_core::env::ScopedEnvOverride::set("GWT_DOCKER_STATUS_TIMEOUT_MS", "5000");

            let result = compose_service_status(&compose_path, "app");

            assert_eq!(
                result.expect("compose ps should use status timeout"),
                ComposeServiceStatus::Running
            );
        });
    }

    #[test]
    fn compose_ps_retries_once_after_timeout() {
        let mut attempts = 0;
        let result =
            retry_docker_status_query("docker compose ps", Duration::from_millis(500), || {
                attempts += 1;
                if attempts == 1 {
                    Err(GwtError::Docker(
                        "docker compose ps timed out after 500ms".into(),
                    ))
                } else {
                    Ok("app\trunning\n")
                }
            });

        assert_eq!(result.expect("retry should succeed"), "app\trunning\n");
        assert_eq!(attempts, 2);
    }

    #[test]
    fn compose_ps_stops_after_second_timeout() {
        let mut attempts = 0;
        let result =
            retry_docker_status_query("docker compose ps", Duration::from_millis(500), || {
                attempts += 1;
                Err::<(), _>(GwtError::Docker(format!(
                    "attempt {attempts}: docker compose ps timed out after 500ms"
                )))
            });

        assert_eq!(attempts, 2);
        let error = result.expect_err("second timeout should propagate");
        assert!(error.to_string().contains("attempt 2:"), "{error}");
    }

    #[test]
    fn compose_ps_does_not_retry_other_errors() {
        let mut attempts = 0;
        let result =
            retry_docker_status_query("docker compose ps", Duration::from_millis(500), || {
                attempts += 1;
                Err::<(), _>(GwtError::Docker("failed to run docker compose ps".into()))
            });

        assert_eq!(attempts, 1);
        let error = result.expect_err("non-timeout failure should propagate");
        assert!(
            error
                .to_string()
                .contains("failed to run docker compose ps"),
            "{error}"
        );
    }

    #[test]
    fn compose_ps_does_not_retry_on_nonzero_exit() {
        let compose_dir = tempfile::tempdir().expect("temp compose dir");
        let compose_path = compose_dir.path().join("docker-compose.yml");
        fs::write(
            &compose_path,
            "services:\n  app:\n    image: nginx:latest\n",
        )
        .expect("compose");
        let count_dir = tempfile::tempdir().expect("temp count dir");
        let count_path = count_dir.path().join("calls.txt");
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = \"compose\" ] && [ \"$4\" = \"ps\" ]; then\n  printf 'x\\n' >> '{count}'\n  echo 'boom' >&2\n  exit 1\nfi\nexit 0\n",
            count = shell_script_path(&count_path)
        );

        with_fake_docker(&script, |_| {
            let err = compose_service_status(&compose_path, "app")
                .expect_err("compose ps failure should propagate");
            assert!(format!("{err}").contains("boom"), "unexpected error: {err}");
        });

        assert_eq!(
            read_invocation(&count_path),
            "x\n",
            "non-zero exit must not be retried"
        );
    }

    #[test]
    fn compose_up_invokes_docker_with_expected_arguments() {
        let log_dir = tempfile::tempdir().expect("temp log dir");
        let log_path = log_dir.path().join("args.txt");
        let compose_dir = tempfile::tempdir().expect("temp compose dir");
        let compose_path = compose_dir.path().join("docker-compose.yml");
        fs::write(
            &compose_path,
            "services:\n  app:\n    image: nginx:latest\n",
        )
        .expect("compose");
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" >> '{}'\n",
            shell_script_path(&log_path)
        );

        with_fake_docker(&script, |_| {
            compose_up(&compose_path, "app").expect("compose up");
        });

        assert_invocation_recorded(
            &log_path,
            &format!("compose\n-f\n{}\nup\n-d\napp\n", compose_path.display()),
        );
    }

    #[test]
    fn compose_file_args_includes_all_compose_files_in_order() {
        let compose_files = vec![
            PathBuf::from("docker-compose.yml"),
            PathBuf::from("docker-compose.override.yml"),
        ];

        assert_eq!(
            compose_file_args(&compose_files),
            vec![
                "-f".to_string(),
                "docker-compose.yml".to_string(),
                "-f".to_string(),
                "docker-compose.override.yml".to_string(),
            ]
        );
    }

    #[test]
    fn compose_up_force_recreate_invokes_docker_with_expected_arguments() {
        let log_dir = tempfile::tempdir().expect("temp log dir");
        let log_path = log_dir.path().join("args.txt");
        let compose_dir = tempfile::tempdir().expect("temp compose dir");
        let compose_path = compose_dir.path().join("docker-compose.yml");
        fs::write(
            &compose_path,
            "services:\n  app:\n    image: nginx:latest\n",
        )
        .expect("compose");
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" >> '{}'\n",
            shell_script_path(&log_path)
        );

        with_fake_docker(&script, |_| {
            compose_up_force_recreate(&compose_path, "app").expect("compose up force recreate");
        });

        assert_invocation_recorded(
            &log_path,
            &format!(
                "compose\n-f\n{}\nup\n-d\n--force-recreate\napp\n",
                compose_path.display()
            ),
        );
    }

    #[test]
    fn compose_up_with_output_streams_stdout_and_stderr_lines() {
        let compose_dir = tempfile::tempdir().expect("temp compose dir");
        let compose_path = compose_dir.path().join("docker-compose.yml");
        fs::write(
            &compose_path,
            "services:\n  app:\n    image: nginx:latest\n",
        )
        .expect("compose");
        let script = "#!/bin/sh\nif [ \"$1\" = \"compose\" ] && [ \"$4\" = \"up\" ]; then\n  printf 'stdout line 1\\n'\n  printf 'stderr line 1\\n' >&2\n  printf 'stdout line 2\\n'\n  exit 0\nfi\nexit 0\n";

        with_fake_docker(script, |_| {
            let mut seen = Vec::new();
            compose_up_with_output(&compose_path, "app", |stream, line| {
                seen.push((stream, line.to_string()));
            })
            .expect("compose up");

            assert!(seen.contains(&(CommandOutputStream::Stdout, "stdout line 1".to_string())));
            assert!(seen.contains(&(CommandOutputStream::Stderr, "stderr line 1".to_string())));
            assert!(seen.contains(&(CommandOutputStream::Stdout, "stdout line 2".to_string())));
        });
    }

    #[test]
    fn compose_service_is_running_reads_compose_ps_output() {
        let compose_dir = tempfile::tempdir().expect("temp compose dir");
        let compose_path = compose_dir.path().join("docker-compose.yml");
        fs::write(
            &compose_path,
            "services:\n  app:\n    image: nginx:latest\n",
        )
        .expect("compose");
        let script = "#!/bin/sh\nif [ \"$1\" = \"compose\" ] && [ \"$4\" = \"ps\" ]; then\n  printf 'app\\nworker\\n'\n  exit 0\nfi\nexit 0\n";

        with_fake_docker(script, |_| {
            assert!(compose_service_is_running(&compose_path, "app").expect("ps status"));
            assert!(!compose_service_is_running(&compose_path, "db").expect("ps status"));
        });
    }

    #[test]
    fn compose_service_status_reads_ps_output() {
        let compose_dir = tempfile::tempdir().expect("temp compose dir");
        let compose_path = compose_dir.path().join("docker-compose.yml");
        fs::write(
            &compose_path,
            "services:\n  app:\n    image: nginx:latest\n",
        )
        .expect("compose");
        let script = "#!/bin/sh\nif [ \"$1\" = \"compose\" ] && [ \"$4\" = \"ps\" ]; then\n  printf 'app\\trunning\\nworker\\texited\\n'\n  exit 0\nfi\nexit 0\n";

        with_fake_docker(script, |_| {
            assert_eq!(
                compose_service_status(&compose_path, "app").expect("service status"),
                ComposeServiceStatus::Running
            );
            assert_eq!(
                compose_service_status(&compose_path, "worker").expect("service status"),
                ComposeServiceStatus::Exited
            );
            assert_eq!(
                compose_service_status(&compose_path, "db").expect("service status"),
                ComposeServiceStatus::NotFound
            );
        });
    }

    #[test]
    fn compose_restart_invokes_docker_with_expected_arguments() {
        let log_dir = tempfile::tempdir().expect("temp log dir");
        let log_path = log_dir.path().join("args.txt");
        let compose_dir = tempfile::tempdir().expect("temp compose dir");
        let compose_path = compose_dir.path().join("docker-compose.yml");
        fs::write(
            &compose_path,
            "services:\n  app:\n    image: nginx:latest\n",
        )
        .expect("compose");
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" >> '{}'\n",
            shell_script_path(&log_path)
        );

        with_fake_docker(&script, |_| {
            compose_restart(&compose_path, "app").expect("compose restart");
        });

        assert_invocation_recorded(
            &log_path,
            &format!("compose\n-f\n{}\nrestart\napp\n", compose_path.display()),
        );
    }

    #[test]
    fn list_compose_containers_reads_folder_service_and_state() {
        let script = "#!/bin/sh\nprintf '/work/one\\tapp\\trunning\\n/work/one\\tdb\\texited\\n\\t\\trunning\\n/work/two\\tapp\\tpaused\\n'\n";
        with_fake_docker(script, |_| {
            let found = list_compose_containers().expect("docker ps");
            let seen: Vec<_> = found
                .iter()
                .map(|container| {
                    (
                        container.working_dir.to_str().unwrap(),
                        container.service.as_str(),
                        container.status,
                    )
                })
                .collect();
            assert_eq!(
                seen,
                [
                    ("/work/one", "app", ComposeServiceStatus::Running),
                    ("/work/one", "db", ComposeServiceStatus::Exited),
                    ("/work/two", "app", ComposeServiceStatus::Stopped),
                ]
            );
        });
    }

    /// Docker waits 10 seconds for the program inside before it ends it.
    #[test]
    fn stopping_and_restarting_outlast_the_grace_period_of_docker() {
        with_fake_docker("#!/bin/sh\nsleep 1\n", |_| {
            let _short = gwt_core::env::ScopedEnvOverride::set("GWT_DOCKER_TIMEOUT_MS", "100");
            let file = [std::env::temp_dir().join("docker-compose.yml")];
            compose_stop_with_files(&file, "app").expect("stop");
            compose_restart_with_files(&file, "app").expect("restart");
        });
    }

    #[test]
    fn compose_stop_invokes_docker_with_expected_arguments() {
        let log_dir = tempfile::tempdir().expect("temp log dir");
        let log_path = log_dir.path().join("args.txt");
        let compose_dir = tempfile::tempdir().expect("temp compose dir");
        let compose_path = compose_dir.path().join("docker-compose.yml");
        fs::write(
            &compose_path,
            "services:\n  app:\n    image: nginx:latest\n",
        )
        .expect("compose");
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" >> '{}'\n",
            shell_script_path(&log_path)
        );

        with_fake_docker(&script, |_| {
            compose_stop(&compose_path, "app").expect("compose stop");
        });

        assert_invocation_recorded(
            &log_path,
            &format!("compose\n-f\n{}\nstop\napp\n", compose_path.display()),
        );
    }

    #[test]
    fn compose_service_logs_returns_stdout() {
        let compose_dir = tempfile::tempdir().expect("temp compose dir");
        let compose_path = compose_dir.path().join("docker-compose.yml");
        fs::write(
            &compose_path,
            "services:\n  app:\n    image: nginx:latest\n",
        )
        .expect("compose");
        let script = "#!/bin/sh\nif [ \"$1\" = \"compose\" ] && [ \"$4\" = \"logs\" ]; then\n  printf 'boot failed\\nstack line\\n'\n  exit 0\nfi\nexit 0\n";

        with_fake_docker(script, |_| {
            let logs = compose_service_logs(&compose_path, "app").expect("logs");
            assert!(logs.contains("boot failed"));
            assert!(logs.contains("stack line"));
        });
    }

    #[test]
    fn compose_service_has_command_returns_true_when_command_exists() {
        let compose_dir = tempfile::tempdir().expect("temp compose dir");
        let compose_path = compose_dir.path().join("docker-compose.yml");
        fs::write(
            &compose_path,
            "services:\n  app:\n    image: nginx:latest\n",
        )
        .expect("compose");
        let script = "#!/bin/sh\nif [ \"$1\" = \"compose\" ] && [ \"$4\" = \"exec\" ] && [ \"$5\" = \"-T\" ] && [ \"$6\" = \"app\" ]; then\n  exit 0\nfi\nprintf 'unexpected invocation: %s\\n' \"$*\" >&2\nexit 1\n";

        with_fake_docker(script, |_| {
            assert!(
                compose_service_has_command(&compose_path, "app", "claude").expect("command check")
            );
        });
    }

    #[test]
    fn compose_service_has_command_returns_false_when_command_is_missing() {
        let compose_dir = tempfile::tempdir().expect("temp compose dir");
        let compose_path = compose_dir.path().join("docker-compose.yml");
        fs::write(
            &compose_path,
            "services:\n  app:\n    image: nginx:latest\n",
        )
        .expect("compose");
        let script = "#!/bin/sh\nif [ \"$1\" = \"compose\" ] && [ \"$4\" = \"exec\" ] && [ \"$5\" = \"-T\" ]; then\n  exit 1\nfi\nprintf 'unexpected invocation: %s\\n' \"$*\" >&2\nexit 1\n";

        with_fake_docker(script, |_| {
            assert!(!compose_service_has_command(&compose_path, "app", "claude")
                .expect("command check"));
        });
    }

    #[test]
    fn compose_service_has_command_returns_docker_error_output() {
        let compose_dir = tempfile::tempdir().expect("temp compose dir");
        let compose_path = compose_dir.path().join("docker-compose.yml");
        fs::write(
            &compose_path,
            "services:\n  app:\n    image: nginx:latest\n",
        )
        .expect("compose");
        let script = "#!/bin/sh\nif [ \"$1\" = \"compose\" ] && [ \"$4\" = \"exec\" ] && [ \"$5\" = \"-T\" ]; then\n  printf 'service is not running\\n' >&2\n  exit 1\nfi\nprintf 'unexpected invocation: %s\\n' \"$*\" >&2\nexit 1\n";

        let err = with_fake_docker(script, |_| {
            compose_service_has_command(&compose_path, "app", "claude").expect_err("docker error")
        });

        assert!(
            err.to_string().contains("service is not running"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn compose_service_exec_capture_preserves_non_zero_output() {
        let log_dir = tempfile::tempdir().expect("temp log dir");
        let log_path = log_dir.path().join("args.txt");
        let compose_dir = tempfile::tempdir().expect("temp compose dir");
        let compose_path = compose_dir.path().join("docker-compose.yml");
        fs::write(
            &compose_path,
            "services:\n  app:\n    image: nginx:latest\n",
        )
        .expect("compose");
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" >> '{}'\nif [ \"$1\" = \"compose\" ] && [ \"$4\" = \"exec\" ] && [ \"$5\" = \"-T\" ] && [ \"$6\" = \"-w\" ] && [ \"$7\" = \"/workspace\" ] && [ \"$8\" = \"app\" ]; then\n  printf 'could not determine executable to run\\n' >&2\n  exit 1\nfi\nprintf 'unexpected invocation: %s\\n' \"$*\" >&2\nexit 1\n",
            shell_script_path(&log_path)
        );

        with_fake_docker(&script, |_| {
            let output = compose_service_exec_capture(
                &compose_path,
                "app",
                Some("/workspace"),
                &[
                    "bunx".to_string(),
                    "@anthropic-ai/claude-code@latest".to_string(),
                    "--version".to_string(),
                ],
            )
            .expect("exec capture");

            assert_eq!(output.status.code(), Some(1));
            assert!(String::from_utf8_lossy(&output.stderr).contains("could not determine"));
            assert_invocation_recorded(
                &log_path,
                &format!(
                    "compose\n-f\n{}\nexec\n-T\n-w\n/workspace\napp\nbunx\n@anthropic-ai/claude-code@latest\n--version\n",
                    compose_path.display()
                ),
            );
        });
    }

    #[test]
    fn compose_service_exec_capture_uses_longer_timeout_than_default_docker_commands() {
        let compose_dir = tempfile::tempdir().expect("temp compose dir");
        let compose_path = compose_dir.path().join("docker-compose.yml");
        fs::write(
            &compose_path,
            "services:\n  app:\n    image: nginx:latest\n",
        )
        .expect("compose");
        let script = "#!/bin/sh\nif [ \"$1\" = \"compose\" ] && [ \"$4\" = \"exec\" ]; then\n  sleep 0.05\n  printf 'ok\\n'\n  exit 0\nfi\nexit 0\n";

        with_fake_docker(script, |_| {
            // Keep the fake command longer than the generic timeout while
            // leaving broad scheduling margin under the compose-exec timeout.
            let _docker_timeout_ms =
                gwt_core::env::ScopedEnvOverride::set("GWT_DOCKER_TIMEOUT_MS", "1");
            let _docker_compose_exec_timeout_ms = gwt_core::env::ScopedEnvOverride::set(
                "GWT_DOCKER_COMPOSE_EXEC_TIMEOUT_MS",
                "30000",
            );

            let default_timeout = docker_timeout();
            let compose_exec_timeout = docker_compose_exec_timeout();
            let result =
                compose_service_exec_capture(&compose_path, "app", None, &["true".to_string()]);

            // test-hygiene: allow-short-duration parsed override under comparison; nothing waits on it
            assert_eq!(default_timeout, std::time::Duration::from_millis(1));
            assert_eq!(compose_exec_timeout, std::time::Duration::from_secs(30));
            result.expect("compose exec capture should use compose-exec timeout");
        });
    }

    #[test]
    fn compose_service_user_is_root_returns_true_for_uid_zero() {
        let compose_dir = tempfile::tempdir().expect("temp compose dir");
        let compose_path = compose_dir.path().join("docker-compose.yml");
        fs::write(
            &compose_path,
            "services:\n  app:\n    image: nginx:latest\n",
        )
        .expect("compose");
        let script = "#!/bin/sh\nif [ \"$1\" = \"compose\" ] && [ \"$4\" = \"exec\" ] && [ \"$5\" = \"-T\" ] && [ \"$6\" = \"app\" ] && [ \"$7\" = \"sh\" ] && [ \"$8\" = \"-lc\" ] && [ \"$9\" = \"id -u\" ]; then\n  printf '0\\n'\n  exit 0\nfi\nprintf 'unexpected invocation: %s\\n' \"$*\" >&2\nexit 1\n";

        with_fake_docker(script, |_| {
            assert!(compose_service_user_is_root(&compose_path, "app").expect("root probe"));
        });
    }

    #[test]
    fn compose_service_user_is_root_returns_false_for_non_root() {
        let compose_dir = tempfile::tempdir().expect("temp compose dir");
        let compose_path = compose_dir.path().join("docker-compose.yml");
        fs::write(
            &compose_path,
            "services:\n  app:\n    image: nginx:latest\n",
        )
        .expect("compose");
        let script = "#!/bin/sh\nif [ \"$1\" = \"compose\" ] && [ \"$4\" = \"exec\" ] && [ \"$5\" = \"-T\" ] && [ \"$6\" = \"app\" ] && [ \"$7\" = \"sh\" ] && [ \"$8\" = \"-lc\" ] && [ \"$9\" = \"id -u\" ]; then\n  printf '1000\\n'\n  exit 0\nfi\nprintf 'unexpected invocation: %s\\n' \"$*\" >&2\nexit 1\n";

        with_fake_docker(script, |_| {
            assert!(!compose_service_user_is_root(&compose_path, "app").expect("root probe"));
        });
    }

    const PORT_VARIABLE: &str = "GWT_TEST_HOST_PORT_3032";

    /// Run `compose up` for a service publishing `${PORT_VARIABLE:-default}`
    /// and return the value the fake docker saw for that variable. The fake
    /// answers `compose port` with `port_reply` (empty = service not running).
    fn compose_up_port_variable(
        default_port: u16,
        dotenv: Option<&str>,
        port_reply: &str,
    ) -> String {
        compose_up_port_mapping(
            &format!("${{{PORT_VARIABLE}:-{default_port}}}:80"),
            dotenv,
            port_reply,
        )
    }

    /// `mapping` is the first `ports:` entry; it may carry further entries.
    fn compose_up_port_mapping(mapping: &str, dotenv: Option<&str>, port_reply: &str) -> String {
        let log_dir = tempfile::tempdir().expect("temp log dir");
        let log_path = log_dir.path().join("port.txt");
        let compose_dir = tempfile::tempdir().expect("temp compose dir");
        let compose_path = compose_dir.path().join("docker-compose.yml");
        fs::write(
            &compose_path,
            format!("services:\n  app:\n    image: nginx:latest\n    ports:\n      - {mapping}\n"),
        )
        .expect("compose");
        if let Some(dotenv) = dotenv {
            fs::write(compose_dir.path().join(".env"), dotenv).expect("dotenv");
        }
        let script = format!(
            "#!/bin/sh\nfor arg in \"$@\"; do\n  if [ \"$arg\" = port ]; then\n    [ -n '{port_reply}' ] || exit 1\n    printf '%s\\n' '{port_reply}'\n    exit 0\n  fi\ndone\nprintf '%s' \"${{{PORT_VARIABLE}:-unset}}\" >> '{}'\n",
            shell_script_path(&log_path)
        );

        with_fake_docker(&script, |_| {
            compose_up(&compose_path, "app").expect("compose up");
        });
        read_invocation(&log_path)
    }

    fn occupied_port() -> (std::net::TcpListener, u16) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind occupied port");
        let port = listener.local_addr().expect("local addr").port();
        (listener, port)
    }

    #[test]
    fn compose_up_moves_an_occupied_variable_host_port_to_a_free_port() {
        let (_listener, port) = occupied_port();

        let published = compose_up_port_variable(port, None, "");

        let published: u16 = published
            .parse()
            .unwrap_or_else(|_| panic!("expected an injected port, got {published:?}"));
        assert_ne!(published, port);
    }

    #[test]
    fn compose_up_leaves_a_free_variable_host_port_untouched() {
        let (listener, port) = occupied_port();
        drop(listener);

        assert_eq!(compose_up_port_variable(port, None, ""), "unset");
    }

    #[test]
    fn compose_up_respects_a_port_variable_pinned_in_dotenv() {
        let (_listener, port) = occupied_port();
        let dotenv = format!("{PORT_VARIABLE}={port}\n");

        assert_eq!(compose_up_port_variable(port, Some(&dotenv), ""), "unset");
    }

    #[test]
    fn compose_up_respects_a_colon_delimited_dotenv_assignment() {
        let (_listener, port) = occupied_port();
        let dotenv = format!("{PORT_VARIABLE}: {port}\n");

        assert_eq!(compose_up_port_variable(port, Some(&dotenv), ""), "unset");
    }

    #[test]
    fn compose_up_respects_a_port_variable_pinned_through_compose_env_files() {
        let (_listener, port) = occupied_port();
        let env_dir = tempfile::tempdir().expect("temp env dir");
        let custom = env_dir.path().join("custom.env");
        fs::write(&custom, format!("{PORT_VARIABLE}={port}\n")).expect("custom env");
        let _env_files = gwt_core::env::ScopedEnvOverride::set("COMPOSE_ENV_FILES", &custom);

        assert_eq!(compose_up_port_variable(port, None, ""), "unset");
    }

    #[test]
    fn compose_up_leaves_a_udp_port_alone_when_only_tcp_is_occupied() {
        let (_listener, port) = occupied_port();
        if std::net::UdpSocket::bind(("0.0.0.0", port)).is_err() {
            // The UDP port of the same number is busy too; nothing to prove.
            return;
        }

        assert_eq!(
            compose_up_port_mapping(&format!("${{{PORT_VARIABLE}:-{port}}}:80/udp"), None, ""),
            "unset"
        );
    }

    #[test]
    fn compose_up_does_not_move_a_port_onto_one_the_launch_publishes() {
        let (_listener, port) = occupied_port();
        let taken = crate::port::PortAllocator::new()
            .find_available(0)
            .expect("free port");

        let published = compose_up_port_mapping(
            &format!("${{{PORT_VARIABLE}:-{port}}}:80\n      - {taken}:81"),
            None,
            "",
        );

        let published: u16 = published
            .parse()
            .unwrap_or_else(|_| panic!("expected an injected port, got {published:?}"));
        assert_ne!(published, taken);
        assert_ne!(published, port);
    }

    #[test]
    fn compose_up_keeps_a_host_port_held_by_its_own_service() {
        let (_listener, port) = occupied_port();
        let reply = format!("0.0.0.0:{port}");

        assert_eq!(compose_up_port_variable(port, None, &reply), "unset");
    }
}
