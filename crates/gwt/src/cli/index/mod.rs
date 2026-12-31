//! `index.*` JSON operation family module (SPEC-1942 SC-027 split).
//!
//! - `mod.rs` (this file): argv `parse`, top-level `run` dispatch, the
//!   command implementations (`run_status` / `run_rebuild`), the family
//!   `tests` block, and shared error helpers (`io_error` / `runtime_error`).
//! - `runtime.rs`: [`runtime::IndexContext`] + Python runner integration
//!   (`run_runner_status` / `run_runner_rebuild` / `parse_runner_json` /
//!   `render_index_status` / `format_runner_failure`).
//! - `audit.rs`: append-only JSONL audit logging for `index status` and
//!   `index rebuild`.

mod audit;
mod repair;
pub mod runtime;

use gwt_github::{client::ApiError, SpecOpsError};

use super::{CliEnv, CliParseError};

use audit::{
    audit_log_dir, audit_rebuild_result, audit_rebuild_start, audit_runner_progress, audit_status,
    audit_status_failure,
};
use repair::RepairOutcome;
use runtime::{
    format_runner_failure, parse_runner_json, rebuild_actions, render_index_status,
    resolve_index_context, run_runner_rebuild, run_runner_rebuild_with_repair, run_runner_status,
    IndexContext, RebuildAction,
};

/// The only collection `index.repair` recovers (SPEC #1939 / Issue #4205).
const REPAIR_COLLECTION: &str = "issues";

/// Carries the submitting call's job identifier into the detached worker so
/// both halves of one repair name the same job.
const REPAIR_JOB_ID_ENV: &str = "GWT_INDEX_REPAIR_JOB_ID";

/// Marks an `index.rebuild` that a one-shot `search` handed over, as
/// `<scope>` or `<scope>@<worktree hash>`. It runs as the background repair
/// that search would have run itself, not as a manual rebuild.
const SEARCH_REPAIR_ENV: &str = "GWT_INDEX_SEARCH_REPAIR";

/// SPEC-1942 command model for `index.*` JSON operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IndexCommand {
    /// `index.status`.
    Status,
    /// `index.rebuild`.
    Rebuild { scope: IndexScope },
    /// Request cancellation of an issues rebuild.
    Cancel,
    /// Explicitly repair the issues index.
    ///
    /// Issue #4435: the default submits the job to a detached worker and
    /// answers immediately. `wait` keeps the blocking form, which is what the
    /// worker itself runs.
    Repair { wait: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndexScope {
    All,
    Issues,
    Specs,
    Memory,
    Discussions,
    Board,
    Works,
    Reports,
    Files,
    FilesDocs,
}

pub fn parse(args: &[String]) -> Result<IndexCommand, CliParseError> {
    let (head, rest) = args.split_first().ok_or(CliParseError::Usage)?;
    match head.as_str() {
        "status" => {
            if !rest.is_empty() {
                return Err(CliParseError::Usage);
            }
            Ok(IndexCommand::Status)
        }
        "rebuild" => Ok(IndexCommand::Rebuild {
            scope: parse_rebuild_scope(rest)?,
        }),
        "cancel" | "repair" => {
            let wait = rest.iter().any(|arg| arg == "--wait");
            let scope_args: Vec<String> = rest
                .iter()
                .filter(|arg| *arg != "--wait")
                .cloned()
                .collect();
            if !scope_args.is_empty() && parse_rebuild_scope(&scope_args)? != IndexScope::Issues {
                return Err(CliParseError::Usage);
            }
            Ok(if head == "cancel" {
                if wait {
                    return Err(CliParseError::Usage);
                }
                IndexCommand::Cancel
            } else {
                IndexCommand::Repair { wait }
            })
        }
        other => Err(CliParseError::UnknownSubcommand(other.to_string())),
    }
}

fn parse_rebuild_scope(args: &[String]) -> Result<IndexScope, CliParseError> {
    if args.is_empty() {
        return Ok(IndexScope::All);
    }
    if args.len() != 2 || args[0] != "--scope" {
        return Err(CliParseError::Usage);
    }
    match args[1].as_str() {
        "all" => Ok(IndexScope::All),
        "issues" => Ok(IndexScope::Issues),
        "specs" => Ok(IndexScope::Specs),
        "memory" => Ok(IndexScope::Memory),
        "discussions" => Ok(IndexScope::Discussions),
        "board" => Ok(IndexScope::Board),
        "works" => Ok(IndexScope::Works),
        "reports" => Ok(IndexScope::Reports),
        "files" => Ok(IndexScope::Files),
        "files-docs" => Ok(IndexScope::FilesDocs),
        other => Err(CliParseError::UnknownSubcommand(other.to_string())),
    }
}

pub fn run<E: CliEnv>(
    env: &mut E,
    cmd: IndexCommand,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    match cmd {
        IndexCommand::Status => run_status(env, out),
        IndexCommand::Rebuild { scope } => run_rebuild(env, scope, false, out),
        IndexCommand::Repair { wait } => run_repair(env, wait, out),
        IndexCommand::Cancel => {
            let context = resolve_index_context(env.repo_path())?;
            let repo_hash = context.repo_hash.as_str();
            let scope_dir = gwt_core::index::paths::gwt_index_root()
                .join(repo_hash)
                .join("issues");
            // The request also stops later rebuilds until `index.repair`, so
            // it is recorded only when there is a rebuild to stop.
            if !crate::index_status_projection::issue_build_is_active(&scope_dir)
                && !crate::index_worker::rebuild_job_is_live(
                    repo_hash,
                    crate::index_worker::IndexRebuildScope::Issues,
                    None,
                )
            {
                out.push_str("issues: no rebuild is running; nothing was cancelled\n");
                return Ok(0);
            }
            std::fs::create_dir_all(&scope_dir)
                .and_then(|()| std::fs::write(scope_dir.join("cancel-requested"), b""))
                .map_err(|err| SpecOpsError::from(ApiError::Unexpected(err.to_string())))?;
            out.push_str(
                "issues: cancellation requested; rebuilds stay stopped until index.repair\n",
            );
            Ok(0)
        }
    }
}

fn run_status<E: CliEnv>(env: &mut E, out: &mut String) -> Result<i32, SpecOpsError> {
    let context = resolve_index_context(env.repo_path())?;
    let report = gwt_core::runtime::ensure_project_index_runtime().map_err(runtime_error)?;
    let output = run_runner_status(&context)?;
    if !output.status.success() {
        out.push_str("runtime: error\n");
        out.push_str(&format_runner_failure(&output));
        let log_dir = audit_log_dir(&context);
        let _ = audit_status_failure(
            &log_dir,
            &context,
            &format_runner_failure(&output),
            output.status.code().unwrap_or(1),
        );
        return Ok(1);
    }

    let mut payload = parse_runner_json(&output.stdout)?;
    let resources = crate::index_resources::collect_index_resources();
    runtime::apply_search_readiness(&mut payload, &resources);
    render_index_status(out, &report, &payload);
    crate::index_resources::render_index_resources(out, &resources);
    let log_dir = audit_log_dir(&context);
    let _ = audit_status(&log_dir, &context, &report, &payload, 0);
    Ok(0)
}

fn run_rebuild<E: CliEnv>(
    env: &mut E,
    scope: IndexScope,
    repair: bool,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    if let Ok(target) = gwt_core::env::var(SEARCH_REPAIR_ENV) {
        return Ok(
            match crate::index_search::run_handed_over_repair(env.repo_path(), &target) {
                Ok(()) => 0,
                Err(error) => {
                    out.push_str(&format!("{target}: error\n{error}\n"));
                    1
                }
            },
        );
    }
    let context = resolve_index_context(env.repo_path())?;
    let report = gwt_core::runtime::ensure_project_index_runtime().map_err(runtime_error)?;
    out.push_str(&format!(
        "runtime: ready asset={} smoke={}\n",
        report.runner_hash,
        if report.runner_smoke_tested {
            "passed"
        } else {
            "skipped"
        }
    ));

    let mut ok = true;
    for action in rebuild_actions(scope) {
        match run_coordinated_action(&context, action, repair) {
            Ok(()) => out.push_str(&format!("{}: ok\n", action.label)),
            Err(error) => {
                ok = false;
                out.push_str(&format!("{}: error\n", action.label));
                out.push_str(&error);
                if !error.ends_with('\n') {
                    out.push('\n');
                }
            }
        }
    }

    Ok(if ok { 0 } else { 1 })
}

/// Run one rebuild action under the host-wide index coordinator.
///
/// Manual rebuilds coordinate host-wide like every other index build
/// (SPEC #1939 Phase 70 FR-379/FR-383): at most one heavy runner tree, manual
/// priority above background repair.
fn run_coordinated_action(
    context: &IndexContext,
    action: RebuildAction,
    repair: bool,
) -> Result<(), String> {
    let log_dir = audit_log_dir(context);
    let _ = audit_rebuild_start(&log_dir, context, action.label);
    let coordinator_worktree = action
        .needs_worktree_hash
        .then(|| context.worktree_hash.clone());
    crate::index_worker::run_coordinated_index_job(
        context.repo_hash.as_str(),
        action.label,
        coordinator_worktree.as_deref(),
        gwt_core::index_coordinator::JobPriority::ManualRebuild,
        Some(&gwt_core::index_coordinator::HeavyHolderContext {
            project_root: context.project_root.clone(),
            action: action.action.to_string(),
            qos: "interactive".to_string(),
            session_id: None,
            artifact_lock: None,
        }),
        || {
            let output = if repair {
                run_runner_rebuild_with_repair(context, action, "interactive", true)
            } else {
                run_runner_rebuild(context, action, "interactive")
            }
            .map_err(|err| err.to_string())?;
            let _ = audit_runner_progress(&log_dir, context, action.label, &output.stderr);
            let _ = audit_rebuild_result(&log_dir, context, action.label, &output);
            if !output.status.success() {
                return Err(format_runner_failure(&output));
            }
            // PR #3301 review: interactive QoS never yields today, but a
            // yielded payload must still resume instead of being
            // recorded as a completed build.
            if crate::index_worker::runner_payload_yielded(&output.stdout) {
                return Ok(crate::index_worker::BuildStep::Yielded);
            }
            Ok(crate::index_worker::BuildStep::Done(()))
        },
    )
    .map(|_| ())
}

/// `index.repair` (Issue #4435).
///
/// The default submits the job and answers immediately; `wait` runs it here
/// and reports the collection's post-run repair state. Either way the caller
/// gets a structured, non-empty verdict that names the collection and the job.
fn run_repair<E: CliEnv>(env: &mut E, wait: bool, out: &mut String) -> Result<i32, SpecOpsError> {
    let context = resolve_index_context(env.repo_path())?;
    gwt_core::runtime::ensure_project_index_runtime().map_err(runtime_error)?;
    let job = std::env::var(REPAIR_JOB_ID_ENV)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| {
            repair::job_id(
                context.repo_hash.as_str(),
                REPAIR_COLLECTION,
                &repair::new_run_token(),
            )
        });

    let probe = probe_repair_status(&context);
    let scope = probe
        .as_ref()
        .ok()
        .and_then(|payload| repair::scope_status(payload, REPAIR_COLLECTION).cloned());
    let health_error = probe.as_ref().err().cloned();

    if !repair::repair_required(scope.as_ref()) {
        let outcome = RepairOutcome::NotRequired;
        repair::render_report(
            out,
            REPAIR_COLLECTION,
            &job,
            &outcome,
            scope.as_ref(),
            health_error.as_deref(),
        );
        return Ok(outcome.exit_code());
    }

    let outcome = if wait {
        match run_coordinated_action(&context, repair_action(), true) {
            Ok(()) => RepairOutcome::Completed,
            Err(detail) => RepairOutcome::Failed { detail },
        }
    } else {
        match submit_detached_repair(&context, &job) {
            Ok(()) => RepairOutcome::Submitted,
            Err(detail) => RepairOutcome::Refused { detail },
        }
    };

    // A waiting run changed the collection, so report what it left behind
    // rather than the state we probed before it started (AC-3).
    let (scope, health_error) = if wait {
        let after = probe_repair_status(&context);
        let scope = after
            .as_ref()
            .ok()
            .and_then(|payload| repair::scope_status(payload, REPAIR_COLLECTION).cloned());
        let error = after.as_ref().err().cloned();
        (scope, error)
    } else {
        (scope, health_error)
    };

    repair::render_report(
        out,
        REPAIR_COLLECTION,
        &job,
        &outcome,
        scope.as_ref(),
        health_error.as_deref(),
    );
    Ok(outcome.exit_code())
}

fn repair_action() -> RebuildAction {
    rebuild_actions(IndexScope::Issues)
        .into_iter()
        .next()
        .expect("the issues scope always yields its rebuild action")
}

/// Read the collection's health without holding any index lease.
fn probe_repair_status(context: &IndexContext) -> Result<serde_json::Value, String> {
    let output = run_runner_status(context).map_err(|err| err.to_string())?;
    if !output.status.success() {
        return Err(format_runner_failure(&output));
    }
    parse_runner_json(&output.stdout).map_err(|err| err.to_string())
}

/// Hand the repair to a detached copy of this binary and return.
///
/// The worker re-enters `index.repair` with `wait`, so the whole coordinated
/// job — admission, heavy lease, the ten-minute runner — runs there instead of
/// holding the caller's process silent for its entire duration (Issue #4435).
fn submit_detached_repair(context: &IndexContext, job: &str) -> Result<(), String> {
    spawn_detached_operation(
        &context.project_root,
        (REPAIR_JOB_ID_ENV, job),
        r#"{"schema_version":1,"operation":"index.repair","params":{"scope":"issues","wait":true}}"#,
    )
}

/// Hand a rebuild that a one-shot search needs to a detached copy of this
/// binary, because the search exits before its own threads could finish it.
pub(crate) fn submit_detached_rebuild(
    project_root: &std::path::Path,
    scope: &str,
    worktree_hash: Option<&str>,
) -> Result<(), String> {
    let target = match worktree_hash {
        Some(hash) => format!("{scope}@{hash}"),
        None => scope.to_string(),
    };
    let envelope = serde_json::json!({
        "schema_version": 1,
        "operation": "index.rebuild",
        "params": {"scope": scope},
    });
    spawn_detached_operation(
        project_root,
        (SEARCH_REPAIR_ENV, &target),
        &envelope.to_string(),
    )
}

#[cfg(test)]
thread_local! {
    /// The current executable is the test binary here, so tests record what
    /// would have been started.
    pub(crate) static DETACHED_OPERATIONS: std::cell::RefCell<Vec<(String, String)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
fn spawn_detached_operation(
    _project_root: &std::path::Path,
    (key, value): (&str, &str),
    envelope: &str,
) -> Result<(), String> {
    DETACHED_OPERATIONS.with(|operations| {
        operations
            .borrow_mut()
            .push((format!("{key}={value}"), envelope.to_string()))
    });
    Ok(())
}

#[cfg(not(test))]
fn spawn_detached_operation(
    project_root: &std::path::Path,
    (key, value): (&str, &str),
    envelope: &str,
) -> Result<(), String> {
    use std::io::Write as _;
    use std::process::Stdio;

    let exe = std::env::current_exe().map_err(|err| format!("current executable: {err}"))?;
    let mut child = gwt_core::process::hidden_command(exe)
        .current_dir(project_root)
        .env(key, value)
        .stdin(Stdio::piped())
        // The worker outlives this process; inheriting the caller's pipes
        // would keep them open and make a capturing caller block on a job it
        // was explicitly told not to wait for.
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| format!("could not start the repair worker: {err}"))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "the repair worker exposed no stdin".to_string())?;
    stdin
        .write_all(envelope.as_bytes())
        .map_err(|err| format!("could not hand the envelope to the repair worker: {err}"))?;
    Ok(())
}

fn runtime_error(err: gwt_core::GwtError) -> SpecOpsError {
    SpecOpsError::from(ApiError::Unexpected(
        gwt_core::runtime::project_index_runtime_error_text(&err),
    ))
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::runtime::IndexContext;
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_string()).collect()
    }

    fn run_git_at(path: &Path, args: &[&str]) {
        // Host Git configuration must not reach a fixture repository.
        let output = gwt_core::test_support::fixture_git_command(path)
            .args(args)
            .output()
            .unwrap_or_else(|err| panic!("git {args:?}: {err}"));
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn make_bare_workspace_with_worktree(home: &Path) -> PathBuf {
        let bare = home.join("gwt.git");
        let bootstrap = home.join(".bootstrap");
        let develop = home.join("develop");
        std::fs::create_dir_all(home).expect("workspace home");
        run_git_at(home, &["init", "--bare", bare.to_str().unwrap()]);
        run_git_at(
            &bare,
            &[
                "remote",
                "add",
                "origin",
                "https://github.com/example/gwt.git",
            ],
        );
        run_git_at(home, &["clone", bare.to_str().unwrap(), ".bootstrap"]);
        run_git_at(&bootstrap, &["config", "user.email", "test@example.com"]);
        run_git_at(&bootstrap, &["config", "user.name", "Test User"]);
        run_git_at(&bootstrap, &["checkout", "-b", "develop"]);
        run_git_at(&bootstrap, &["commit", "--allow-empty", "-m", "init"]);
        run_git_at(&bootstrap, &["push", "origin", "develop"]);
        run_git_at(
            &bare,
            &["worktree", "add", develop.to_str().unwrap(), "develop"],
        );
        std::fs::remove_dir_all(&bootstrap).expect("remove bootstrap");
        develop
    }

    #[test]
    fn cancel_issues_records_request_without_bootstrapping_python() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tmp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(tmp.path());
        let repo = make_bare_workspace_with_worktree(&tmp.path().join("workspace"));
        let context = resolve_index_context(&repo).unwrap();
        let mut env = crate::cli::env::TestEnv::new(tmp.path().join("cache"));
        env.repo_path = repo;
        let issues = gwt_core::index::paths::gwt_index_root()
            .join(context.repo_hash.as_str())
            .join("issues");
        let marker = issues.join("cancel-requested");
        let mut cancel = || {
            let mut out = String::new();
            let command = parse(&s(&["cancel", "--scope", "issues"])).unwrap();
            assert_eq!(run(&mut env, command, &mut out).unwrap(), 0);
            out
        };

        // With nothing to stop, the request must not stop later rebuilds.
        assert!(cancel().contains("no rebuild is running"));
        assert!(!marker.exists());

        // A rebuild that still waits for its turn holds only the job.
        let coordinator = gwt_core::index_coordinator::IndexCoordinator::open_default().unwrap();
        let job = coordinator
            .request_job(
                &gwt_core::index_coordinator::TargetKey::repo_shared(
                    context.repo_hash.as_str(),
                    "issues",
                ),
                gwt_core::index_coordinator::JobPriority::Background,
                std::time::Duration::from_secs(5),
            )
            .unwrap();
        assert!(cancel().contains("until index.repair"));
        assert!(marker.exists());
        drop(job);

        std::fs::remove_file(&marker).unwrap();
        std::fs::create_dir_all(issues.join("build")).unwrap();
        let build = std::fs::File::create(issues.join("build/.lock")).unwrap();
        fs2::FileExt::lock_exclusive(&build).unwrap();
        cancel();
        assert!(marker.exists());
        assert!(!context.python.exists());
    }

    #[test]
    fn parses_index_status_and_rebuild_scope() {
        assert_eq!(parse(&s(&["status"])).unwrap(), IndexCommand::Status);
        assert_eq!(
            parse(&s(&["rebuild", "--scope", "files-docs"])).unwrap(),
            IndexCommand::Rebuild {
                scope: IndexScope::FilesDocs
            }
        );
        assert_eq!(
            parse(&s(&["rebuild"])).unwrap(),
            IndexCommand::Rebuild {
                scope: IndexScope::All
            }
        );
    }

    /// Issue #4435: `index.repair` submits by default and only blocks when
    /// the caller — or the worker it spawned — asks for `--wait`.
    #[test]
    fn parses_index_repair_wait_flag() {
        assert_eq!(
            parse(&s(&["repair"])).unwrap(),
            IndexCommand::Repair { wait: false }
        );
        assert_eq!(
            parse(&s(&["repair", "--scope", "issues", "--wait"])).unwrap(),
            IndexCommand::Repair { wait: true }
        );
        assert_eq!(parse(&s(&["cancel"])).unwrap(), IndexCommand::Cancel);
        assert!(parse(&s(&["cancel", "--wait"])).is_err());
        assert!(parse(&s(&["repair", "--scope", "specs"])).is_err());
    }

    #[test]
    fn parses_index_rebuild_memory_scope() {
        assert_eq!(
            parse(&s(&["rebuild", "--scope", "memory"])).unwrap(),
            IndexCommand::Rebuild {
                scope: IndexScope::Memory
            }
        );
    }

    #[test]
    fn parses_index_rebuild_discussions_scope() {
        assert_eq!(
            parse(&s(&["rebuild", "--scope", "discussions"])).unwrap(),
            IndexCommand::Rebuild {
                scope: IndexScope::Discussions
            }
        );
    }

    #[test]
    fn parses_index_rebuild_board_scope() {
        assert_eq!(
            parse(&s(&["rebuild", "--scope", "board"])).unwrap(),
            IndexCommand::Rebuild {
                scope: IndexScope::Board
            }
        );
    }

    #[test]
    fn index_context_uses_active_worktree_for_workspace_home() {
        let temp = tempfile::tempdir().expect("tempdir");
        let develop = make_bare_workspace_with_worktree(temp.path());

        let context = super::runtime::resolve_index_context(temp.path()).expect("index context");

        assert_eq!(
            dunce::canonicalize(&context.project_root).expect("context root"),
            dunce::canonicalize(&develop).expect("develop root")
        );
        assert_eq!(
            context.repo_hash.as_str(),
            gwt_core::repo_hash::compute_repo_hash("https://github.com/example/gwt.git").as_str()
        );
        assert_eq!(
            context.worktree_hash,
            gwt_core::worktree_hash::compute_worktree_hash(&develop)
                .expect("develop hash")
                .to_string()
        );
    }

    #[test]
    fn audit_log_dir_uses_project_scoped_gwt_log_directory() {
        let dir = tempfile::tempdir().unwrap();
        let project_root = dir.path().join("repo");
        std::fs::create_dir_all(&project_root).unwrap();
        let project_hash = gwt_core::repo_hash::compute_path_hash(&project_root);
        let context = IndexContext {
            project_root,
            repo_hash: gwt_core::repo_hash::compute_repo_hash(
                "https://github.com/example/project.git",
            ),
            worktree_hash: "feedfacecafebeef".to_string(),
            python: PathBuf::from("python"),
            runner: PathBuf::from("runner.py"),
        };

        let log_dir = audit_log_dir(&context);

        assert!(log_dir.ends_with(
            PathBuf::from("projects")
                .join(project_hash.as_str())
                .join("logs")
        ));
        assert!(!log_dir.ends_with(PathBuf::from(".gwt").join("logs")));
    }

    #[test]
    fn renders_runtime_and_scope_health() {
        let report = gwt_core::runtime::ProjectIndexRuntimeReport {
            runner_hash: "aaaaaaaaaaaaaaaa".to_string(),
            requirements_hash: "bbbbbbbbbbbbbbbb".to_string(),
            runner_smoke_tested: true,
            ..Default::default()
        };
        let payload = serde_json::json!({
            "runtime": {
                "healthy": true,
                "reason": "ready",
                "asset_hash": "cccccccccccccccc",
                "smoke_test": "passed"
            },
            "status": {
                "reports": {
                    "healthy": true,
                    "repair_required": false,
                    "reason": "ready",
                    "document_count": 3
                },
                "files": {
                    "healthy": false,
                    "repair_required": true,
                    "reason": "build_incomplete",
                    "document_count": 0,
                    "build_progress": {
                        "done": 16,
                        "total": 64,
                        "phase": "base",
                        "updated_at": "2026-10-15T00:00:00Z",
                        "resumable": true
                    }
                }
            }
        });
        let mut out = String::new();
        render_index_status(&mut out, &report, &payload);
        assert!(out.contains("runtime: ready asset=cccccccccccccccc smoke=passed"));
        assert!(out.contains("reports: ready reason=ready documents=3 repair_required=false"));
        assert!(out
            .contains("files: unhealthy reason=build_incomplete documents=0 repair_required=true"));
        assert!(out.contains("files: build phase=base done=16 total=64 resumable=true"));
    }

    #[test]
    fn runtime_readiness_matches_the_query_worker_and_search_admission() {
        let report = gwt_core::runtime::ProjectIndexRuntimeReport::default();
        for (model_state, heavy_status_available, heavy_held, healthy, reason) in [
            ("cold", true, false, false, "query_worker_cold"),
            ("warming", true, true, false, "query_worker_warming"),
            ("warm", true, true, false, "search_heavy_lease_unavailable"),
            ("warm", true, false, true, "ready"),
            (
                "warm",
                false,
                false,
                false,
                "search_coordinator_unavailable",
            ),
        ] {
            let mut payload = serde_json::json!({
                "runtime": {"healthy": true, "reason": "ready", "asset_hash": "asset", "smoke_test": "passed"}
            });
            let resources = crate::index_resources::IndexResourceDiagnostics {
                query_worker: crate::index_resources::QueryWorkerStatus {
                    model_state,
                    ..Default::default()
                },
                heavy_status_available,
                heavy_held,
                ..Default::default()
            };
            runtime::apply_search_readiness(&mut payload, &resources);
            assert_eq!(payload["runtime"]["healthy"], healthy, "{model_state}");
            assert_eq!(payload["runtime"]["reason"], reason);
            let mut out = String::new();
            render_index_status(&mut out, &report, &payload);
            if healthy {
                assert!(
                    out.contains("runtime: ready asset=asset smoke=passed"),
                    "{out}"
                );
            } else {
                assert!(out.contains("runtime: not_ready"), "{out}");
                assert!(out.contains(&format!("reason={reason}")), "{out}");
                assert!(out.contains("asset=asset smoke=passed"), "{out}");
            }
        }
    }

    #[test]
    fn query_readiness_preserves_a_runtime_smoke_failure() {
        let mut payload = serde_json::json!({
            "runtime": {"healthy": false, "reason": "smoke_failed", "smoke_test": "failed"}
        });
        let original = payload.clone();
        runtime::apply_search_readiness(
            &mut payload,
            &crate::index_resources::IndexResourceDiagnostics::default(),
        );
        assert_eq!(payload, original);
    }

    #[test]
    fn renders_memory_scope_health() {
        let report = gwt_core::runtime::ProjectIndexRuntimeReport {
            runner_hash: "aaaaaaaaaaaaaaaa".to_string(),
            requirements_hash: "bbbbbbbbbbbbbbbb".to_string(),
            runner_smoke_tested: true,
            ..Default::default()
        };
        let payload = serde_json::json!({
            "runtime": {
                "healthy": true,
                "reason": "ready",
                "asset_hash": "cccccccccccccccc",
                "smoke_test": "passed"
            },
            "status": {
                "memory": {
                    "healthy": true,
                    "repair_required": false,
                    "reason": "ready",
                    "document_count": 234
                }
            }
        });
        let mut out = String::new();
        render_index_status(&mut out, &report, &payload);
        assert!(
            out.contains("memory: ready reason=ready documents=234 repair_required=false"),
            "render output missing memory line:\n{out}"
        );
    }

    #[test]
    fn audit_status_writes_to_unified_gwt_log_jsonl() {
        let dir = tempfile::tempdir().unwrap();
        let context = IndexContext {
            project_root: dir.path().join("repo"),
            repo_hash: gwt_core::repo_hash::compute_repo_hash(
                "https://github.com/example/project.git",
            ),
            worktree_hash: "feedfacecafebeef".to_string(),
            python: PathBuf::from("python"),
            runner: PathBuf::from("runner.py"),
        };
        let report = gwt_core::runtime::ProjectIndexRuntimeReport {
            runner_hash: "aaaaaaaaaaaaaaaa".to_string(),
            requirements_hash: "bbbbbbbbbbbbbbbb".to_string(),
            runner_smoke_tested: true,
            runner_updated: true,
            ..Default::default()
        };
        let payload = serde_json::json!({
            "runtime": {
                "reason": "ready",
                "asset_hash": "aaaaaaaaaaaaaaaa",
                "smoke_test": "passed"
            },
            "status": {
                "files-docs": {
                    "healthy": true,
                    "repair_required": false,
                    "reason": "ready",
                    "document_count": 16,
                    "last_repair_at": "2026-04-24T06:15:20Z"
                }
            }
        });

        audit_status(dir.path(), &context, &report, &payload, 0).unwrap();

        let log_path = gwt_core::logging::current_log_file(dir.path());
        let content = std::fs::read_to_string(log_path).unwrap();
        assert!(content.contains("\"target\":\"gwt::index\""), "{content}");
        assert!(
            content.contains("\"message\":\"project_index_status\""),
            "{content}"
        );
        assert!(content.contains("\"status\":\"ready\""), "{content}");
        assert!(content.contains("\"repair_required\":false"), "{content}");
        assert!(content.contains("\"runner\":true"), "{content}");
        assert!(content.contains("\"files-docs\""), "{content}");
        assert!(
            content.contains("\"last_repair_at\":\"2026-04-24T06:15:20Z\""),
            "{content}"
        );
        assert!(!dir.path().join("index.log").exists());
    }

    #[test]
    fn audit_status_marks_unhealthy_scope_as_repair_required() {
        let dir = tempfile::tempdir().unwrap();
        let context = IndexContext {
            project_root: dir.path().join("repo"),
            repo_hash: gwt_core::repo_hash::compute_repo_hash(
                "https://github.com/example/project.git",
            ),
            worktree_hash: "feedfacecafebeef".to_string(),
            python: PathBuf::from("python"),
            runner: PathBuf::from("runner.py"),
        };
        let report = gwt_core::runtime::ProjectIndexRuntimeReport {
            runner_hash: "aaaaaaaaaaaaaaaa".to_string(),
            requirements_hash: "bbbbbbbbbbbbbbbb".to_string(),
            runner_smoke_tested: true,
            ..Default::default()
        };
        let payload = serde_json::json!({
            "status": {
                "specs": {
                    "healthy": false,
                    "repair_required": true,
                    "reason": "count_mismatch",
                    "document_count": 1
                },
                "files": {
                    "healthy": true,
                    "repair_required": false,
                    "reason": "ready",
                    "document_count": 310
                }
            }
        });

        audit_status(dir.path(), &context, &report, &payload, 0).unwrap();

        let log_path = gwt_core::logging::current_log_file(dir.path());
        let content = std::fs::read_to_string(log_path).unwrap();
        assert!(
            content.contains("\"status\":\"repair_required\""),
            "{content}"
        );
        assert!(content.contains("\"repair_required\":true"), "{content}");
        assert!(
            content.contains("\"unhealthy_scopes\":[\"specs\"]"),
            "{content}"
        );
        assert!(
            content.contains("\"reason\":\"count_mismatch\""),
            "{content}"
        );
        assert!(!dir.path().join("index.log").exists());
    }

    #[test]
    fn audit_runner_progress_translates_stderr_ndjson_to_unified_log() {
        let dir = tempfile::tempdir().unwrap();
        let context = IndexContext {
            project_root: dir.path().join("repo"),
            repo_hash: gwt_core::repo_hash::compute_repo_hash(
                "https://github.com/example/project.git",
            ),
            worktree_hash: "feedfacecafebeef".to_string(),
            python: PathBuf::from("python"),
            runner: PathBuf::from("runner.py"),
        };
        let stderr = br#"{"phase":"indexing","scope":"files-docs","done":0,"total":16}
not json
{"phase":"complete","scope":"files-docs","indexed":16,"total":16}
"#;

        audit_runner_progress(dir.path(), &context, "files-docs", stderr).unwrap();

        let log_path = gwt_core::logging::current_log_file(dir.path());
        let content = std::fs::read_to_string(log_path).unwrap();
        assert_eq!(content.lines().count(), 2);
        assert!(content.contains("\"phase\":\"indexing\""), "{content}");
        assert!(content.contains("\"phase\":\"complete\""), "{content}");
        assert!(content.contains("\"scope\":\"files-docs\""), "{content}");
        assert!(!content.contains("not json"), "{content}");
        assert!(!dir.path().join("index.log").exists());
    }

    /// Phase 70 T-IDX-401 (Issue #3264): manual rebuild coordinates through
    /// the host-wide coordinator and reports per-action results.
    #[cfg(unix)]
    #[test]
    fn run_rebuild_coordinates_and_reports_per_action_result() {
        use gwt_core::test_support::{ScopedEnvOverride, ScopedGwtHome};
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().expect("tempdir");
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&home).expect("home");
        let _home = ScopedGwtHome::set(&home);
        // The fixture home is pinned for this thread only and a child process
        // does not receive it, so the fake runner is told where the
        // coordinator keeps its state instead of deriving that from its HOME.
        let _coordinator = ScopedEnvOverride::set(
            "GWT_FAKE_RUNNER_COORDINATOR",
            gwt_core::index_coordinator::coordinator_root(),
        );

        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        run_git_at(tmp.path(), &["init", repo.to_str().unwrap()]);
        run_git_at(&repo, &["config", "user.email", "test@example.com"]);
        run_git_at(&repo, &["config", "user.name", "Test User"]);
        run_git_at(
            &repo,
            &[
                "remote",
                "add",
                "origin",
                "https://github.com/example/project.git",
            ],
        );
        std::fs::write(repo.join("README.md"), "# repo\n").expect("readme");
        run_git_at(&repo, &["add", "README.md"]);
        run_git_at(&repo, &["commit", "-m", "init"]);

        let log = tmp.path().join("runner-log.txt");
        let ticket_record = tmp.path().join("runner-ticket.json");
        let python = gwt_core::runtime::project_index_python_path();
        std::fs::create_dir_all(python.parent().expect("venv dir")).expect("create venv dir");
        std::fs::write(
            &python,
            format!(
                "#!/bin/sh\nif [ -f \"$GWT_FAKE_RUNNER_COORDINATOR/heavy.ticket.json\" ]; then cp \"$GWT_FAKE_RUNNER_COORDINATOR/heavy.ticket.json\" \"{}\"; fi\necho \"$@\" >> \"{}\"\nprintf '{{\"ok\": true}}\\n'\n",
                ticket_record.display(), log.display()
            ),
        )
        .expect("fake python");
        std::fs::set_permissions(&python, std::fs::Permissions::from_mode(0o755))
            .expect("chmod fake python");

        let mut env = crate::cli::env::TestEnv::new(tmp.path().join("cache"));
        env.repo_path = repo.clone();
        let mut out = String::new();
        let code = run(
            &mut env,
            IndexCommand::Rebuild {
                scope: IndexScope::Issues,
            },
            &mut out,
        )
        .expect("rebuild runs");
        assert_eq!(code, 0, "rebuild must succeed: {out}");
        assert!(out.contains("issues: ok"), "{out}");
        let calls = std::fs::read_to_string(&log).unwrap_or_default();
        assert!(calls.contains("--action index-issues"), "{calls}");
        assert!(
            calls.contains("--qos interactive"),
            "manual rebuild runs at interactive QoS: {calls}"
        );
        let ticket: serde_json::Value =
            serde_json::from_slice(&std::fs::read(ticket_record).expect("holder ticket recorded"))
                .unwrap();
        assert_eq!(
            ticket["holder_context"]["project_root"],
            repo.canonicalize().unwrap().to_string_lossy().as_ref()
        );
        assert_eq!(ticket["holder_context"]["action"], "index-issues");
        assert_eq!(ticket["holder_context"]["qos"], "interactive");
    }
}
