//! Project index runtime helpers (SPEC-1942 SC-027 split).
//!
//! Hosts the [`IndexContext`] and every helper that drives the embedded
//! Python runner: discovering the venv path, invoking the runner with
//! `--action status` / `--action index-*`, parsing its JSON payload, and
//! rendering the status output. Error helpers ([`io_error`]) live alongside
//! since they only matter for runner-bound errors.

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};

use gwt_core::{repo_hash::RepoHash, worktree_hash::compute_worktree_hash};
use gwt_github::{client::ApiError, SpecOpsError};
use serde_json::Value;

use super::IndexScope;

#[derive(Debug, Clone)]
pub(crate) struct IndexContext {
    pub project_root: PathBuf,
    pub repo_hash: RepoHash,
    pub worktree_hash: String,
    pub python: PathBuf,
    pub runner: PathBuf,
}

pub(crate) fn resolve_index_context(repo_path: &Path) -> Result<IndexContext, SpecOpsError> {
    let project_root = crate::index_worker::default_project_index_worktree_root(repo_path)
        .unwrap_or_else(|| {
            repo_path
                .canonicalize()
                .unwrap_or_else(|_| repo_path.to_path_buf())
        });
    let repo_hash = crate::index_worker::detect_repo_hash(repo_path)
        .or_else(|| crate::index_worker::detect_repo_hash(&project_root))
        .ok_or_else(|| {
            SpecOpsError::from(ApiError::Unexpected(
                "could not resolve project index repo hash from git origin".to_string(),
            ))
        })?;
    let worktree_hash = compute_worktree_hash(&project_root)
        .map_err(|err| SpecOpsError::from(ApiError::Unexpected(err.to_string())))?
        .to_string();
    Ok(IndexContext {
        project_root,
        repo_hash,
        worktree_hash,
        python: project_index_python_path(),
        runner: gwt_core::runtime::project_index_runner_path(),
    })
}

fn project_index_python_path() -> PathBuf {
    gwt_core::runtime::project_index_python_path()
}

/// HOME / USERPROFILE for a runner child whose caller pins its home.
///
/// The runner derives `~/.gwt` from HOME / USERPROFILE while this process
/// resolves it through `gwt_home()`, and the common child boundary does not
/// forward a pinned HOME (SPEC #4072). Without a pin this is empty and the
/// child inherits the process environment unchanged.
pub(crate) fn runner_home_env() -> Vec<(OsString, OsString)> {
    gwt_config::home::gwt_home_override()
        .map(|home| {
            ["HOME", "USERPROFILE"]
                .map(|key| (OsString::from(key), home.clone().into_os_string()))
                .into()
        })
        .unwrap_or_default()
}

pub(crate) fn run_runner_status(
    context: &IndexContext,
) -> Result<std::process::Output, SpecOpsError> {
    gwt_core::process::hidden_command(&context.python)
        .arg(&context.runner)
        .arg("--action")
        .arg("status")
        .arg("--repo-hash")
        .arg(context.repo_hash.as_str())
        .arg("--worktree-hash")
        .arg(&context.worktree_hash)
        .arg("--file-index-protocol")
        .arg("v2")
        .current_dir(&context.project_root)
        .output()
        .map_err(io_error)
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct RebuildAction {
    pub label: &'static str,
    pub action: &'static str,
    pub scope: Option<&'static str>,
    pub needs_worktree_hash: bool,
}

pub(crate) fn rebuild_actions(scope: IndexScope) -> Vec<RebuildAction> {
    let all = vec![
        RebuildAction {
            label: "issues",
            action: "index-issues",
            scope: None,
            needs_worktree_hash: false,
        },
        RebuildAction {
            label: "memory",
            action: "index-memory",
            scope: None,
            needs_worktree_hash: false,
        },
        RebuildAction {
            label: "discussions",
            action: "index-discussions",
            scope: None,
            needs_worktree_hash: false,
        },
        RebuildAction {
            label: "board",
            action: "index-board",
            scope: None,
            needs_worktree_hash: false,
        },
        RebuildAction {
            label: "works",
            action: "index-works",
            scope: None,
            needs_worktree_hash: false,
        },
        RebuildAction {
            label: "reports",
            action: "index-reports",
            scope: None,
            needs_worktree_hash: false,
        },
        RebuildAction {
            label: "files",
            action: "index-files",
            scope: Some("files"),
            needs_worktree_hash: true,
        },
        RebuildAction {
            label: "files-docs",
            action: "index-files",
            scope: Some("files-docs"),
            needs_worktree_hash: true,
        },
    ];
    match scope {
        IndexScope::All => all,
        IndexScope::Issues => all.into_iter().filter(|a| a.label == "issues").collect(),
        IndexScope::Specs => all.into_iter().filter(|a| a.label == "issues").collect(),
        IndexScope::Memory => all.into_iter().filter(|a| a.label == "memory").collect(),
        IndexScope::Discussions => all
            .into_iter()
            .filter(|a| a.label == "discussions")
            .collect(),
        IndexScope::Board => all.into_iter().filter(|a| a.label == "board").collect(),
        IndexScope::Works => all.into_iter().filter(|a| a.label == "works").collect(),
        IndexScope::Reports => all.into_iter().filter(|a| a.label == "reports").collect(),
        IndexScope::Files => all.into_iter().filter(|a| a.label == "files").collect(),
        IndexScope::FilesDocs => all
            .into_iter()
            .filter(|a| a.label == "files-docs")
            .collect(),
    }
}

pub(crate) fn run_runner_rebuild(
    context: &IndexContext,
    action: RebuildAction,
    qos: &str,
) -> Result<std::process::Output, SpecOpsError> {
    run_runner_rebuild_with_repair(context, action, qos, false)
}

pub(crate) fn run_runner_rebuild_with_repair(
    context: &IndexContext,
    action: RebuildAction,
    qos: &str,
    repair: bool,
) -> Result<std::process::Output, SpecOpsError> {
    #[cfg(test)]
    LEGACY_REBUILD_RUNNER_CALLS.fetch_add(1, Ordering::Relaxed);
    let args = rebuild_runner_args(context, action, qos);
    #[cfg(test)]
    let args = rebuild_runner_fixture_args().unwrap_or(args);
    let mut command = gwt_core::process::hidden_command(&context.python);
    command
        .args(args)
        .envs(runner_home_env())
        .current_dir(&context.project_root);
    if repair && action.label == "issues" {
        command.arg("--repair");
    }
    if action.label == "issues" {
        gwt_core::index::runtime::run_issue_index_command(&command).map_err(io_error)
    } else {
        command.output().map_err(io_error)
    }
}

// Fixture selection belongs to process execution, never canonical argv generation.
#[cfg(test)]
pub(crate) fn rebuild_runner_fixture_args() -> Option<Vec<OsString>> {
    if gwt_core::env::var_os("GWT_INDEX_TEST_REBUILD_FAILURE").as_deref()
        == Some(std::ffi::OsStr::new("1"))
    {
        return Some(vec![
            OsString::from("--ignored"),
            OsString::from("--exact"),
            OsString::from("index_worker::tests::rebuild_runner_failure_fixture"),
            OsString::from("--nocapture"),
        ]);
    }
    if gwt_core::env::var_os("GWT_INDEX_TEST_REBUILD_HANG").as_deref()
        == Some(std::ffi::OsStr::new("1"))
    {
        return Some(vec![
            OsString::from("--ignored"),
            OsString::from("--exact"),
            OsString::from("index_worker::tests::rebuild_runner_hang_fixture"),
            OsString::from("--nocapture"),
        ]);
    }

    None
}

pub(crate) fn rebuild_runner_args(
    context: &IndexContext,
    action: RebuildAction,
    qos: &str,
) -> Vec<OsString> {
    let mut args = vec![
        context.runner.clone().into_os_string(),
        OsString::from("--action"),
        OsString::from(action.action),
        OsString::from("--repo-hash"),
        OsString::from(context.repo_hash.as_str()),
        OsString::from("--project-root"),
        context.project_root.clone().into_os_string(),
        OsString::from("--mode"),
        OsString::from(if action.label == "issues" {
            gwt_core::index::runtime::issue_rebuild_mode(
                &gwt_core::index::paths::gwt_index_root(),
                context.repo_hash.as_str(),
            )
        } else if qos == "background" && !action.needs_worktree_hash {
            "incremental"
        } else {
            "full"
        }),
        OsString::from("--qos"),
        OsString::from(qos),
    ];
    if action.needs_worktree_hash {
        args.extend([
            OsString::from("--worktree-hash"),
            OsString::from(&context.worktree_hash),
        ]);
    }
    if let Some(scope) = action.scope {
        args.extend([OsString::from("--scope"), OsString::from(scope)]);
    }
    args
}

#[cfg(test)]
static LEGACY_REBUILD_RUNNER_CALLS: AtomicUsize = AtomicUsize::new(0);

#[cfg(test)]
pub(crate) fn reset_legacy_rebuild_runner_calls() {
    LEGACY_REBUILD_RUNNER_CALLS.store(0, Ordering::Relaxed);
}

#[cfg(test)]
pub(crate) fn legacy_rebuild_runner_calls() -> usize {
    LEGACY_REBUILD_RUNNER_CALLS.load(Ordering::Relaxed)
}

pub(crate) fn parse_runner_json(stdout: &[u8]) -> Result<Value, SpecOpsError> {
    serde_json::from_slice(stdout).map_err(|err| {
        SpecOpsError::from(ApiError::Unexpected(format!(
            "project index status returned invalid JSON: {err}"
        )))
    })
}

pub(crate) fn apply_search_readiness(
    payload: &mut Value,
    resources: &crate::index_resources::IndexResourceDiagnostics,
) {
    let Some(payload) = payload.as_object_mut() else {
        return;
    };
    let Some(runtime) = payload
        .entry("runtime")
        .or_insert_with(|| serde_json::json!({}))
        .as_object_mut()
    else {
        return;
    };
    // An available query worker cannot repair an unhealthy runtime asset or smoke test.
    if runtime.get("healthy").and_then(Value::as_bool) == Some(false) {
        return;
    }
    let reason = match resources.query_worker.model_state {
        "warm" if !resources.heavy_status_available => "search_coordinator_unavailable",
        "warm" if resources.heavy_held => "search_heavy_lease_unavailable",
        "warm" => "ready",
        "warming" => "query_worker_warming",
        _ => "query_worker_cold",
    };
    runtime.insert("healthy".to_string(), Value::Bool(reason == "ready"));
    runtime.insert("reason".to_string(), Value::String(reason.to_string()));
}

pub fn render_index_status(
    out: &mut String,
    report: &gwt_core::runtime::ProjectIndexRuntimeReport,
    payload: &Value,
) {
    let runtime = payload.get("runtime").unwrap_or(&Value::Null);
    let healthy = runtime.get("healthy").and_then(Value::as_bool) != Some(false);
    let reason = runtime
        .get("reason")
        .and_then(Value::as_str)
        .unwrap_or(if healthy { "ready" } else { "unknown" });
    let state = if healthy {
        reason.to_string()
    } else {
        format!("not_ready reason={reason}")
    };
    let asset_hash = runtime
        .get("asset_hash")
        .and_then(Value::as_str)
        .unwrap_or(report.runner_hash.as_str());
    out.push_str(&format!(
        "runtime: {state} asset={asset_hash} smoke={}\n",
        runtime.get("smoke_test").and_then(Value::as_str).unwrap_or(
            if report.runner_smoke_tested {
                "passed"
            } else {
                "skipped"
            }
        )
    ));
    out.push_str(&format!(
        "runtime_repaired: runner={} requirements={} manifest={} venv_created={} venv_rebuilt={} dependencies={}\n",
        report.runner_updated,
        report.requirements_updated,
        report.manifest_updated,
        report.venv_created,
        report.venv_rebuilt,
        report.dependencies_installed
    ));
    if let Some(status) = payload.get("status").and_then(Value::as_object) {
        for scope in [
            "issues",
            "specs",
            "memory",
            "discussions",
            "board",
            "works",
            "reports",
            "files",
            "files-docs",
        ] {
            if let Some(scope_status) = status.get(scope) {
                let healthy = scope_status
                    .get("healthy")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let repair = scope_status
                    .get("repair_required")
                    .and_then(Value::as_bool)
                    .unwrap_or(!healthy);
                let reason = scope_status
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                let count = scope_status
                    .get("document_count")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                out.push_str(&format!(
                    "{scope}: {} reason={reason} documents={count} repair_required={repair}\n",
                    if healthy { "ready" } else { "unhealthy" }
                ));
                if let Some(progress) = scope_status
                    .get("build_progress")
                    .and_then(Value::as_object)
                {
                    out.push_str(&format!(
                        "{scope}: build phase={} done={} total={} resumable={}\n",
                        progress
                            .get("phase")
                            .and_then(Value::as_str)
                            .unwrap_or("unknown"),
                        progress.get("done").and_then(Value::as_u64).unwrap_or(0),
                        progress.get("total").and_then(Value::as_u64).unwrap_or(0),
                        progress
                            .get("resumable")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                    ));
                }
                if scope == "issues" {
                    let mode = scope_status
                        .get("mode")
                        .and_then(Value::as_str)
                        .unwrap_or("full");
                    out.push_str(&format!("issues: mode={mode}\n"));
                    if let Some(state) = scope_status.get("repair") {
                        out.push_str(&format!(
                            "issues: repair last_error={} failures={} actual={} expected={}\n",
                            state
                                .get("last_error")
                                .and_then(Value::as_str)
                                .unwrap_or("unknown"),
                            state.get("failures").and_then(Value::as_u64).unwrap_or(0),
                            state
                                .get("actual_document_count")
                                .and_then(Value::as_u64)
                                .unwrap_or(0),
                            state
                                .get("expected_document_count")
                                .and_then(Value::as_u64)
                                .unwrap_or(0),
                        ));
                    }
                }
            }
        }
    }
}

pub(crate) fn format_runner_failure(output: &std::process::Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let detail = match (stderr.is_empty(), stdout.is_empty()) {
        (true, true) => String::new(),
        (true, false) => stdout,
        (false, true) => stderr,
        (false, false) => format!("{stderr}; stdout={stdout}"),
    };
    format!("runner exit={} detail={detail}\n", output.status)
}

fn io_error(err: std::io::Error) -> SpecOpsError {
    SpecOpsError::from(ApiError::Network(err.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_runner_selects_the_v2_file_index_protocol() {
        let source = include_str!("runtime.rs");
        let status = source
            .split("pub(crate) fn run_runner_status(")
            .nth(1)
            .unwrap()
            .split("#[derive(Debug, Clone, Copy)]")
            .next()
            .unwrap()
            .split_whitespace()
            .collect::<String>();

        assert!(
            status.contains(".arg(\"--file-index-protocol\").arg(\"v2\")"),
            "status must inspect the v2 file index instead of absent legacy collections"
        );
    }

    #[test]
    fn issues_rebuild_selects_incremental_only_with_a_healthy_manifest() {
        assert_eq!(rebuild_actions(IndexScope::Specs)[0].action, "index-issues");
        assert_eq!(
            crate::index_worker::rebuild_action_for_scope(
                crate::index_worker::IndexRebuildScope::Specs
            )
            .label,
            "issues"
        );
        assert!(!rebuild_actions(IndexScope::All)
            .iter()
            .any(|action| action.label == "specs"));
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tmp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(tmp.path());
        let context = IndexContext {
            project_root: tmp.path().to_path_buf(),
            repo_hash: gwt_core::repo_hash::compute_repo_hash(
                "https://example.com/issues-mode.git",
            ),
            worktree_hash: "unused".into(),
            python: "python".into(),
            runner: "runner.py".into(),
        };
        let action = rebuild_actions(IndexScope::Issues)[0];
        let mode = || {
            let args = rebuild_runner_args(&context, action, "background");
            args.windows(2).find(|pair| pair[0] == "--mode").unwrap()[1].clone()
        };
        assert_eq!(mode(), "full");
        let repo_dir = gwt_core::index::paths::gwt_index_root().join(context.repo_hash.as_str());
        std::fs::create_dir_all(repo_dir.join("issues")).unwrap();
        std::fs::write(repo_dir.join("issues/chroma.sqlite3"), b"fixture").unwrap();
        std::fs::write(repo_dir.join("issues/meta.json"), r#"{"document_count":1}"#).unwrap();
        std::fs::write(
            repo_dir.join("manifest-issues.json"),
            r#"{"entries":[{"path":"1","content_hash":"abc"}]}"#,
        )
        .unwrap();
        assert_eq!(mode(), "incremental");
        std::fs::write(repo_dir.join("manifest-issues.json"), b"broken").unwrap();
        assert_eq!(mode(), "full");
    }

    #[test]
    fn rebuild_runner_args_are_shared_for_worktree_scoped_actions() {
        let context = IndexContext {
            project_root: PathBuf::from("project-root"),
            repo_hash: gwt_core::repo_hash::compute_repo_hash(
                "https://example.com/shared-args.git",
            ),
            worktree_hash: "worktree-hash".to_string(),
            python: PathBuf::from("python"),
            runner: PathBuf::from("runner.py"),
        };
        let action = RebuildAction {
            label: "files-docs",
            action: "index-files",
            scope: Some("files-docs"),
            needs_worktree_hash: true,
        };

        let args = rebuild_runner_args(&context, action, "background");

        assert_eq!(
            args,
            [
                "runner.py",
                "--action",
                "index-files",
                "--repo-hash",
                context.repo_hash.as_str(),
                "--project-root",
                "project-root",
                "--mode",
                "full",
                "--qos",
                "background",
                "--worktree-hash",
                "worktree-hash",
                "--scope",
                "files-docs",
            ]
            .map(OsString::from)
        );
    }
}
