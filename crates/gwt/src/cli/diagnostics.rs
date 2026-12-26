//! `gwtd diagnostics ...` family module.

use std::{
    cmp::Reverse,
    fs,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use gwt_github::{client::ApiError, SpecOpsError};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::{CliEnv, CliParseError};

#[path = "errors.rs"]
pub(crate) mod errors;

const CPU_DIAGNOSTICS_SCHEMA_VERSION: u32 = 1;
const RECENT_LOG_FILE_LIMIT: usize = 16;
const RECENT_LOG_LINES_PER_FILE: usize = 2_000;
const HOST_CPU_SAMPLE_COUNT: usize = 3;
const HOST_CPU_SAMPLE_INTERVAL: Duration = Duration::from_secs(1);

/// SPEC-1939 Phase 67 family enum for `gwtd diagnostics ...`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiagnosticsCommand {
    /// `gwtd diagnostics cpu --json`.
    Cpu { json: bool },
    /// Issue #3778: `errors.list`.
    ErrorsList {
        since: Option<String>,
        scope: errors::ErrorListScope,
        project_root: Option<String>,
    },
}

pub fn parse(args: &[String]) -> Result<DiagnosticsCommand, CliParseError> {
    let (head, rest) = args.split_first().ok_or(CliParseError::Usage)?;
    match head.as_str() {
        "cpu" if rest == ["--json"] => Ok(DiagnosticsCommand::Cpu { json: true }),
        "cpu" => Err(CliParseError::Usage),
        other => Err(CliParseError::UnknownSubcommand(other.to_string())),
    }
}

pub fn run<E: CliEnv>(
    env: &mut E,
    cmd: DiagnosticsCommand,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    match cmd {
        DiagnosticsCommand::Cpu { json: true } => {
            let diagnostics = collect_cpu_diagnostics(env.repo_path());
            let rendered = serde_json::to_string_pretty(&diagnostics).map_err(unexpected_error)?;
            out.push_str(&rendered);
            out.push('\n');
            Ok(0)
        }
        DiagnosticsCommand::Cpu { json: false } => Err(unexpected_error("json output is required")),
        DiagnosticsCommand::ErrorsList {
            since,
            scope,
            project_root,
        } => errors::run(
            env,
            errors::ErrorsCommand::List {
                since,
                scope,
                project_root,
            },
            out,
        ),
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CpuDiagnostics {
    pub schema_version: u32,
    pub repo_path: String,
    pub gwt_processes: Vec<ProcessSnapshot>,
    pub runner_processes: Vec<ProcessSnapshot>,
    /// Why the process lists above could not be measured. Null means that they
    /// were, so an empty list then says that no such process runs.
    pub processes_unavailable: Option<String>,
    pub host_cpu: HostCpuDiagnostics,
    pub binaries: BinaryDiagnostics,
    pub runtime: RuntimeDiagnostics,
    pub recent_logs: LogBudgetDiagnostics,
    pub stale: StaleDiagnostics,
    /// Issue #4527 AC-1: heavy owner, broker queue, and the owner's measured
    /// runner tree, collected without `ps` so Windows reports them too.
    pub index_resources: crate::index_resources::IndexResourceDiagnostics,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProcessSnapshot {
    pub pid: u32,
    pub ppid: Option<u32>,
    pub cpu_percent: Option<f64>,
    /// Resident memory in bytes; unavailable measurements remain null.
    pub rss_bytes: Option<u64>,
    pub elapsed: Option<String>,
    pub command: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HostCpuDiagnostics {
    pub fseventsd: Option<ProcessSnapshot>,
    pub sample_count: usize,
    pub sample_interval_ms: u64,
    pub warning: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileHash {
    pub path: String,
    pub sha256_16: String,
    pub size_bytes: u64,
    pub modified_unix_seconds: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BinaryDiagnostics {
    pub installed_gwt: Option<FileHash>,
    pub installed_gwtd: Option<FileHash>,
    pub current_gwt: Option<FileHash>,
    pub current_gwtd: Option<FileHash>,
    pub current_exe: Option<FileHash>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RuntimeDiagnostics {
    pub runtime_dir: String,
    pub manifest_path: String,
    pub manifest_runner_path: Option<String>,
    pub manifest_runner_hash: Option<String>,
    pub legacy_runner_path: String,
    pub legacy_runner_hash: Option<String>,
    pub bundled_runner_hash: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct LogBudgetDiagnostics {
    pub inspected_files: usize,
    pub inspected_lines: usize,
    pub status_completed_info: usize,
    pub hook_live_204_info: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StaleDiagnostics {
    pub installed_gwt_differs_from_current: Option<bool>,
    pub installed_gwtd_differs_from_current: Option<bool>,
    pub runtime_manifest_stale: Option<bool>,
    pub legacy_runner_stale: Option<bool>,
    pub status_or_hook_log_storm: bool,
}

pub fn collect_cpu_diagnostics(repo_path: &Path) -> CpuDiagnostics {
    let (snapshots, processes_unavailable) = match collect_process_snapshots() {
        Ok(snapshots) => (snapshots, None),
        Err(reason) => (Vec::new(), Some(reason)),
    };
    let host_cpu = collect_host_cpu_diagnostics(&snapshots);
    let gwt_processes = snapshots
        .iter()
        .filter(|snapshot| is_gwt_process(snapshot))
        .cloned()
        .collect();
    let runner_processes = snapshots
        .iter()
        .filter(|snapshot| is_chroma_runner_process(snapshot))
        .cloned()
        .collect();
    let binaries = collect_binary_diagnostics();
    let runtime = collect_runtime_diagnostics();
    let recent_logs = collect_recent_log_budget(
        &gwt_core::paths::gwt_projects_dir(),
        RECENT_LOG_FILE_LIMIT,
        RECENT_LOG_LINES_PER_FILE,
    );
    let stale = StaleDiagnostics {
        installed_gwt_differs_from_current: hashes_differ(
            binaries.installed_gwt.as_ref(),
            binaries.current_gwt.as_ref(),
        ),
        installed_gwtd_differs_from_current: hashes_differ(
            binaries.installed_gwtd.as_ref(),
            binaries.current_gwtd.as_ref(),
        ),
        runtime_manifest_stale: runtime
            .manifest_runner_hash
            .as_ref()
            .map(|hash| hash != &runtime.bundled_runner_hash),
        legacy_runner_stale: runtime
            .legacy_runner_hash
            .as_ref()
            .map(|hash| hash != &runtime.bundled_runner_hash),
        status_or_hook_log_storm: recent_logs.status_completed_info > 100
            || recent_logs.hook_live_204_info > 100,
    };

    CpuDiagnostics {
        schema_version: CPU_DIAGNOSTICS_SCHEMA_VERSION,
        repo_path: repo_path.display().to_string(),
        gwt_processes,
        runner_processes,
        processes_unavailable,
        host_cpu,
        binaries,
        runtime,
        recent_logs,
        stale,
        index_resources: crate::index_resources::collect_index_resources(),
    }
}

fn collect_host_cpu_diagnostics(initial: &[ProcessSnapshot]) -> HostCpuDiagnostics {
    if !cfg!(target_os = "macos") {
        return summarize_host_cpu_samples(&[]);
    }

    let mut samples = vec![initial
        .iter()
        .find(|process| is_fseventsd(process))
        .cloned()];
    if samples[0].is_some() {
        for _ in 1..HOST_CPU_SAMPLE_COUNT {
            std::thread::sleep(HOST_CPU_SAMPLE_INTERVAL);
            samples.push(
                collect_process_snapshots()
                    .ok()
                    .and_then(|snapshots| snapshots.into_iter().find(is_fseventsd)),
            );
        }
    }
    summarize_host_cpu_samples(&samples)
}

fn summarize_host_cpu_samples(samples: &[Option<ProcessSnapshot>]) -> HostCpuDiagnostics {
    let fseventsd = samples.last().cloned().flatten();
    let sustained_high_cpu = fseventsd.as_ref().is_some_and(|latest| {
        samples.len() == HOST_CPU_SAMPLE_COUNT
            && samples.iter().all(|sample| {
                sample.as_ref().is_some_and(|sample| {
                    sample.pid == latest.pid
                        && sample
                            .cpu_percent
                            .is_some_and(|cpu| cpu.is_finite() && cpu > 100.0)
                })
            })
    });

    HostCpuDiagnostics {
        fseventsd,
        sample_count: samples.len(),
        sample_interval_ms: if samples.len() > 1 {
            HOST_CPU_SAMPLE_INTERVAL.as_millis() as u64
        } else {
            0
        },
        warning: sustained_high_cpu.then(|| {
            "fseventsd CPU exceeded 100% in three samples one second apart. Inspect active filesystem watchers and Spotlight Search Privacy for worktree target directories; these samples do not establish the cause.".to_string()
        }),
    }
}

fn is_fseventsd(snapshot: &ProcessSnapshot) -> bool {
    snapshot
        .command
        .split_whitespace()
        .next()
        .and_then(|command| Path::new(command).file_name())
        .is_some_and(|name| name == "fseventsd")
}

/// Every process of this computer. `ps` answers on macOS and Linux; Windows has
/// none, so the process list of the operating system is read there.
fn collect_process_snapshots() -> Result<Vec<ProcessSnapshot>, String> {
    if cfg!(windows) {
        system_process_snapshots()
    } else {
        ps_process_snapshots("ps")
    }
}

fn ps_process_snapshots(program: &str) -> Result<Vec<ProcessSnapshot>, String> {
    let output = gwt_core::process::hidden_command(program)
        .args(["axww", "-o", "pid=,ppid=,%cpu=,rss=,etime=,command="])
        .output()
        .map_err(|error| format!("The process list could not be read: {program}: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "The process list could not be read: {program} ended with {}",
            output.status
        ));
    }
    Ok(parse_process_snapshots(&String::from_utf8_lossy(
        &output.stdout,
    )))
}

/// CPU is the share used between two readings, as `ps` cannot give it here.
fn system_process_snapshots() -> Result<Vec<ProcessSnapshot>, String> {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

    let refresh = ProcessRefreshKind::nothing()
        .with_cpu()
        .with_memory()
        .with_exe(UpdateKind::OnlyIfNotSet)
        .with_cmd(UpdateKind::OnlyIfNotSet)
        .without_tasks();
    let mut system =
        System::new().map_err(|error| format!("The process list could not be read: {error}"))?;
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, refresh);
    std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, refresh);
    if system.processes().is_empty() {
        return Err("The process list could not be read: it came back empty".to_string());
    }
    Ok(system
        .processes()
        .iter()
        .map(|(pid, process)| ProcessSnapshot {
            pid: pid.as_u32(),
            ppid: process.parent().map(sysinfo::Pid::as_u32),
            cpu_percent: Some(f64::from(process.cpu_usage())),
            rss_bytes: Some(process.memory()),
            elapsed: Some(elapsed_label(process.run_time())),
            command: process_command(process.exe(), process.cmd(), process.name()),
        })
        .collect())
}

/// The program with its full path, then its arguments: what `ps` prints. A
/// process whose path this user may not read keeps its name.
fn process_command(
    exe: Option<&Path>,
    args: &[std::ffi::OsString],
    name: &std::ffi::OsStr,
) -> String {
    let program = exe
        .map(Path::as_os_str)
        .filter(|path| !path.is_empty())
        .or_else(|| args.first().map(std::ffi::OsString::as_os_str))
        .unwrap_or(name);
    std::iter::once(program)
        .chain(args.iter().skip(1).map(std::ffi::OsString::as_os_str))
        .map(|part| part.to_string_lossy())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The elapsed time as `ps` writes it: `[[dd-]hh:]mm:ss`.
fn elapsed_label(seconds: u64) -> String {
    let (days, hours) = (seconds / 86_400, seconds / 3_600 % 24);
    let (minutes, seconds) = (seconds / 60 % 60, seconds % 60);
    match (days, hours) {
        (0, 0) => format!("{minutes:02}:{seconds:02}"),
        (0, _) => format!("{hours:02}:{minutes:02}:{seconds:02}"),
        _ => format!("{days}-{hours:02}:{minutes:02}:{seconds:02}"),
    }
}

fn parse_process_snapshots(text: &str) -> Vec<ProcessSnapshot> {
    text.lines()
        .filter_map(parse_process_snapshot_line)
        .collect()
}

fn parse_process_snapshot_line(line: &str) -> Option<ProcessSnapshot> {
    let mut parts = line.split_whitespace();
    let pid = parts.next()?.parse().ok()?;
    let ppid = parts.next().and_then(|value| value.parse().ok());
    let cpu_percent = parts.next().and_then(|value| value.parse().ok());
    // Both macOS and Linux ps report RSS in KiB.
    let rss_bytes = parts
        .next()
        .and_then(|value| value.parse::<u64>().ok())
        .and_then(|kib| kib.checked_mul(1024));
    let elapsed = parts.next().map(ToString::to_string);
    let command = parts.collect::<Vec<_>>().join(" ");
    if command.is_empty() {
        return None;
    }
    Some(ProcessSnapshot {
        pid,
        ppid,
        cpu_percent,
        rss_bytes,
        elapsed,
        command,
    })
}

fn is_gwt_process(snapshot: &ProcessSnapshot) -> bool {
    let command = snapshot.command.as_str();
    if command.contains("chroma_index_runner")
        || command.contains("/gwtd")
        || command.contains("\\gwtd.exe")
    {
        return false;
    }
    command.contains("\\gwt.exe")
        || command.contains("/GWT.app/Contents/MacOS/gwt")
        || command.contains("/target/debug/gwt")
        || command.contains("/target/release/gwt")
}

fn is_chroma_runner_process(snapshot: &ProcessSnapshot) -> bool {
    snapshot.command.contains("chroma_index_runner")
}

fn collect_binary_diagnostics() -> BinaryDiagnostics {
    let current_exe_path = std::env::current_exe().ok();
    let current_gwtd_path = current_gwtd_candidate(current_exe_path.as_deref());
    let current_gwt_path = current_gwt_candidate(current_exe_path.as_deref());
    BinaryDiagnostics {
        installed_gwt: hash_file(Path::new("/Applications/GWT.app/Contents/MacOS/gwt")),
        installed_gwtd: hash_file(Path::new("/Applications/GWT.app/Contents/MacOS/gwtd")),
        current_gwt: current_gwt_path.as_deref().and_then(hash_file),
        current_gwtd: current_gwtd_path.as_deref().and_then(hash_file),
        current_exe: current_exe_path.as_deref().and_then(hash_file),
    }
}

fn current_gwt_candidate(current_exe: Option<&Path>) -> Option<PathBuf> {
    let current_exe = current_exe?;
    match current_exe.file_name().and_then(|name| name.to_str()) {
        Some("gwt") => Some(current_exe.to_path_buf()),
        Some("gwtd") => Some(current_exe.with_file_name("gwt")),
        _ => None,
    }
}

fn current_gwtd_candidate(current_exe: Option<&Path>) -> Option<PathBuf> {
    let current_exe = current_exe?;
    match current_exe.file_name().and_then(|name| name.to_str()) {
        Some("gwtd") => Some(current_exe.to_path_buf()),
        Some("gwt") => Some(current_exe.with_file_name("gwtd")),
        _ => None,
    }
}

fn collect_runtime_diagnostics() -> RuntimeDiagnostics {
    let runtime_dir = gwt_core::paths::gwt_runtime_dir();
    let manifest_path = gwt_core::runtime::project_index_runtime_manifest_path();
    let legacy_runner_path = gwt_core::paths::gwt_runtime_runner_path();
    let manifest = read_runtime_manifest_runner(&runtime_dir, &manifest_path);
    RuntimeDiagnostics {
        runtime_dir: runtime_dir.display().to_string(),
        manifest_path: manifest_path.display().to_string(),
        manifest_runner_path: manifest
            .runner_path
            .as_ref()
            .map(|path| path.display().to_string()),
        manifest_runner_hash: manifest.runner_hash,
        legacy_runner_path: legacy_runner_path.display().to_string(),
        legacy_runner_hash: hash_file(&legacy_runner_path).map(|file| file.sha256_16),
        bundled_runner_hash: gwt_core::runtime::bundled_project_index_runner_hash(),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct RuntimeManifestRunner {
    runner_path: Option<PathBuf>,
    runner_hash: Option<String>,
}

fn read_runtime_manifest_runner(runtime_dir: &Path, manifest_path: &Path) -> RuntimeManifestRunner {
    let Ok(bytes) = fs::read(manifest_path) else {
        return RuntimeManifestRunner::default();
    };
    let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
        return RuntimeManifestRunner::default();
    };
    let runner = value.get("runner");
    let runner_hash = runner
        .and_then(|runner| runner.get("sha256_16"))
        .and_then(Value::as_str)
        .map(ToString::to_string);
    let runner_path = runner
        .and_then(|runner| runner.get("path"))
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .map(|path| {
            if path.is_absolute() {
                path
            } else {
                runtime_dir.join(path)
            }
        });
    RuntimeManifestRunner {
        runner_path,
        runner_hash,
    }
}

fn collect_recent_log_budget(
    projects_dir: &Path,
    file_limit: usize,
    lines_per_file: usize,
) -> LogBudgetDiagnostics {
    let mut files = Vec::new();
    collect_project_log_files(projects_dir, &mut files);
    files.sort_by_key(|(modified, _)| Reverse(*modified));

    let mut diagnostics = LogBudgetDiagnostics::default();
    for (_modified, path) in files.into_iter().take(file_limit) {
        let Ok(content) = fs::read_to_string(&path) else {
            continue;
        };
        diagnostics.inspected_files += 1;
        let lines = content.lines().rev().take(lines_per_file);
        count_log_budget_from_lines(lines, &mut diagnostics);
    }
    diagnostics
}

fn collect_project_log_files(dir: &Path, files: &mut Vec<(SystemTime, PathBuf)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        collect_log_files_in_dir(&path.join("logs"), files);
    }
}

fn collect_log_files_in_dir(log_dir: &Path, files: &mut Vec<(SystemTime, PathBuf)>) {
    let Ok(entries) = fs::read_dir(log_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !name.starts_with("gwt.log.") {
            continue;
        }
        let modified = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .unwrap_or(UNIX_EPOCH);
        files.push((modified, path));
    }
}

fn count_log_budget_from_lines<'a>(
    lines: impl Iterator<Item = &'a str>,
    diagnostics: &mut LogBudgetDiagnostics,
) {
    for line in lines {
        diagnostics.inspected_lines += 1;
        if line.contains("project index status runner completed for worktree") {
            diagnostics.status_completed_info += 1;
        }
        if line.contains("/internal/hook-live") && line.contains("\"status\":204") {
            diagnostics.hook_live_204_info += 1;
        }
    }
}

fn hash_file(path: &Path) -> Option<FileHash> {
    let bytes = fs::read(path).ok()?;
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    let metadata = fs::metadata(path).ok()?;
    Some(FileHash {
        path: path.display().to_string(),
        sha256_16: hex::encode(hasher.finalize())[..16].to_string(),
        size_bytes: metadata.len(),
        modified_unix_seconds: metadata
            .modified()
            .ok()
            .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
            .map(|duration| duration.as_secs()),
    })
}

fn hashes_differ(left: Option<&FileHash>, right: Option<&FileHash>) -> Option<bool> {
    Some(left?.sha256_16 != right?.sha256_16)
}

fn unexpected_error(err: impl ToString) -> SpecOpsError {
    SpecOpsError::from(ApiError::Unexpected(err.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_string()).collect()
    }

    #[test]
    fn parses_diagnostics_cpu_json() {
        assert_eq!(
            parse(&s(&["cpu", "--json"])).unwrap(),
            DiagnosticsCommand::Cpu { json: true }
        );
        assert!(parse(&s(&["cpu"])).is_err());
    }

    #[test]
    fn cpu_diagnostics_json_includes_host_cpu() {
        let repo = tempfile::tempdir().expect("temporary repository path");
        let diagnostics = collect_cpu_diagnostics(repo.path());
        let payload = serde_json::to_value(diagnostics).expect("serializable CPU diagnostics");

        assert!(
            payload.get("host_cpu").is_some_and(Value::is_object),
            "CPU diagnostics must include the host_cpu object"
        );
        assert!(
            payload
                .get("index_resources")
                .and_then(|resources| resources.get("broker_queue_depth"))
                .is_some_and(Value::is_u64),
            "CPU diagnostics must include the index resource counters"
        );
    }

    #[test]
    fn parses_ps_output_and_classifies_gwt_processes() {
        let text = "\
  935     1 100.2 4096 02:17:18 /Applications/GWT.app/Contents/MacOS/gwt
936 935 78.4 2048 00:00:05 /Users/me/.gwt/runtime/venvs/chroma/bin/python /Users/me/.gwt/runtime/runners/chroma_index_runner-abc.py --action status
1200 1 0.0 1024 00:01:00 /Users/me/project/target/debug/gwtd diagnostics cpu --json
346 1 125.0 512 12:00:00 /System/Library/Frameworks/CoreServices.framework/Frameworks/FSEvents.framework/Support/fseventsd
1201 1 0.0 128 00:00:01 /usr/bin/grep fseventsd
";
        let snapshots = parse_process_snapshots(text);
        assert_eq!(snapshots.len(), 5);
        assert_eq!(snapshots[0].pid, 935);
        assert_eq!(snapshots[0].cpu_percent, Some(100.2));
        assert!(is_gwt_process(&snapshots[0]));
        assert!(is_chroma_runner_process(&snapshots[1]));
        assert!(!is_gwt_process(&snapshots[2]));
        assert!(is_fseventsd(&snapshots[3]));
        assert!(!is_fseventsd(&snapshots[4]));
    }

    #[test]
    fn a_process_list_that_cannot_be_read_says_why() {
        let reason = ps_process_snapshots("gwt-test-no-such-program").unwrap_err();
        assert!(
            reason.starts_with("The process list could not be read: gwt-test-no-such-program: "),
            "{reason}"
        );
    }

    /// Windows has no `ps`: the same list comes from the operating system.
    #[test]
    fn the_operating_system_list_holds_this_process() {
        let snapshots = system_process_snapshots().expect("process list");
        let own = snapshots
            .iter()
            .find(|snapshot| snapshot.pid == std::process::id())
            .expect("this test process");
        assert!(own.rss_bytes.is_some_and(|bytes| bytes > 0));
        assert!(own.cpu_percent.is_some_and(f64::is_finite));
        assert!(own.ppid.is_some() && own.elapsed.is_some());
        let exe = std::env::current_exe().unwrap();
        assert!(own.command.contains(&*exe.to_string_lossy()), "{own:?}");
    }

    #[test]
    fn windows_paths_are_told_apart_like_the_others() {
        let snapshot = |exe: &str, args: &[&str]| ProcessSnapshot {
            pid: 1,
            ppid: None,
            cpu_percent: None,
            rss_bytes: None,
            elapsed: None,
            command: process_command(
                Some(Path::new(exe)),
                &args
                    .iter()
                    .map(std::ffi::OsString::from)
                    .collect::<Vec<_>>(),
                std::ffi::OsStr::new("name"),
            ),
        };
        let gwt = snapshot(r"C:\Program Files\GWT\gwt.exe", &["gwt.exe", "--no-open"]);
        assert_eq!(gwt.command, r"C:\Program Files\GWT\gwt.exe --no-open");
        assert!(is_gwt_process(&gwt));
        assert!(!is_gwt_process(&snapshot(
            r"C:\Program Files\GWT\gwtd.exe",
            &["gwtd.exe"]
        )));
        let runner = snapshot(
            r"C:\py\python.exe",
            &["python", r"C:\x\chroma_index_runner-a.py"],
        );
        assert!(is_chroma_runner_process(&runner) && !is_gwt_process(&runner));
        assert_eq!(
            process_command(None, &[], std::ffi::OsStr::new("System")),
            "System"
        );
    }

    #[test]
    fn elapsed_time_is_written_like_ps() {
        for (seconds, label) in [(5, "00:05"), (3_605, "01:00:05"), (187_265, "2-04:01:05")] {
            assert_eq!(elapsed_label(seconds), label);
        }
    }

    #[test]
    fn process_snapshot_json_reports_rss_bytes_or_null() {
        let measured = parse_process_snapshot_line("935 1 100.2 4096 02:17:18 /target/debug/gwt")
            .expect("process with RSS");
        let unavailable =
            parse_process_snapshot_line("936 1 0.0 - 00:00:05 python chroma_index_runner")
                .expect("process without RSS");
        let measured = serde_json::to_value(measured).unwrap();
        let unavailable = serde_json::to_value(unavailable).unwrap();

        assert_eq!(measured["rss_bytes"], 4_194_304);
        assert_eq!(measured["elapsed"], "02:17:18");
        assert_eq!(measured["command"], "/target/debug/gwt");
        assert!(unavailable.get("rss_bytes").unwrap().is_null());
        assert_eq!(unavailable["command"], "python chroma_index_runner");
    }

    #[test]
    fn host_cpu_warns_after_three_high_samples() {
        let sample = parse_process_snapshot_line("346 1 125.0 512 12:00:00 /usr/libexec/fseventsd");
        let samples = [sample.clone(), sample.clone(), sample.clone()];
        let diagnostics = summarize_host_cpu_samples(&samples);

        assert_eq!(diagnostics.fseventsd, sample);
        assert_eq!(diagnostics.sample_count, 3);
        assert_eq!(diagnostics.sample_interval_ms, 1_000);
        assert!(diagnostics.warning.is_some());
    }

    #[test]
    fn host_cpu_does_not_warn_for_transient_or_incomplete_overage() {
        let sample = parse_process_snapshot_line("346 1 125.0 512 12:00:00 /usr/libexec/fseventsd");
        let mut samples = [sample.clone(), sample.clone(), sample.clone()];
        assert!(summarize_host_cpu_samples(&samples[..1]).warning.is_none());

        samples[1] = None;
        assert!(summarize_host_cpu_samples(&samples).warning.is_none());

        samples[1] = sample;
        samples[1].as_mut().unwrap().cpu_percent = Some(100.0);
        assert!(summarize_host_cpu_samples(&samples).warning.is_none());

        samples[1].as_mut().unwrap().cpu_percent = Some(f64::NAN);
        assert!(summarize_host_cpu_samples(&samples).warning.is_none());

        samples[1].as_mut().unwrap().cpu_percent = Some(125.0);
        samples[1].as_mut().unwrap().pid = 347;
        assert!(summarize_host_cpu_samples(&samples).warning.is_none());

        let unavailable = collect_host_cpu_diagnostics(&[]);
        assert!(unavailable.fseventsd.is_none());
        assert_eq!(unavailable.sample_interval_ms, 0);
        assert!(unavailable.warning.is_none());
    }

    #[test]
    fn counts_recent_status_and_hook_live_log_lines() {
        let mut diagnostics = LogBudgetDiagnostics::default();
        count_log_budget_from_lines(
            [
                r#"{"message":"project index status runner completed for worktree"}"#,
                r#"{"method":"POST","path":"/internal/hook-live","status":204}"#,
                r#"{"method":"POST","path":"/internal/hook-live","status":500}"#,
            ]
            .into_iter(),
            &mut diagnostics,
        );

        assert_eq!(diagnostics.inspected_lines, 3);
        assert_eq!(diagnostics.status_completed_info, 1);
        assert_eq!(diagnostics.hook_live_204_info, 1);
    }
}
