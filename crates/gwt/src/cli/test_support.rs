//! Shared test-only infrastructure for `cli` family modules (SPEC-1942
//! SC-025 helper migration). Hosts the fake `gh` compile/run harness and
//! sample fixtures so each family's `tests` mod can drop them in without
//! duplicating the substantial fake-binary source.
//!
//! Division of labor (SPEC-3016 FR-003): generic, crate-agnostic helpers
//! (`env_lock`, `ScopedEnvOverride`) live in `gwt_core::test_support`;
//! gwt-only machinery (fake `gh`, CLI fixtures) stays in this module.
//!
//! `#[cfg(test)]` only — never compiled into the production library.

#![cfg(test)]

use std::{
    env, fs,
    path::{Path, PathBuf},
};

use gwt_github::{CommentId, CommentSnapshot, IssueNumber, IssueSnapshot, IssueState, UpdatedAt};
use tempfile::tempdir;

use super::PrReviewThread;

pub fn fake_gh_test_lock() -> &'static std::sync::Mutex<()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
}

pub fn compile_fake_gh(bin_dir: &Path) {
    let source = r###"
use std::{env, fs, io::Write, process::ExitCode};

fn pr_json(number: &str, title: &str) -> String {
    format!(
        "{{\"number\":{number},\"title\":\"{title}\",\"state\":\"OPEN\",\"url\":\"https://github.com/akiojin/gwt/pull/{number}\",\"createdAt\":\"2026-05-07T08:00:00Z\",\"mergeable\":\"MERGEABLE\",\"mergeStateStatus\":\"CLEAN\",\"statusCheckRollup\":[{{\"name\":\"ci\",\"status\":\"COMPLETED\",\"conclusion\":\"SUCCESS\"}}],\"reviewDecision\":\"APPROVED\"}}"
    )
}

fn behind_pr_json(number: &str, title: &str) -> String {
    format!(
        "{{\"number\":{number},\"title\":\"{title}\",\"state\":\"OPEN\",\"url\":\"https://github.com/akiojin/gwt/pull/{number}\",\"createdAt\":\"2026-05-07T08:00:00Z\",\"mergeable\":\"MERGEABLE\",\"mergeStateStatus\":\"BEHIND\",\"statusCheckRollup\":[{{\"name\":\"ci\",\"status\":\"COMPLETED\",\"conclusion\":\"SUCCESS\"}}],\"reviewDecision\":\"REVIEW_REQUIRED\"}}"
    )
}

fn review_threads_json(resolved_after_fail: bool) -> String {
    let resolved = if resolved_after_fail { "true" } else { "false" };
    r#"{"data":{"repository":{"pullRequest":{"reviewThreads":{"nodes":[
{"id":"thread-1","isResolved":__RESOLVED__,"isOutdated":false,"path":"src/lib.rs","line":10,"comments":{"nodes":[{"id":"comment-1","body":"done","createdAt":"2026-04-20T00:00:00Z","updatedAt":"2026-04-20T00:00:00Z","author":{"login":"reviewer"}}]}},
{"id":"thread-2","isResolved":false,"isOutdated":false,"path":"src/main.rs","line":12,"comments":{"nodes":[{"id":"comment-2","body":"needs changes","createdAt":"2026-04-20T01:00:00Z","updatedAt":"2026-04-20T01:00:00Z","author":{"login":"reviewer"}}]}}
]}}}}}"#
        .replace("__RESOLVED__", resolved)
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let mode = env::var("GWT_FAKE_GH_MODE").unwrap_or_else(|_| "success".to_string());
    let state_file = env::var("GWT_FAKE_GH_STATE_FILE").ok();
    if let Ok(path) = env::var("GWT_FAKE_GH_ARGV_FILE") {
        let mut log = fs::OpenOptions::new().create(true).append(true).open(path).unwrap();
        writeln!(log, "{args:?}").unwrap();
    }

    if mode == "issue-4323" {
        match args.as_slice() {
            [pr, view, number, ..] if pr == "pr" && view == "view" && number != "12" => {
                eprintln!("Could not resolve to a PullRequest with the number of {number}");
                return ExitCode::FAILURE;
            }
            [api, endpoint] if api == "api" && endpoint.starts_with("repos/akiojin/gwt/issues/") => {
                match endpoint.rsplit('/').next().unwrap() {
                    "4323" => println!(r#"{{"number":4323}}"#),
                    "4122" => println!(r#"{{"number":4122,"pull_request":{{"url":"https://api.github.com/repos/akiojin/gwt/pulls/4122"}}}}"#),
                    "404" | "403" | "502" => {
                        eprintln!("GitHub request failed (HTTP {})", endpoint.rsplit('/').next().unwrap());
                        return ExitCode::FAILURE;
                    }
                    "17" => println!("invalid JSON"),
                    "18" => println!(r#"{{"number":4323}}"#),
                    _ => println!("{{}}"),
                }
                return ExitCode::SUCCESS;
            }
            _ => {}
        }
    }

    if mode == "actions-4188" {
        use std::io::Write;
        let state = std::path::Path::new(state_file.as_deref().expect("Actions fixture state"));
        let request = args.join(" ");
        writeln!(fs::OpenOptions::new().create(true).append(true).open(state.with_extension("calls")).unwrap(), "{request}").unwrap();
        match request.as_str() {
            "api /repos/fixture/repo/actions/runs/101" => {
                let status = if state.exists() { "completed" } else { "in_progress" };
                println!("{{\"status\":\"{status}\",\"repository\":{{\"full_name\":\"fixture/repo\"}}}}");
            }
            "api /repos/fixture/repo/actions/runs/202" =>
                println!(r#"{{"status":"queued","repository":{{"full_name":"other/repo"}}}}"#),
            "api /repos/fixture/repo/actions/runs/303" =>
                println!(r#"{{"status":"completed","conclusion":"cancelled","repository":{{"full_name":"fixture/repo"}}}}"#),
            "api /repos/fixture/repo/actions/runs/404" => {
                eprintln!("gh: Not Found (HTTP 404)");
                return ExitCode::FAILURE;
            }
            "api /repos/fixture/repo/actions/runs/505" =>
                println!(r#"{{"status":"queued","repository":{{"full_name":"fixture/repo"}}}}"#),
            "api --method POST /repos/fixture/repo/actions/runs/101/cancel" => {
                fs::write(state, "cancelled").unwrap();
            }
            "api --method POST /repos/fixture/repo/actions/runs/505/cancel" => {}
            "api --method POST /repos/fixture/repo/actions/runs/101/rerun-failed-jobs" => {
                if !state.exists() {
                    eprintln!("gh: This workflow is already running (HTTP 403)");
                    return ExitCode::FAILURE;
                }
            }
            "api --paginate --slurp /repos/fixture/repo/actions/runs?status=queued&per_page=100" =>
                println!(r#"[{{"workflow_runs":[{{"id":505,"status":"queued","name":"Test","head_branch":"work/old","created_at":"2020-01-01T00:00:00Z","repository":{{"full_name":"fixture/repo"}}}},{{"id":606,"status":"queued","name":"Build","head_branch":"work/live","created_at":"2020-01-01T00:00:00Z","repository":{{"full_name":"fixture/repo"}}}}]}},{{"workflow_runs":[{{"id":707,"status":"queued","name":"Lint","head_branch":"develop","created_at":"2020-01-02T00:00:00Z","repository":{{"full_name":"fixture/repo"}}}}]}}]"#),
            "api /repos/fixture/repo/actions/runs/505/jobs?per_page=1" |
            "api /repos/fixture/repo/actions/runs/707/jobs?per_page=1" =>
                println!(r#"{{"total_count":0,"jobs":[]}}"#),
            "api /repos/fixture/repo/actions/runs/606/jobs?per_page=1" =>
                println!(r#"{{"total_count":1,"jobs":[{{"id":1}}]}}"#),
            _ => {
                eprintln!("unexpected Actions fixture request: {request}");
                return ExitCode::FAILURE;
            }
        }
        return ExitCode::SUCCESS;
    }

    match args.as_slice() {
        [repo, view, json, field, jq, selector]
            if mode == "pre-pr-writer-probe"
                && repo == "repo" && view == "view" && json == "--json"
                && field == "nameWithOwner" && jq == "--jq" && selector == ".nameWithOwner" => {
            println!("akiojin/gwt");
            return ExitCode::SUCCESS;
        }
        [api, endpoint, jq, selector]
            if mode == "pre-pr-writer-probe"
                && api == "api" && endpoint == "repos/akiojin/gwt/branches/develop/protection"
                && jq == "--jq" && selector == ".required_status_checks.contexts" => {
            let lease_path = fs::read_to_string(state_file.as_deref().expect("probe state path")).unwrap();
            let path = std::path::Path::new(&lease_path);
            let lease = fs::OpenOptions::new().read(true).write(true).open(path).unwrap();
            if let Err(error) = lease.try_lock() {
                eprintln!("trusted writer unavailable during required-context read: {error}");
                return ExitCode::FAILURE;
            }
            fs::write(path.with_file_name("pre-pr-writer-probe.json"), "written").unwrap();
            println!(r#"["Test (Rust)","Clippy & Rustfmt","coverage / Rust Coverage"]"#);
            return ExitCode::SUCCESS;
        }
        [pr, list, ..] if pr == "pr" && list == "list" => {
            if mode == "foreign-fork-fallback" {
                println!("[]");
            } else if mode == "multi-pr-current" {
                println!("{}", r#"[
{"number":2537,"title":"Older PR","state":"CLOSED","url":"https://github.com/akiojin/gwt/pull/2537","createdAt":"2026-05-07T08:05:00Z","mergeable":"UNKNOWN","mergeStateStatus":"UNKNOWN","statusCheckRollup":[],"reviewDecision":"UNKNOWN","headRefName":"work/20260507-0808","headRepositoryOwner":{"login":"akiojin"},"headRepository":{"name":"gwt"}},
{"number":2538,"title":"Newer PR","state":"OPEN","url":"https://github.com/akiojin/gwt/pull/2538","createdAt":"2026-05-07T08:20:00Z","mergeable":"MERGEABLE","mergeStateStatus":"CLEAN","statusCheckRollup":[],"reviewDecision":"APPROVED","headRefName":"work/20260507-0808","headRepositoryOwner":{"login":"akiojin"},"headRepository":{"name":"gwt"}}
]"#);
            } else if mode == "multi-pr-cross-fork-current" {
                println!("{}", r#"[
{"number":2538,"title":"Current repo PR","state":"OPEN","url":"https://github.com/akiojin/gwt/pull/2538","createdAt":"2026-05-07T08:20:00Z","mergeable":"MERGEABLE","mergeStateStatus":"CLEAN","statusCheckRollup":[],"reviewDecision":"APPROVED","headRefName":"work/20260507-0808","headRepositoryOwner":{"login":"akiojin"},"headRepository":{"name":"gwt"}},
{"number":2539,"title":"Fork PR","state":"OPEN","url":"https://github.com/akiojin/gwt/pull/2539","createdAt":"2026-05-07T08:25:00Z","mergeable":"MERGEABLE","mergeStateStatus":"CLEAN","statusCheckRollup":[],"reviewDecision":"APPROVED","headRefName":"work/20260507-0808","headRepositoryOwner":{"login":"other-user"},"headRepository":{"name":"gwt"}}
]"#);
            } else {
                println!("[{}]", pr_json("12", "Current PR"));
            }
            return ExitCode::SUCCESS;
        }
        [pr, view, json_flag, ..] if pr == "pr" && view == "view" && json_flag == "--json" => {
            if mode == "foreign-fork-fallback" {
                let mut pr = pr_json("12", "Foreign fork PR");
                pr.pop();
                pr.push_str(r#", "headRefName":"work/20260507-0808", "headRepositoryOwner":{"login":"other-user"}, "headRepository":{"name":"gwt"}}"#);
                println!("{pr}");
                return ExitCode::SUCCESS;
            }
            if mode == "no-current-pr" {
                eprintln!("no pull requests found for branch");
                return ExitCode::from(1);
            }
            let mut pr = if mode == "behind" {
                behind_pr_json("12", "Current PR")
            } else {
                pr_json("12", "Current PR")
            };
            pr.pop();
            pr.push_str(r#", "headRefName":"work/20260507-0808", "headRepositoryOwner":{"login":"akiojin"}, "headRepository":{"name":"gwt"}}"#);
            println!("{pr}");
            return ExitCode::SUCCESS;
        }
        [pr, view, number, repo_flag, _, json_flag, ..]
            if pr == "pr" && view == "view" && repo_flag == "--repo" && json_flag == "--json" =>
        {
            if mode.starts_with("issue-3693")
                && state_file.as_deref().and_then(|path| fs::read_to_string(path).ok()).as_deref() == Some("closed") {
                println!("{}", pr_json(number, "Fetched PR").replace("\"OPEN\"", "\"CLOSED\""));
            } else if mode.starts_with("checks-pending") || mode.starts_with("checks-merge-") {
                let merge_state = mode.strip_prefix("checks-merge-").unwrap_or("BLOCKED");
                println!("{}", pr_json(number, "Fetched PR").replace("\"CLEAN\"", &format!("\"{merge_state}\"")));
            } else if mode == "behind" {
                println!("{}", behind_pr_json(number, "Fetched PR"));
            } else {
                println!("{}", pr_json(number, "Fetched PR"));
            }
            return ExitCode::SUCCESS;
        }
        [pr, create, ..] if pr == "pr" && create == "create" => {
            println!("https://github.com/akiojin/gwt/pull/12");
            return ExitCode::SUCCESS;
        }
        [pr, edit, ..] if pr == "pr" && edit == "edit" => {
            return ExitCode::SUCCESS;
        }
        [pr, comment, ..] if pr == "pr" && comment == "comment" => {
            if mode == "issue-3693-comment-failure" {
                eprintln!("closure comment failed");
                return ExitCode::FAILURE;
            }
            return ExitCode::SUCCESS;
        }
        [pr, checks, _, json_flag, fields] if pr == "pr" && checks == "checks" && json_flag == "--json" => {
            // The fields of the real `gh pr checks`, and an older one that
            // lacks `workflow`.
            let mut known = vec!["bucket", "completedAt", "description", "event", "link", "name", "startedAt", "state"];
            if mode != "checks-fallback" && mode != "checks-pending-fallback" {
                known.push("workflow");
            }
            if let Some(unknown) = fields.split(',').find(|field| !known.contains(field)) {
                eprintln!("Unknown JSON field: {unknown:?}\nAvailable fields:\n  {}", known.join("\n  "));
                return ExitCode::from(1);
            }
            // `isRequired` below is not a field `gh pr checks` has. It stays so
            // that the required count keeps its coverage.
            if mode == "checks-pending-partial-required" {
                println!("{}", r#"[{"name":"passed","state":"SUCCESS","bucket":"pass","isRequired":false},{"name":"Build","state":"QUEUED","bucket":"pending"}]"#);
                return ExitCode::SUCCESS;
            }
            if mode.starts_with("checks-pending") {
                println!("{}", r#"[
                    {"name":"passed","state":"SUCCESS","bucket":"pass"},
                    {"name":"skipped","state":"SKIPPED","bucket":"skipping"},
                    {"name":"failed","state":"FAILURE","bucket":"fail"},
                    {"name":"Build","state":"QUEUED","conclusion":"SUCCESS","bucket":"pending","isRequired":true},
                    {"name":"Test","state":"IN_PROGRESS","bucket":"pending","isRequired":false},
                    {"name":"Check Windows","state":"PENDING","bucket":"pending","isRequired":true},
                    {"name":"Review","state":"WAITING","bucket":"pending","isRequired":false},
                    {"name":"Check macOS","state":"REQUESTED","bucket":"pending","isRequired":true}
                ]"#);
                return if mode == "checks-pending-fallback" { ExitCode::from(8) } else { ExitCode::SUCCESS };
            }
            println!("[{{\"name\":\"CI\",\"state\":\"COMPLETED\",\"bucket\":\"pass\",\"link\":\"https://example.test/checks/12\",\"startedAt\":\"2026-04-20T00:00:00Z\",\"completedAt\":\"2026-04-20T00:01:00Z\",\"workflow\":\"coverage\"}}]");
            return ExitCode::SUCCESS;
        }
        [run, view, run_id, log_flag, ..] if run == "run" && view == "view" && log_flag == "--log" => {
            println!("run log {run_id}");
            return ExitCode::SUCCESS;
        }
        [api, _, _, endpoint] if api == "api" && endpoint == "repos/akiojin/gwt/pulls/12/reviews?per_page=100" => {
            println!("[[{{\"id\":42,\"state\":\"APPROVED\",\"body\":\"Looks good\",\"submitted_at\":\"2026-04-20T02:00:00Z\",\"user\":{{\"login\":\"reviewer\"}}}}]]");
            return ExitCode::SUCCESS;
        }
        [api, endpoint] if api == "api" && endpoint == "repos/akiojin/gwt/pulls/12" => {
            // PR node id lookup for the Ready transition (read:org-free REST GET).
            println!("{{\"number\":12,\"node_id\":\"PR_node_12\",\"draft\":true}}");
            return ExitCode::SUCCESS;
        }
        [api, endpoint] if api == "api" && endpoint.starts_with("repos/akiojin/gwt/labels/") => {
            // pr.edit fail-closed label existence check: only "tested" exists.
            if endpoint.ends_with("/tested") {
                println!("{{\"name\":\"tested\",\"color\":\"aabbcc\"}}");
                return ExitCode::SUCCESS;
            }
            eprintln!("gh: Not Found (HTTP 404)");
            return ExitCode::FAILURE;
        }
        [api, method_flag, method, endpoint, ..]
            if api == "api"
                && method_flag == "--method"
                && method == "PATCH"
                && endpoint.contains("/pulls/") =>
        {
            // pr.edit title/body via REST PATCH (replaces `gh pr edit`).
            if mode == "issue-3693-edit-failure" && args.iter().any(|arg| arg == "base=develop") {
                eprintln!("base update failed");
                return ExitCode::FAILURE;
            }
            if mode.starts_with("issue-3693") && args.iter().any(|arg| arg == "base=develop") {
                fs::write(state_file.as_deref().expect("PR state file"), "develop").unwrap();
            }
            if mode.starts_with("issue-3693") && args.iter().any(|arg| arg == "state=closed") {
                if mode == "issue-3693-close-failure" {
                    eprintln!("PR close failed");
                    return ExitCode::FAILURE;
                }
                fs::write(state_file.as_deref().expect("PR state file"), "closed").unwrap();
            }
            println!("{{\"number\":12}}");
            return ExitCode::SUCCESS;
        }
        [api, method_flag, method, endpoint, ..]
            if api == "api"
                && method_flag == "--method"
                && method == "POST"
                && endpoint.contains("/labels") =>
        {
            // pr.edit additive labels via REST POST.
            println!("[]");
            return ExitCode::SUCCESS;
        }
        // Issue #4849 AC-1: the job log endpoint is read with
        // `--allow-escape-sequences`; without it current `gh` refuses a response
        // that carries colour codes, which every cargo test job does.
        [api, allow, endpoint]
            if api == "api"
                && allow == "--allow-escape-sequences"
                && endpoint == "/repos/akiojin/gwt/actions/jobs/91/logs" =>
        {
            if mode == "job-log-unsupported-escape-flag" {
                eprintln!("unknown flag: --allow-escape-sequences");
                return ExitCode::FAILURE;
            }
            if mode == "job-log-zip" {
                print!("PKZIP");
            } else {
                print!("job log 91");
            }
            return ExitCode::SUCCESS;
        }
        [api, endpoint]
            if mode == "job-log-unsupported-escape-flag"
                && api == "api"
                && endpoint == "/repos/akiojin/gwt/actions/jobs/91/logs" =>
        {
            print!("unrelated output\n\x1b[31mtest fails ... FAILED\x1b[0m\nthread 'fails' panicked at src/lib.rs:1:1\n");
            return ExitCode::SUCCESS;
        }
        [api, graphql, ..] if api == "api" && graphql == "graphql" => {
            let joined = args.join("\n");
            if joined.contains("timelineItems") {
                println!(
                    "{}",
                    r#"{"data":{"repository":{"issue":{"timelineItems":{"nodes":[
{"__typename":"CrossReferencedEvent","source":{"__typename":"PullRequest","number":12,"title":"Coverage Gate","state":"OPEN","url":"https://github.com/akiojin/gwt/pull/12"}},
{"__typename":"ConnectedEvent","subject":{"__typename":"PullRequest","number":13,"title":"Follow-up","state":"MERGED","url":"https://github.com/akiojin/gwt/pull/13"}},
{"__typename":"ConnectedEvent","subject":{"__typename":"PullRequest","number":12,"title":"Duplicate","state":"OPEN","url":"https://github.com/akiojin/gwt/pull/12"}}
]}}}}}"#
                );
                return ExitCode::SUCCESS;
            }
            if joined.contains("reviewThreads") {
                let resolved_after_fail = state_file
                    .as_deref()
                    .map(fs::metadata)
                    .transpose()
                    .ok()
                    .flatten()
                    .is_some();
                println!("{}", review_threads_json(resolved_after_fail));
                return ExitCode::SUCCESS;
            }
            if joined.contains("markPullRequestReadyForReview") {
                println!("{{\"data\":{{\"markPullRequestReadyForReview\":{{\"pullRequest\":{{\"number\":12,\"isDraft\":false}}}}}}}}");
                return ExitCode::SUCCESS;
            }
            if joined.contains("convertPullRequestToDraft") {
                println!("{{\"data\":{{\"convertPullRequestToDraft\":{{\"pullRequest\":{{\"number\":12,\"isDraft\":true}}}}}}}}");
                return ExitCode::SUCCESS;
            }
            if joined.contains("addPullRequestReviewThreadReply") {
                println!("{{\"data\":{{\"addPullRequestReviewThreadReply\":{{\"comment\":{{\"id\":\"reply-1\"}}}}}}}}");
                return ExitCode::SUCCESS;
            }
            if joined.contains("resolveReviewThread") {
                if mode == "resolve-fails-but-resolved" {
                    let already_failed = state_file
                        .as_deref()
                        .map(fs::metadata)
                        .transpose()
                        .ok()
                        .flatten()
                        .is_some();
                    if !already_failed {
                        if let Some(state_file) = state_file.as_deref() {
                            let _ = fs::write(state_file, "resolved");
                        }
                        eprintln!("thread already resolved");
                        return ExitCode::from(1);
                    }
                }
                println!("{{\"data\":{{\"resolveReviewThread\":{{\"thread\":{{\"id\":\"thread-1\",\"isResolved\":true}}}}}}}}");
                return ExitCode::SUCCESS;
            }
        }
        _ => {}
    }

    eprintln!("unexpected fake gh args: {args:?}");
    ExitCode::from(1)
}
"###;

    let source_path = bin_dir.join("gh.rs");
    fs::write(&source_path, source).expect("write fake gh source");
    let output_path = bin_dir.join(format!("gh{}", env::consts::EXE_SUFFIX));
    // Pin the child's working directory: parallel tests may set the
    // process-wide CWD to a tempdir that gets dropped, and rustc refuses to
    // start from a deleted CWD ("Current directory is invalid", #3006).
    let status = gwt_core::process::hidden_command("rustc")
        .arg(&source_path)
        .arg("-o")
        .arg(&output_path)
        .current_dir(bin_dir)
        .status()
        .expect("compile fake gh");
    assert!(status.success(), "fake gh compilation failed");
}

pub fn with_fake_gh<T>(mode: &str, test: impl FnOnce(&Path) -> T) -> T {
    let env_lock = crate::env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let fake_gh_lock = fake_gh_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    compile_fake_gh(temp.path());

    let repo_path = temp.path().join("repo");
    fs::create_dir_all(&repo_path).expect("create repo path");

    let existing_path = gwt_core::env::var_os("PATH");
    let existing_mode = gwt_core::env::var_os("GWT_FAKE_GH_MODE");
    let existing_state = gwt_core::env::var_os("GWT_FAKE_GH_STATE_FILE");
    let state_file = temp.path().join("gh-state");
    let joined_path = env::join_paths(
        std::iter::once(PathBuf::from(temp.path()))
            .chain(existing_path.iter().flat_map(env::split_paths)),
    )
    .expect("join PATH");
    // SPEC #4072: pinned for this thread only. `gh` children receive the
    // values through `hidden_command`, so process env stays untouched.
    let outcome = {
        let _path = ScopedEnvOverride::set("PATH", joined_path);
        let _mode = ScopedEnvOverride::set("GWT_FAKE_GH_MODE", mode);
        let _state = ScopedEnvOverride::set("GWT_FAKE_GH_STATE_FILE", &state_file);
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| test(&repo_path)))
    };
    assert_eq!(
        gwt_core::env::var_os("PATH"),
        existing_path,
        "fake gh helper must restore PATH before releasing the environment lock",
    );
    assert_eq!(
        gwt_core::env::var_os("GWT_FAKE_GH_MODE"),
        existing_mode,
        "fake gh helper must restore its mode before releasing the environment lock",
    );
    assert_eq!(
        gwt_core::env::var_os("GWT_FAKE_GH_STATE_FILE"),
        existing_state,
        "fake gh helper must restore its state path before releasing the environment lock",
    );

    // Resume a callback panic only after releasing process-wide test locks so
    // one negative-path assertion cannot poison unrelated parallel tests.
    drop(fake_gh_lock);
    drop(env_lock);
    match outcome {
        Ok(result) => result,
        Err(payload) => std::panic::resume_unwind(payload),
    }
}

/// Capture fake-gh calls without inheriting a managed Session. Both overrides
/// stay inside `with_fake_gh`'s environment lock for the entire callback.
pub fn with_fake_gh_capture<T>(mode: &str, test: impl FnOnce(&Path, &Path) -> T) -> T {
    with_fake_gh(mode, |repo_path| {
        let argv_file = repo_path.join("gh-argv");
        let _session = ScopedEnvOverride::unset("GWT_SESSION_ID");
        let _argv = ScopedEnvOverride::set("GWT_FAKE_GH_ARGV_FILE", &argv_file);
        test(repo_path, &argv_file)
    })
}

#[test]
fn fake_gh_helper_restores_process_env_when_callback_panics() {
    let outcome = std::panic::catch_unwind(|| {
        with_fake_gh("success", |_| {
            std::panic::panic_any("intentional fake-gh callback panic");
        });
    });

    let payload = outcome.expect_err("callback panic must be resumed");
    assert_eq!(
        payload.downcast_ref::<&'static str>().copied(),
        Some("intentional fake-gh callback panic"),
        "the original callback panic must escape after environment restoration",
    );
}

pub fn sample_thread() -> PrReviewThread {
    PrReviewThread {
        id: "thread-1".to_string(),
        is_resolved: false,
        is_outdated: false,
        path: "src/lib.rs".to_string(),
        line: Some(12),
        comments: vec![],
    }
}

pub fn sample_issue_snapshot() -> IssueSnapshot {
    IssueSnapshot {
        author_login: None,
        number: IssueNumber(42),
        title: "Coverage gate".to_string(),
        body: "Raise the project coverage gate.\n".to_string(),
        labels: vec!["design".to_string(), "coverage".to_string()],
        state: IssueState::Open,
        updated_at: UpdatedAt::new("2026-04-20T00:00:00Z"),
        comments: vec![CommentSnapshot {
            id: CommentId(7),
            body: "Need more tests.".to_string(),
            updated_at: UpdatedAt::new("2026-04-20T01:00:00Z"),
            origin: None,
        }],
    }
}

pub fn sample_pr_status() -> gwt_git::PrStatus {
    gwt_git::PrStatus {
        head_ref_name: String::new(),
        check_counts: None,
        number: 128,
        title: "Enforce coverage".to_string(),
        state: gwt_git::pr_status::PrState::Open,
        url: "https://github.com/akiojin/gwt/pull/128".to_string(),
        created_at: None,
        ci_status: "SUCCESS".to_string(),
        mergeable: "MERGEABLE".to_string(),
        merge_state_status: "CLEAN".to_string(),
        review_status: "APPROVED".to_string(),
    }
}

// SPEC-3016 FR-003: the env guard is shared infrastructure; its canonical
// home is gwt-core (`test-support` feature).
use gwt_core::test_support::ScopedEnvOverride;

pub fn commands_for_event<'a>(value: &'a serde_json::Value, event: &str) -> Vec<&'a str> {
    value["hooks"][event]
        .as_array()
        .unwrap_or_else(|| panic!("hooks missing for event {event}"))
        .iter()
        .flat_map(|entry| entry["hooks"].as_array().into_iter().flatten())
        .filter_map(|hook| hook["command"].as_str())
        .collect()
}

/// Declare that this test accepts its runner's own scheduling priority for
/// verification children (Issue #4409).
///
/// `verify.run` refuses to launch verification from a process running at a
/// degraded nice value when no daemon can launch it instead, because spawning
/// in place would hand the workload the agent launch policy's priority. A test
/// runner inherits whatever priority its parent had and cannot change it, so a
/// test that drives the real operation would pass or fail on where it happened
/// to be started from — green in CI and in a terminal, red inside an agent.
///
/// These tests are about the record, the settlement rules, and the PR
/// lifecycle, not about where verification is hosted; the placement decision
/// has its own tests in `gwt_core::verification_priority` and
/// `cli::daemon::verification_host`. The declaration is pinned for the calling
/// thread only (SPEC #4072), so it reaches a `verify.run` driven on that thread.
#[must_use]
pub fn declare_inherited_spawn_host() -> gwt_core::test_support::ScopedEnvOverride {
    gwt_core::test_support::ScopedEnvOverride::set("GWT_VERIFY_SPAWN_HOST", "inherit")
}
