//! Manual update check/apply and read-only update settings status.
//!
//! SPEC-1942 SC-027 split: `mod.rs` keeps the public CLI entry points
//! (`UpdateRunMode`, `parse_args`, `run`, `run_internal_apply_update`,
//! `run_internal_run_installer`). The `UpdateCliOps` trait and its production
//! `RealUpdateCliOps` impl live in the private sibling `ops` module; tests
//! live in the `#[cfg(test)] mod tests` sibling.

mod ops;
#[cfg(test)]
mod tests;

use gwt_core::timestamp::UtcTimestamp;
use gwt_core::update::{
    self, InstallerKind, PreparedPayload, UpdateApplyOutcome, UpdateResumeMarker, UpdateState,
};

use ops::{RealUpdateCliOps, UpdateCliOps};

pub(super) fn run_settings_status<E: super::CliEnv>(
    env: &E,
    project_root: Option<&std::path::Path>,
    out: &mut String,
) -> Result<i32, gwt_github::SpecOpsError> {
    let requested = project_root.unwrap_or_else(|| env.repo_path());
    let canonical = std::fs::canonicalize(requested).map_err(gwt_github::SpecOpsError::LocalIo)?;
    if !canonical.is_dir() {
        return Err(gwt_github::SpecOpsError::LocalIo(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "update.settings.status project_root must be a directory",
        )));
    }
    let project_root = gwt_core::paths::resolve_current_worktree_root(&canonical);
    gwt_core::paths::record_operation_project_store(&project_root);
    let status =
        crate::update_settings::status(&project_root).map_err(gwt_github::SpecOpsError::LocalIo)?;
    out.push_str(&serde_json::to_string(&status).map_err(super::serde_as_api_error)?);
    out.push('\n');
    Ok(0)
}

/// Parsed form of `gwtd update` arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateRunMode {
    /// Only check and report; do not download or apply.
    CheckOnly,
    /// Check and, with user approval, download and apply.
    Apply,
}

enum RunOutcome {
    Code(i32),
    ExitSuccess,
}

const UPDATE_AWAITING_RESTART: &str =
    "An update is already awaiting restart. Let it finish before applying another update.\n";

/// Parse `gwtd update [--check]` arguments.
pub fn parse_args(args: &[String]) -> UpdateRunMode {
    if args.iter().any(|a| a == "--check") {
        UpdateRunMode::CheckOnly
    } else {
        UpdateRunMode::Apply
    }
}

fn run_with(ops: &mut impl UpdateCliOps, cmd: UpdateRunMode) -> RunOutcome {
    if ops.is_ci() {
        ops.write_stdout("Update check skipped in CI environment.\n");
        return RunOutcome::Code(0);
    }

    let force = true; // `gwtd update` always ignores the TTL cache
    let current_exe = ops.current_exe().ok();
    let state = ops.check_for_executable(force, current_exe.as_deref());

    match state {
        UpdateState::UpToDate { .. } => {
            ops.write_stdout("gwt is up to date.\n");
            RunOutcome::Code(0)
        }
        UpdateState::Failed { message, .. } => {
            ops.write_stderr(&format!("Update check failed: {message}\n"));
            RunOutcome::Code(1)
        }
        UpdateState::Available {
            current,
            latest,
            asset_url,
            ..
        } => {
            ops.write_stdout(&format!("Update available: v{current} → v{latest}\n"));

            if cmd == UpdateRunMode::CheckOnly {
                return RunOutcome::Code(0);
            }

            let Some(asset_url) = asset_url else {
                ops.write_stderr("No suitable update asset found for this platform.\n");
                return RunOutcome::Code(1);
            };

            ops.write_stdout("Apply update now? [Y/n] ");
            let _ = ops.flush_stdout();

            let mut line = String::new();
            match ops.read_line(&mut line) {
                Err(_) => {
                    ops.write_stderr("Failed to read input.\n");
                    return RunOutcome::Code(1);
                }
                // The input ended before an answer. Only an entered empty line
                // takes the default.
                Ok(0) => {
                    ops.write_stderr("No answer was given. Update cancelled.\n");
                    return RunOutcome::Code(1);
                }
                Ok(_) => {}
            }
            let answer = line.trim().to_ascii_lowercase();
            if !answer.is_empty() && answer != "y" {
                ops.write_stdout("Update cancelled.\n");
                return RunOutcome::Code(0);
            }

            ops.write_stdout(&format!("Downloading v{latest}...\n"));
            let payload = match ops.prepare_update(&latest, &asset_url) {
                Ok(payload) => payload,
                Err(error) => {
                    ops.write_stderr(&format!("Download failed: {error}\n"));
                    return RunOutcome::Code(1);
                }
            };

            match ops.apply_in_running_gui(&latest, &asset_url, &payload) {
                Ok(true) => {
                    ops.write_stdout(&format!("Update v{latest} requested in the running GUI.\n"));
                    return RunOutcome::Code(0);
                }
                Ok(false) => {}
                Err(error) => {
                    ops.write_stderr(&format!(
                        "Could not request the update in the running GUI: {error}. Use its update button, or quit it and retry this command.\n"
                    ));
                    return RunOutcome::Code(1);
                }
            }

            let current_exe = match ops.current_exe() {
                Ok(path) => path,
                Err(error) => {
                    ops.write_stderr(&format!("Failed to locate current executable: {error}\n"));
                    return RunOutcome::Code(1);
                }
            };

            let args_file = match &payload {
                PreparedPayload::PortableBinary { path }
                | PreparedPayload::Installer { path, .. } => {
                    path.parent().map(|dir| dir.join("restart-args.json"))
                }
            };
            let Some(args_file) = args_file else {
                ops.write_stderr("Invalid payload path.\n");
                return RunOutcome::Code(1);
            };

            let _manifest_lock =
                match update::pending_update_manifest_lock(&update::pending_update_dir()) {
                    Ok(lock) => lock,
                    Err(error) => {
                        ops.write_stderr(&format!("Failed to apply update: {error}\n"));
                        return RunOutcome::Code(1);
                    }
                };
            if update::update_awaits_restart(UtcTimestamp::now()) {
                ops.write_stderr(UPDATE_AWAITING_RESTART);
                return RunOutcome::Code(1);
            }

            let restart_args = ops.current_args();
            if let Err(error) = ops.write_restart_args_file(&args_file, restart_args.clone()) {
                ops.write_stderr(&format!("Failed to write restart args: {error}\n"));
                return RunOutcome::Code(1);
            }

            let helper_exe = if cfg!(windows) {
                match ops.make_helper_copy(&current_exe, &latest) {
                    Ok(path) => path,
                    Err(error) => {
                        ops.write_stderr(&format!("Failed to create update helper: {error}\n"));
                        return RunOutcome::Code(1);
                    }
                }
            } else {
                current_exe.clone()
            };

            let old_pid = std::process::id();
            let mut marker = UpdateResumeMarker {
                from_version: current,
                to_version: latest.clone(),
                started_at: UtcTimestamp::now().to_rfc3339(),
                restart_args,
                projects: Vec::new(),
                attempt: 1,
                helper_pid: Some(old_pid),
                target_exe: update::update_resume_target(),
                os_restart_required: false,
            };
            if let Err(error) = update::persist_update_resume_marker(&marker) {
                ops.write_stderr(&format!("Failed to apply update: {error}\n"));
                return RunOutcome::Code(1);
            }

            let result = match payload {
                PreparedPayload::PortableBinary { path } => ops.spawn_internal_apply_update(
                    &helper_exe,
                    old_pid,
                    &current_exe,
                    &path,
                    &args_file,
                ),
                PreparedPayload::Installer { path, kind } => ops.spawn_internal_run_installer(
                    &helper_exe,
                    old_pid,
                    &current_exe,
                    &path,
                    kind,
                    &args_file,
                ),
            };

            match result {
                Ok(helper_pid) => {
                    marker.helper_pid = Some(helper_pid);
                    // The helper refuses to apply until the parent has published its PID.
                    if let Err(error) = update::persist_update_resume_marker(&marker) {
                        ops.write_stderr(&format!("Failed to track update helper: {error}\n"));
                        return RunOutcome::Code(1);
                    }
                    ops.write_stdout(&format!("Updating to v{latest}... restarting.\n"));
                    RunOutcome::ExitSuccess
                }
                Err(error) => {
                    ops.write_stderr(&format!("Failed to apply update: {error}\n"));
                    if let Err(cleanup) = update::clear_update_resume_marker() {
                        ops.write_stderr(&format!("{cleanup}\n"));
                    }
                    RunOutcome::Code(1)
                }
            }
        }
    }
}

/// Run the update command.
///
/// Returns the process exit code (0 = success, non-zero = error).
pub fn run(cmd: UpdateRunMode) -> i32 {
    let mut ops = RealUpdateCliOps::default();
    if cmd == UpdateRunMode::Apply && !ops.is_ci() {
        if let Some(settlement) =
            update::settle_cli_update_resume_marker(env!("CARGO_PKG_VERSION"), UtcTimestamp::now())
        {
            let result = settlement.result;
            let message = format!("{}\n", result.notice());
            return match result.outcome {
                UpdateApplyOutcome::Success => {
                    ops.write_stdout(&message);
                    0
                }
                UpdateApplyOutcome::Failure => {
                    ops.write_stderr(&message);
                    1
                }
            };
        }
        if let Some(waiting) = update::update_awaiting_os_restart() {
            ops.write_stdout(&format!(
                "{}\n",
                update::os_restart_notice(&waiting.to_version)
            ));
            return 0;
        }
        if update::update_awaits_restart(UtcTimestamp::now()) {
            ops.write_stderr(UPDATE_AWAITING_RESTART);
            return 1;
        }
    }
    match run_with(&mut ops, cmd) {
        RunOutcome::Code(code) => code,
        RunOutcome::ExitSuccess => std::process::exit(0),
    }
}

/// Parse `gwtd __internal apply-update` arguments and execute the internal update helper.
///
/// argv format: `--old-pid <pid> --target <path> --source <path> --args-file <path>`
pub fn run_internal_apply_update(args: &[String]) -> i32 {
    let old_pid = parse_flag_u32(args, "--old-pid");
    let target = parse_flag_path(args, "--target");
    let source = parse_flag_path(args, "--source");
    let args_file = parse_flag_path(args, "--args-file");

    let (Some(old_pid), Some(target), Some(source), Some(args_file)) =
        (old_pid, target, source, args_file)
    else {
        eprintln!("gwtd __internal apply-update: missing required arguments");
        eprintln!("  Usage: --old-pid <pid> --target <path> --source <path> --args-file <path>");
        return 1;
    };

    match gwt_core::update::internal_apply_update(old_pid, &target, &source, &args_file) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("apply-update failed: {e}");
            1
        }
    }
}

/// Parse `gwtd __internal run-installer` arguments and execute the installer helper.
///
/// argv format: `--old-pid <pid> --target <path> --installer <path> --installer-kind <kind> --args-file <path>`
pub fn run_internal_run_installer(args: &[String]) -> i32 {
    let old_pid = parse_flag_u32(args, "--old-pid");
    let target = parse_flag_path(args, "--target");
    let installer = parse_flag_path(args, "--installer");
    let args_file = parse_flag_path(args, "--args-file");
    let kind_str = parse_flag_str(args, "--installer-kind");

    let kind = match kind_str.as_deref() {
        Some("mac_dmg") => InstallerKind::MacDmg,
        Some("mac_pkg") => InstallerKind::MacPkg,
        Some("windows_msi") => InstallerKind::WindowsMsi,
        other => {
            eprintln!("Unknown installer kind: {other:?}");
            return 1;
        }
    };

    let (Some(old_pid), Some(target), Some(installer), Some(args_file)) =
        (old_pid, target, installer, args_file)
    else {
        eprintln!("gwtd __internal run-installer: missing required arguments");
        return 1;
    };

    match gwt_core::update::internal_run_installer(old_pid, &target, &installer, kind, &args_file) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("run-installer failed: {e}");
            1
        }
    }
}

fn parse_flag_str(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}

fn parse_flag_u32(args: &[String], flag: &str) -> Option<u32> {
    parse_flag_str(args, flag).and_then(|s| s.parse().ok())
}

fn parse_flag_path(args: &[String], flag: &str) -> Option<std::path::PathBuf> {
    parse_flag_str(args, flag).map(std::path::PathBuf::from)
}
