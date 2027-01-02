//! Test suite for `cli::env` (SPEC-1942 SC-027 split). Lives as a sibling
//! file, included via `#[cfg(test)] mod tests;`.

#![cfg(test)]

use std::{
    env, fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

use super::*;
use gwt_agent::session::GWT_SESSION_ID_ENV;
use gwt_core::workspace_projection::load_or_default_workspace_projection;
use gwt_git::PrStatus;
use gwt_github::{
    client::{fake::FakeIssueClient, IssueClient, ResolutionDeadline},
    IssueNumber, SpecListFilter,
};

fn write_executable_fixture(path: &Path, contents: &str) {
    fs::write(path, contents).expect("write executable fixture");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let mut permissions = fs::metadata(path)
            .expect("executable fixture metadata")
            .permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(path, permissions).expect("make fixture executable");
    }
}

fn sample_pr_status() -> PrStatus {
    PrStatus {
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

fn sample_issue_snapshot(number: u64, labels: &[&str]) -> gwt_github::client::IssueSnapshot {
    gwt_github::client::IssueSnapshot {
        author_login: None,
        number: IssueNumber(number),
        title: format!("Issue {number}"),
        body: "Body".to_string(),
        labels: labels.iter().map(|label| (*label).to_string()).collect(),
        state: gwt_github::IssueState::Open,
        updated_at: gwt_github::client::UpdatedAt::new("2026-04-20T00:00:00Z"),
        comments: vec![gwt_github::client::CommentSnapshot {
            id: gwt_github::client::CommentId(9),
            body: "comment".to_string(),
            updated_at: gwt_github::client::UpdatedAt::new("2026-04-20T00:01:00Z"),
            origin: None,
        }],
    }
}

fn compile_fake_gh(bin_dir: &Path) {
    let source = r###"
use std::{env, io::Write, process::ExitCode};

fn pr_json(number: &str, title: &str) -> String {
format!(
    "{{\"number\":{number},\"title\":\"{title}\",\"state\":\"OPEN\",\"url\":\"https://github.com/akiojin/gwt/pull/{number}\",\"mergeable\":\"MERGEABLE\",\"mergeStateStatus\":\"CLEAN\",\"statusCheckRollup\":[{{\"name\":\"ci\",\"status\":\"COMPLETED\",\"conclusion\":\"SUCCESS\"}}],\"reviewDecision\":\"APPROVED\"}}"
)
}

fn main() -> ExitCode {
let args: Vec<String> = env::args().skip(1).collect();
if args.first().is_some_and(|argument| argument == "api") && args.iter().any(|argument| argument.contains("/actions/")) {
    if let Ok(path) = env::var("GWT_FAKE_GH_ARGV_FILE") {
        let mut log = std::fs::OpenOptions::new().create(true).append(true).open(path).unwrap();
        writeln!(log, "{args:?}").unwrap();
    }
}
match args.as_slice() {
    [pr, view, _number, json_flag, fields, ..]
        if pr == "pr" && view == "view" && json_flag == "--json" && fields.contains("headRefOid") =>
    {
        if let Ok(path) = env::var("GWT_FAKE_GH_ARGV_FILE") {
            std::fs::write(path, args.join("\n")).unwrap();
        }
        println!("{}", r#"{"number":12,"title":"Completion PR","state":"OPEN","url":"https://github.com/akiojin/gwt/pull/12","isDraft":true,"headRefName":"feature/coverage","headRefOid":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","baseRefName":"develop","isCrossRepository":false,"body":"Agent Visual Check: n/a (no UI surface)","mergeable":"MERGEABLE","mergeStateStatus":"CLEAN","statusCheckRollup":[],"reviewDecision":"APPROVED"}"#);
        ExitCode::SUCCESS
    }
    [pr, view, json_flag, ..] if pr == "pr" && view == "view" && json_flag == "--json" => {
        let mut pr = pr_json("12", "Current PR");
        pr.pop();
        pr.push_str(r#", "headRefName":"feature/coverage", "headRepositoryOwner":{"login":"akiojin"}, "headRepository":{"name":"gwt"}}"#);
        println!("{pr}");
        ExitCode::SUCCESS
    }
    [pr, view, number, repo_flag, _, json_flag, ..]
        if pr == "pr" && view == "view" && repo_flag == "--repo" && json_flag == "--json" =>
    {
        println!("{}", pr_json(number, "Fetched PR"));
        ExitCode::SUCCESS
    }
    [pr, create, ..] if pr == "pr" && create == "create" => {
        println!("https://github.com/akiojin/gwt/pull/12");
        ExitCode::SUCCESS
    }
    [pr, edit, ..] if pr == "pr" && edit == "edit" => ExitCode::SUCCESS,
    [pr, comment, ..] if pr == "pr" && comment == "comment" => ExitCode::SUCCESS,
    [pr, checks, _, json_flag, _] if pr == "pr" && checks == "checks" && json_flag == "--json" => {
        println!("[{{\"name\":\"CI\",\"state\":\"COMPLETED\",\"conclusion\":\"SUCCESS\",\"detailsUrl\":\"https://example.test/checks/12\",\"startedAt\":\"2026-04-20T00:00:00Z\",\"completedAt\":\"2026-04-20T00:01:00Z\"}}]");
        ExitCode::SUCCESS
    }
    [run, view, run_id, log_flag, ..] if run == "run" && view == "view" && log_flag == "--log" => {
        println!("run log {run_id}");
        ExitCode::SUCCESS
    }
    [api, _, _, endpoint] if api == "api" && endpoint == "repos/akiojin/gwt/pulls/12/reviews?per_page=100" => {
        println!("[[{{\"id\":42,\"state\":\"APPROVED\",\"body\":\"Looks good\",\"submitted_at\":\"2026-04-20T02:00:00Z\",\"user\":{{\"login\":\"reviewer\"}}}}]]");
        ExitCode::SUCCESS
    }
    [api, endpoint] if api == "api" && endpoint == "repos/akiojin/gwt/pulls/12" => {
        println!("{{\"number\":12,\"node_id\":\"PR_node_12\",\"draft\":true}}");
        ExitCode::SUCCESS
    }
    [api, endpoint] if api == "api" && endpoint.starts_with("repos/akiojin/gwt/labels/") => {
        if endpoint.ends_with("/tested") {
            println!("{{\"name\":\"tested\",\"color\":\"aabbcc\"}}");
            ExitCode::SUCCESS
        } else {
            eprintln!("gh: Not Found (HTTP 404)");
            ExitCode::FAILURE
        }
    }
    [api, method_flag, method, endpoint, ..]
        if api == "api"
            && method_flag == "--method"
            && method == "PATCH"
            && endpoint.contains("/pulls/") =>
    {
        println!("{{\"number\":12}}");
        ExitCode::SUCCESS
    }
    [api, method_flag, method, endpoint, ..]
        if api == "api"
            && method_flag == "--method"
            && method == "POST"
            && endpoint.contains("/labels") =>
    {
        println!("[]");
        ExitCode::SUCCESS
    }
    // Issue #4849 AC-1: the job log endpoint is read with
    // `--allow-escape-sequences`; without it current `gh` refuses a response
    // that carries colour codes, which every cargo test job does.
    [api, allow, endpoint]
        if api == "api"
            && allow == "--allow-escape-sequences"
            && endpoint == "/repos/akiojin/gwt/actions/jobs/91/logs" =>
    {
        print!("job log 91");
        ExitCode::SUCCESS
    }
    [api, endpoint]
        if api == "api" && (endpoint.starts_with("/repos/akiojin/gwt/actions/") || endpoint.starts_with("/repos/other/project/actions/")) =>
    {
        let body = match endpoint.as_str() {
            "/repos/akiojin/gwt/actions/runs/90" => r#"{"id":90,"repository":{"full_name":"akiojin/gwt"},"workflow_id":10,"path":".github/workflows/test.yml"}"#,
            "/repos/akiojin/gwt/actions/jobs/91" => r#"{"id":91,"run_id":90,"run_url":"https://api.github.com/repos/akiojin/gwt/actions/runs/90"}"#,
            "/repos/akiojin/gwt/actions/runs/92" => r#"{"id":92,"repository":{"full_name":"akiojin/gwt"},"workflow_id":11,"path":".github/workflows/windows-diagnostic.yml"}"#,
            "/repos/akiojin/gwt/actions/runs/94" => r#"{"id":94,"repository":{"full_name":"akiojin/gwt"},"workflow_id":11,"path":".github/workflows/windows-diagnostic.yml@refs/heads/develop"}"#,
            "/repos/akiojin/gwt/actions/runs/106" => r#"{"id":106,"repository":{"full_name":"akiojin/gwt"},"workflow_id":12,"path":".github/workflows/windows-diagnostic.yml@canary.yml@refs/heads/fix@canary"}"#,
            "/repos/akiojin/gwt/actions/workflows/10" => r#"{"id":10,"path":".github/workflows/test.yml"}"#,
            "/repos/akiojin/gwt/actions/workflows/11" => r#"{"id":11,"path":".github/workflows/windows-diagnostic.yml"}"#,
            "/repos/akiojin/gwt/actions/workflows/12" => r#"{"id":12,"path":".github/workflows/windows-diagnostic.yml@canary.yml"}"#,
            "/repos/akiojin/gwt/actions/jobs/93" => r#"{"id":93,"run_id":94,"run_url":"https://api.github.com/repos/akiojin/gwt/actions/runs/94"}"#,
            "/repos/akiojin/gwt/actions/jobs/95" => r#"{"id":95,"run_id":0,"run_url":"https://api.github.com/repos/akiojin/gwt/actions/runs/90"}"#,
            "/repos/akiojin/gwt/actions/jobs/96" => r#"{"id":96,"run_id":98,"run_url":"https://api.github.com/repos/akiojin/gwt/actions/runs/98"}"#,
            "/repos/akiojin/gwt/actions/runs/98" => r#"{"id":98,"repository":{"full_name":"akiojin/gwt"}}"#,
            "/repos/akiojin/gwt/actions/jobs/97" => r#"{"id":97,"run_id":99,"run_url":"https://api.github.com/repos/akiojin/gwt/actions/runs/99"}"#,
            "/repos/akiojin/gwt/actions/runs/99" => r#"{"id":100,"repository":{"full_name":"akiojin/gwt"},"path":".github/workflows/test.yml"}"#,
            "/repos/akiojin/gwt/actions/jobs/101" => r#"{"id":101,"run_id":102,"run_url":"https://api.github.com/repos/akiojin/gwt/actions/runs/102"}"#,
            "/repos/akiojin/gwt/actions/runs/102" => r#"{"id":102,"repository":{"full_name":"foreign/repo"},"path":".github/workflows/test.yml"}"#,
            "/repos/akiojin/gwt/actions/jobs/105" => r#"{"id":105,"run_id":90,"run_url":"https://api.github.com/repos/akiojin/gwt/actions/runs/94"}"#,
            "/repos/other/project/actions/runs/90" => r#"{"id":90,"repository":{"full_name":"other/project"},"path":".github/workflows/windows-diagnostic.yml"}"#,
            "/repos/other/project/actions/jobs/91" => r#"{"run_url":"https://api.github.com/repos/other/project/actions/runs/90"}"#,
            _ => { eprintln!("gh: Not Found (HTTP 404)"); return ExitCode::FAILURE; }
        };
        println!("{body}");
        ExitCode::SUCCESS
    }
    [api, method_flag, method, endpoint]
        if api == "api"
            && method_flag == "--method"
            && method == "POST"
            && (endpoint == "/repos/akiojin/gwt/actions/runs/90/rerun-failed-jobs"
                || endpoint == "/repos/akiojin/gwt/actions/runs/106/rerun"
                || endpoint == "/repos/akiojin/gwt/actions/jobs/91/rerun"
                || endpoint == "/repos/other/project/actions/runs/90/rerun"
                || endpoint == "/repos/other/project/actions/jobs/91/rerun") =>
    {
        println!("{{}}");
        ExitCode::SUCCESS
    }
    [api, graphql, ..] if api == "api" && graphql == "graphql" => {
        let joined = args.join("\n");
        if joined.contains("timelineItems") {
            println!(
                "{}",
                r#"{"data":{"repository":{"issue":{"timelineItems":{"nodes":[
{"__typename":"CrossReferencedEvent","source":{"__typename":"PullRequest","number":12,"title":"Coverage Gate","state":"OPEN","url":"https://github.com/akiojin/gwt/pull/12"}}
]}}}}}"#
            );
        } else if joined.contains("reviewThreads") {
            println!(
                "{}",
                r#"{"data":{"repository":{"pullRequest":{"reviewThreads":{"nodes":[
{"id":"thread-1","isResolved":false,"isOutdated":false,"path":"src/lib.rs","line":10,"comments":{"nodes":[{"id":"comment-1","body":"done","createdAt":"2026-04-20T00:00:00Z","updatedAt":"2026-04-20T00:00:00Z","author":{"login":"reviewer"}}]}}
]}}}}}"#
            );
        } else if joined.contains("markPullRequestReadyForReview") {
            println!("{{\"data\":{{\"markPullRequestReadyForReview\":{{\"pullRequest\":{{\"number\":12,\"isDraft\":false}}}}}}}}");
        } else if joined.contains("convertPullRequestToDraft") {
            println!("{{\"data\":{{\"convertPullRequestToDraft\":{{\"pullRequest\":{{\"number\":12,\"isDraft\":true}}}}}}}}");
        } else if joined.contains("addPullRequestReviewThreadReply") {
            println!("{{\"data\":{{\"addPullRequestReviewThreadReply\":{{\"comment\":{{\"id\":\"reply-1\"}}}}}}}}");
        } else if joined.contains("resolveReviewThread") {
            println!("{{\"data\":{{\"resolveReviewThread\":{{\"thread\":{{\"id\":\"thread-1\",\"isResolved\":true}}}}}}}}");
        } else {
            eprintln!("unexpected graphql args: {args:?}");
            return ExitCode::from(1);
        }
        ExitCode::SUCCESS
    }
    _ => {
        eprintln!("unexpected fake gh args: {args:?}");
        ExitCode::from(1)
    }
}
}
"###;

    let source_path = bin_dir.join("gh.rs");
    fs::write(&source_path, source).expect("write fake gh source");
    let output_path = bin_dir.join(format!("gh{}", env::consts::EXE_SUFFIX));
    // Pin the child's working directory: parallel tests may set the
    // process-wide CWD to a tempdir that gets dropped, and rustc refuses to
    // start from a deleted CWD ("Current directory is invalid", #3006).
    let status = gwt_core::process::hidden_command("rustc")
        .current_dir(bin_dir)
        .arg(&source_path)
        .arg("-o")
        .arg(&output_path)
        .status()
        .expect("compile fake gh");
    assert!(status.success(), "fake gh compilation failed");
}

fn with_fake_gh<T>(test: impl FnOnce(&Path) -> T) -> T {
    let env_lock = crate::env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let fake_gh_lock = crate::cli::test_support::fake_gh_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempfile::tempdir().expect("tempdir");
    compile_fake_gh(temp.path());

    let existing_path = env::var_os("PATH");
    let joined_path = env::join_paths(
        std::iter::once(PathBuf::from(temp.path()))
            .chain(existing_path.iter().flat_map(env::split_paths)),
    )
    .expect("join PATH");

    let repo_path = temp.path().join("repo");
    fs::create_dir_all(&repo_path).expect("create repo");
    let outcome = {
        let _path = gwt_core::test_support::ScopedEnvOverride::set("PATH", joined_path);
        // Issue #3675: mark the fake as installed so the unsandboxed-gh spawn
        // guard lets ProcessKind::Gh spawns through inside this scope.
        let _sandbox = gwt_core::test_support::ScopedEnvOverride::set("GWT_TEST_GH_SANDBOX", "1");
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| test(&repo_path)))
    };
    assert_eq!(
        env::var_os("PATH"),
        existing_path,
        "fake gh helper must restore PATH before releasing the environment lock",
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

#[test]
fn fake_gh_helper_restores_path_when_callback_panics() {
    let outcome = std::panic::catch_unwind(|| {
        with_fake_gh(|_| std::panic::panic_any("intentional fake-gh callback panic"));
    });

    let payload = outcome.expect_err("callback panic must be resumed");
    assert_eq!(
        payload.downcast_ref::<&'static str>().copied(),
        Some("intentional fake-gh callback panic"),
        "the original callback panic must escape after PATH restoration",
    );
}

fn failing_factory(counter: Arc<AtomicUsize>) -> Arc<IssueClientFactory> {
    Arc::new(move |_, _| {
        counter.fetch_add(1, Ordering::SeqCst);
        Err(gwt_github::client::ApiError::Unauthorized)
    })
}

#[test]
fn lazy_issue_client_defers_resolution_until_first_issue_call() {
    let calls = Arc::new(AtomicUsize::new(0));
    let client =
        LazyIssueClient::new_with_factory("akiojin", "gwt", failing_factory(calls.clone()));

    assert_eq!(calls.load(Ordering::SeqCst), 0);

    let result = client.list_spec_issues(&SpecListFilter::default());
    assert!(matches!(
        result,
        Err(gwt_github::client::ApiError::Unauthorized)
    ));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

/// The trait answers "unsupported" for what a wrapper forgets to forward, and
/// `gwtd` reaches GitHub only through these wrappers.
#[test]
fn cli_clients_forward_the_theme_operations() {
    fn unsupported(client: &dyn IssueClient) -> Vec<String> {
        let (theme, issue) = (IssueNumber(1), IssueNumber(2));
        [
            client.list_themes().map(drop),
            client.fetch_issue_placement(theme).map(drop),
            client.add_sub_issue(theme, issue, false),
            client.remove_sub_issue(theme, issue),
            client.list_recent_open_issues().map(drop),
        ]
        .into_iter()
        .filter_map(|result| result.err().map(|error| error.to_string()))
        .filter(|error| error.contains("unsupported"))
        .collect()
    }
    let calls = Arc::new(AtomicUsize::new(0));
    let lazy = LazyIssueClient::new_with_factory("akiojin", "gwt", failing_factory(calls));
    assert!(unsupported(&lazy).is_empty());
    let fake = FakeIssueClient::new();
    assert!(unsupported(&ClientRef { inner: &fake }).is_empty());
}

#[test]
fn diagnostic_workflow_id_requires_the_durable_request_route() {
    use axum::http::{Method, StatusCode, Uri};
    use gwt_github::client::http::{HttpIssueClient, ReqwestTransport};
    let _lock = crate::env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().unwrap();
    let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
    fs::create_dir_all(gwt_core::paths::gwt_home()).unwrap();
    fs::write(
        gwt_core::paths::gwt_config_path(),
        "[allowed_workflows]\n\"akiojin/gwt\"=[\"windows-diagnostic.yml\"]\n\"other/project\"=[\"windows-diagnostic.yml\"]\n",
    )
    .unwrap();
    let requests = Arc::new(AtomicUsize::new(0));
    let captured = requests.clone();
    let app = axum::Router::new().fallback(move |method: Method, uri: Uri| {
        captured.fetch_add(1, Ordering::SeqCst);
        async move {
            match (method.as_str(), uri.path()) {
                ("GET", "/repos/akiojin/gwt/actions/workflows/42") => (
                    StatusCode::OK,
                    r#"{"path":".github/workflows/windows-diagnostic.yml"}"#,
                ),
                (
                    "GET",
                    "/repos/other/project/contents/.github/workflows/windows-diagnostic.yml",
                ) => (
                    StatusCode::OK,
                    "name: Other workflow\non: workflow_dispatch\n",
                ),
                (
                    "POST",
                    "/repos/other/project/actions/workflows/windows-diagnostic.yml/dispatches",
                ) => (StatusCode::NO_CONTENT, ""),
                _ => (StatusCode::NOT_FOUND, ""),
            }
        }
    });
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    runtime.spawn(async move { axum::serve(listener, app).await.unwrap() });
    let repo = tempfile::tempdir().unwrap();
    let factory: Arc<IssueClientFactory> = Arc::new(move |owner, repo| {
        HttpIssueClient::with_transport(
            ReqwestTransport::new().unwrap(),
            "fixture".into(),
            owner,
            repo,
        )
        .with_test_endpoints(base.clone(), format!("{base}/graphql"), true)
    });
    let mut env = DefaultCliEnv::new_with_client_factory(
        "akiojin",
        "gwt",
        repo.path().to_path_buf(),
        factory.clone(),
    );
    let error = env
        .dispatch_actions(crate::cli::ActionsDispatchCall {
            workflow: "42".into(),
            git_ref: "develop".into(),
            inputs: Default::default(),
        })
        .unwrap_err();
    assert!(
        error.to_string().contains("actions.diagnostic.request"),
        "{error}"
    );
    assert_eq!(requests.load(Ordering::SeqCst), 1);
    fs::create_dir_all(repo.path().join(".github/workflows")).unwrap();
    fs::write(
        repo.path().join(".github/workflows/windows-diagnostic.yml"),
        "name: Other workflow\non: workflow_dispatch\n",
    )
    .unwrap();
    let mut other = DefaultCliEnv::new_with_client_factory(
        "other",
        "project",
        repo.path().to_path_buf(),
        factory,
    );
    assert_eq!(
        other
            .dispatch_actions(crate::cli::ActionsDispatchCall {
                workflow: "windows-diagnostic.yml".into(),
                git_ref: "develop".into(),
                inputs: Default::default()
            })
            .unwrap(),
        "workflow dispatch requested"
    );
    assert_eq!(requests.load(Ordering::SeqCst), 3);
}

#[test]
fn dispatch_default_denial_does_not_initialize_github_client() {
    let home = tempfile::tempdir().unwrap();
    let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
    let repo = tempfile::tempdir().unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let mut env = DefaultCliEnv::new_with_client_factory(
        "akiojin",
        "gwt",
        repo.path().to_path_buf(),
        failing_factory(calls.clone()),
    );
    let call = crate::cli::ActionsDispatchCall {
        workflow: "prepare-release.yml".into(),
        git_ref: "develop".into(),
        inputs: Default::default(),
    };
    let error = env.dispatch_actions(call.clone()).unwrap_err();
    assert!(error.to_string().contains("allowed_workflows"));
    fs::create_dir_all(gwt_core::paths::gwt_home()).unwrap();
    fs::write(
        gwt_core::paths::gwt_home().join("config.toml"),
        "[allowed_workflows]\n\"akiojin/gwt\" = [\"prepare-release.yml\"]\n",
    )
    .unwrap();
    let mut denied = call.clone();
    denied.workflow = "denied.yml".into();
    let error = env.dispatch_actions(denied).unwrap_err();
    let diagnostic = error.to_string();
    assert!(diagnostic.contains("allowed_workflows"), "{diagnostic}");
    assert!(diagnostic.contains("prepare-release.yml"), "{diagnostic}");
    let error = env.dispatch_actions(call).unwrap_err();
    assert!(error.to_string().contains("does not exist"), "{error}");
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn dispatch_prepare_release_uses_allowed_loopback_http_and_rejects_invalid_inputs() {
    use axum::http::{HeaderMap, Method, StatusCode, Uri};
    use gwt_github::client::http::{HttpIssueClient, ReqwestTransport};

    let home = tempfile::tempdir().unwrap();
    let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
    fs::create_dir_all(gwt_core::paths::gwt_home()).unwrap();
    fs::write(
        gwt_core::paths::gwt_home().join("config.toml"),
        "[allowed_workflows]\n\"akiojin/gwt\" = [\"日本語 Release.yml\"]\n",
    )
    .unwrap();
    let yaml = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../.github/workflows/prepare-release.yml"
    ));
    let repo = tempfile::tempdir().unwrap();
    assert!(gwt_core::process::hidden_command("git")
        .args(["init", "-q"])
        .current_dir(repo.path())
        .status()
        .unwrap()
        .success());
    let subdirectory = repo.path().join("crates/gwt");
    fs::create_dir_all(&subdirectory).unwrap();
    fs::create_dir_all(repo.path().join(".github/workflows")).unwrap();
    fs::write(
        repo.path().join(".github/workflows/日本語 Release.yml"),
        yaml,
    )
    .unwrap();

    let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured = requests.clone();
    let app = axum::Router::new().fallback(
        move |method: Method, uri: Uri, headers: HeaderMap, body: String| {
            let captured = captured.clone();
            async move {
                let response = match (method.as_str(), uri.path()) {
                    ("GET", "/repos/akiojin/gwt/actions/workflows/1234") => (
                        StatusCode::OK,
                        r#"{"path":".github/workflows/日本語 Release.yml"}"#.to_string(),
                    ),
                    (
                        "GET",
                        "/repos/akiojin/gwt/contents/.github/workflows/%E6%97%A5%E6%9C%AC%E8%AA%9E%20Release.yml",
                    ) => (StatusCode::OK, yaml.to_string()),
                    (
                        "POST",
                        "/repos/akiojin/gwt/actions/workflows/%E6%97%A5%E6%9C%AC%E8%AA%9E%20Release.yml/dispatches",
                    ) => (StatusCode::NO_CONTENT, String::new()),
                    _ => (StatusCode::NOT_FOUND, String::new()),
                };
                captured.lock().unwrap().push((method, uri, headers, body));
                response
            }
        },
    );
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    runtime.spawn(async move { axum::serve(listener, app).await.unwrap() });
    let factory: Arc<IssueClientFactory> = Arc::new(move |owner, repo| {
        HttpIssueClient::with_transport(
            ReqwestTransport::new().unwrap(),
            "loopback-token".into(),
            owner,
            repo,
        )
        .with_test_endpoints(base.clone(), format!("{base}/graphql"), true)
    });
    let mut env = DefaultCliEnv::new_with_client_factory("akiojin", "gwt", subdirectory, factory);
    let mut call = crate::cli::ActionsDispatchCall {
        workflow: "日本語 Release.yml".into(),
        git_ref: "develop".into(),
        inputs: serde_json::json!({"bump": "auto"})
            .as_object()
            .unwrap()
            .clone(),
    };
    assert_eq!(
        env.dispatch_actions(call.clone()).unwrap(),
        "workflow dispatch requested"
    );
    call.workflow = "1234".into();
    assert_eq!(
        env.dispatch_actions(call.clone()).unwrap(),
        "workflow dispatch requested"
    );
    call.workflow = "日本語 Release.yml".into();
    call.inputs
        .insert("bump".into(), serde_json::Value::Bool(true));
    assert!(env
        .dispatch_actions(call)
        .unwrap_err()
        .to_string()
        .contains("inputs do not match"));

    let requests = requests.lock().unwrap();
    assert_eq!(
        requests
            .iter()
            .map(|(method, uri, _, _)| (method.as_str(), uri.path()))
            .collect::<Vec<_>>(),
        vec![
            (
                "GET",
                "/repos/akiojin/gwt/contents/.github/workflows/%E6%97%A5%E6%9C%AC%E8%AA%9E%20Release.yml"
            ),
            (
                "POST",
                "/repos/akiojin/gwt/actions/workflows/%E6%97%A5%E6%9C%AC%E8%AA%9E%20Release.yml/dispatches"
            ),
            ("GET", "/repos/akiojin/gwt/actions/workflows/1234"),
            (
                "GET",
                "/repos/akiojin/gwt/contents/.github/workflows/%E6%97%A5%E6%9C%AC%E8%AA%9E%20Release.yml"
            ),
            (
                "POST",
                "/repos/akiojin/gwt/actions/workflows/%E6%97%A5%E6%9C%AC%E8%AA%9E%20Release.yml/dispatches"
            ),
            (
                "GET",
                "/repos/akiojin/gwt/contents/.github/workflows/%E6%97%A5%E6%9C%AC%E8%AA%9E%20Release.yml"
            ),
        ]
    );
    for (method, uri, headers, body) in requests.iter() {
        assert_eq!(headers["authorization"], "Bearer loopback-token");
        if uri.path().contains("/contents/") {
            assert_eq!(uri.query(), Some("ref=develop"));
            assert_eq!(headers["accept"], "application/vnd.github.raw+json");
        }
        if method == Method::POST {
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(body).unwrap(),
                serde_json::json!({"ref": "develop", "inputs": {"bump": "auto"}})
            );
        }
    }
}

#[test]
fn release_policy_checkout_bootstrap_uses_the_existing_host_proof_with_inspection_pm() {
    use axum::{http::HeaderMap, routing::post, Json};
    use gwt_core::{
        pm_authorization::{self as authority, OperationIntent},
        test_support::{ScopedEnvOverride, ScopedGwtHome},
    };
    use serde_json::{json, Value};
    use std::sync::atomic::AtomicBool;

    let _env_lock = crate::env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().unwrap();
    let _home = ScopedGwtHome::set(home.path());
    let repo = tempfile::tempdir().unwrap();
    for args in [
        vec!["init", "-q"],
        vec![
            "remote",
            "add",
            "origin",
            "https://github.com/akiojin/gwt.git",
        ],
    ] {
        assert!(gwt_core::process::hidden_command("git")
            .args(args)
            .current_dir(repo.path())
            .status()
            .unwrap()
            .success());
    }
    let mut session = gwt_agent::Session::new(repo.path(), "develop", gwt_agent::AgentId::Codex);
    session.status = gwt_agent::AgentStatus::Running;
    session.project_state_root = Some(repo.path().to_path_buf());
    session.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
    assert!(
        session.execution_binding.is_none(),
        "PM inspection is not producing authority"
    );
    let _session = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, &session.id);
    let prefs = serde_json::from_value(json!({"registration":{
        "session_id":session.id, "agent_id":"codex", "worktree_path":repo.path(),
    }}))
    .unwrap();
    crate::pm_registry::save_pm_prefs(
        &crate::pm_registry::pm_prefs_path_for_repo_path(repo.path()),
        &prefs,
    )
    .unwrap();

    let proofs = Arc::new(AtomicUsize::new(0));
    let malformed = Arc::new(AtomicBool::new(false));
    let (count, corrupt, host_session) = (proofs.clone(), malformed.clone(), session.id.clone());
    let app = axum::Router::new().route(
        "/internal/host-contract",
        post(
            move |headers: HeaderMap, Json(request): Json<crate::AgentHostContractRequest>| {
                let (count, corrupt, host_session) =
                    (count.clone(), corrupt.clone(), host_session.clone());
                async move {
                    assert_eq!(headers["authorization"], "Bearer release-policy-fixture");
                    count.fetch_add(1, Ordering::SeqCst);
                    let mut receipt = crate::describe_authenticated_host_contract(
                        &request,
                        &host_session,
                        "fixture-original-host",
                        0,
                    )
                    .unwrap();
                    if corrupt.load(Ordering::SeqCst) {
                        receipt.nonce = "foreign-proof".into();
                    }
                    Json(receipt)
                }
            },
        ),
    );
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let bridge = format!(
        "http://{}/internal/hook-live",
        listener.local_addr().unwrap()
    );
    runtime.spawn(async move { axum::serve(listener, app).await.unwrap() });
    let _url = ScopedEnvOverride::set(gwt_agent::GWT_HOOK_FORWARD_URL_ENV, bridge);
    let _token = ScopedEnvOverride::set(
        gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV,
        "release-policy-fixture",
    );
    let github_clients = Arc::new(AtomicUsize::new(0));
    let mut env = DefaultCliEnv::new_with_client_factory(
        "akiojin",
        "gwt",
        repo.path().to_path_buf(),
        failing_factory(github_clients.clone()),
    );
    let run = |env: &mut DefaultCliEnv, operation: &str, params: Value| {
        crate::cli::run_collect(
            env,
            crate::cli::json_envelope::parse_operation(operation, &params).unwrap(),
        )
    };
    let (code, output) = run(&mut env, "actions.release_policy.status", json!({})).unwrap();
    assert_eq!(code, 0);
    let status: Value = serde_json::from_str(&output).unwrap();
    assert_eq!(status["current"]["host_verified"], true);
    assert_eq!(status["current"]["context"]["capability_generation"], 0);
    assert_eq!(
        status["current"]["context"]["host_instance_id"],
        "fixture-original-host"
    );
    let intent = OperationIntent {
        operation: "actions.release_policy.add".into(),
        params: json!({"request_id":uuid::Uuid::new_v4().to_string(),
            "expected_token":status["token"],"reason":"Fixture release workflow permission"}),
    };
    // Fixture authority proves the production route, not real native consent.
    let approval = authority::record_approval(
        repo.path(),
        &intent,
        "Fixture release workflow permission",
        "Rollback the fixture addition",
        false,
    )
    .unwrap();
    let mut params = intent.params.clone();
    params["approval_id"] = approval.id.clone().into();
    let audit_before = fs::read(authority::audit_path(repo.path())).unwrap();
    let config = gwt_core::paths::gwt_config_path();
    session.repo_hash = Some("foreign-repository".into());
    session.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
    assert!(run(&mut env, &intent.operation, params.clone()).is_err());
    session.repo_hash =
        gwt_core::repo_hash::detect_repo_hash(repo.path()).map(|hash| hash.as_str().to_owned());
    session.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
    {
        let _foreign_session = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, "unregistered-fixture");
        assert!(run(&mut env, &intent.operation, params.clone()).is_err());
    }
    malformed.store(true, Ordering::SeqCst);
    assert!(run(&mut env, &intent.operation, params.clone()).is_err());
    assert!(
        !config.exists(),
        "rejected context/proof must not write policy"
    );
    assert!(
        !gwt_core::paths::gwt_project_dir_for_repo_path(repo.path())
            .join("project-state/release-policy")
            .exists(),
        "rejected context/proof must not create a request receipt"
    );
    assert_eq!(
        fs::read(authority::audit_path(repo.path())).unwrap(),
        audit_before
    );
    assert!(!authority::approvals(repo.path()).unwrap()[0].consumed);
    malformed.store(false, Ordering::SeqCst);
    let (code, output) = run(&mut env, &intent.operation, params).unwrap();
    assert_eq!(code, 0);
    let result: Value = serde_json::from_str(&output).unwrap();
    assert_eq!(result["outcome"], "succeeded");
    assert!(gwt_config::Settings::load_from_path(&config)
        .unwrap()
        .allowed_workflows["akiojin/gwt"]
        .contains(&"prepare-release.yml".into()));
    assert_eq!(
        proofs.load(Ordering::SeqCst),
        4,
        "status, malformed proof and two fresh add proofs"
    );
    assert_eq!(
        github_clients.load(Ordering::SeqCst),
        0,
        "configuration bootstrap must not instantiate GitHub or dispatch"
    );
}

#[test]
fn pm_settings_operations_reach_loopback_http_through_the_production_env() {
    use axum::http::{HeaderMap, Method, StatusCode, Uri};
    use gwt_core::{
        pm_authorization::{self as authority, OperationIntent},
        test_support::{ScopedEnvOverride, ScopedGwtHome},
    };
    use gwt_github::client::http::{HttpIssueClient, ReqwestTransport};
    use serde_json::{json, Value};

    let _env_lock = crate::env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().unwrap();
    let _home = ScopedGwtHome::set(home.path());
    let _session = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, "pm-settings-loopback");
    let repo = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        assert!(gwt_core::process::hidden_command("git")
            .args(args)
            .current_dir(repo.path())
            .status()
            .unwrap()
            .success());
    };
    git(&["init", "-q"]);
    git(&[
        "remote",
        "add",
        "origin",
        "https://github.com/akiojin/gwt.git",
    ]);

    let prefs = serde_json::from_value(json!({"registration":{
        "session_id":"pm-settings-loopback", "agent_id":"codex",
        "worktree_path":repo.path(),
    }}))
    .unwrap();
    crate::pm_registry::save_pm_prefs(
        &crate::pm_registry::pm_prefs_path_for_repo_path(repo.path()),
        &prefs,
    )
    .unwrap();

    let audit_path = authority::audit_path(repo.path());
    let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured = requests.clone();
    let server_audit_path = audit_path.clone();
    let app = axum::Router::new().fallback(
        move |method: Method, uri: Uri, headers: HeaderMap, body: String| {
            let captured = captured.clone();
            let audit_path = server_audit_path.clone();
            async move {
                let payload: Value = if body.is_empty() {
                    Value::Null
                } else {
                    serde_json::from_str(&body).unwrap()
                };
                let response = match (method.as_str(), uri.path()) {
                    ("POST", "/graphql")
                        if payload["query"]
                            .as_str()
                            .unwrap()
                            .contains("createDiscussion") =>
                    {
                        json!({"data":{"createDiscussion":{"discussion":{
                            "id":"D_17","number":17,
                            "url":"https://github.com/akiojin/gwt/discussions/17"
                        }}}})
                    }
                    ("POST", "/graphql") => json!({"data":{"repository":{
                        "id":"R_gwt","discussionCategories":{
                            "nodes":[{"id":"C_general","name":"General"}],
                            "pageInfo":{"endCursor":null,"hasNextPage":false}
                        }
                    }}}),
                    ("GET", "/repos/akiojin/gwt/pulls/7") => json!({"number":7,"state":"closed","merged":false,"base":{"repo":{"full_name":"akiojin/gwt"}}}),
                    ("PATCH", "/repos/akiojin/gwt/pulls/7") => json!({"number":7,"state":"open","merged":false,"base":{"repo":{"full_name":"akiojin/gwt"}}}),
                    ("GET", "/repos/akiojin/gwt/pulls/8") => json!({"number":8,"state":"open","merged":false,"base":{"repo":{"full_name":"akiojin/gwt"}}}),
                    ("POST", "/repos/akiojin/gwt/pulls/8/reviews") => json!({"id":29,"state":"COMMENTED","body":"Review notes","pull_request_url":"https://api.github.com/repos/akiojin/gwt/pulls/8"}),
                    ("GET", "/repos/akiojin/gwt/releases/tags/v1") => json!({"id":17,"url":"https://api.github.com/repos/akiojin/gwt/releases/17","tag_name":"v1","target_commitish":"main","draft":false,"body":"Old notes"}),
                    ("PATCH", "/repos/akiojin/gwt/releases/17") => json!({"id":17,"url":"https://api.github.com/repos/akiojin/gwt/releases/17","tag_name":"v1","target_commitish":"main","draft":false,"body":"Corrected notes"}),
                    _ => Value::Null,
                };
                let status = if response.is_null() {
                    StatusCode::NOT_FOUND
                } else {
                    StatusCode::OK
                };
                let audit: Value = fs::read_to_string(audit_path)
                    .unwrap()
                    .lines()
                    .last()
                    .map(|line| serde_json::from_str(line).unwrap())
                    .unwrap();
                captured
                    .lock()
                    .unwrap()
                    .push((method, uri, headers, payload, audit));
                (status, response.to_string())
            }
        },
    );
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    runtime.spawn(async move { axum::serve(listener, app).await.unwrap() });
    let factory: Arc<IssueClientFactory> = Arc::new(move |owner, repo| {
        HttpIssueClient::with_transport(
            ReqwestTransport::new().unwrap(),
            "loopback-token".into(),
            owner,
            repo,
        )
        .with_test_endpoints(base.clone(), format!("{base}/graphql"), true)
    });
    let mut env = DefaultCliEnv::new_with_client_factory(
        "akiojin",
        "gwt",
        repo.path().to_path_buf(),
        factory.clone(),
    );
    let run = |env: &mut DefaultCliEnv, intent: &OperationIntent, approval_id: &str| {
        let mut params = intent.params.clone();
        params["approval_id"] = approval_id.into();
        let command = crate::cli::pm_authorization::parse(&intent.operation, &params).unwrap();
        crate::cli::run_collect(env, crate::cli::CliCommand::PmAuthorization(command))
    };
    // Scoped authority is test setup, not evidence of native human consent.
    let approve = |intent: &OperationIntent| {
        authority::record_approval(
            repo.path(),
            intent,
            "Loopback acceptance fixture",
            "Restore fixture settings",
            false,
        )
        .unwrap()
    };
    let discussion = OperationIntent {
        operation: "discussion.create".into(),
        params: json!({"title":"Coordination","body":"Board updates",
            "category":"General"}),
    };
    let approval = approve(&discussion);
    let (code, output) = run(&mut env, &discussion, &approval.id).unwrap();
    assert_eq!(code, 0);
    let discussion_result: Value = serde_json::from_str(&output).unwrap();
    assert_eq!(discussion_result["after"]["discussion"]["number"], 17);

    // Issue #8617: repository administration never reaches GitHub from here,
    // not even with a recorded approval, and leaves that approval unused.
    let request_count = requests.lock().unwrap().len();
    for (operation, params) in [
        (
            "repository.required_checks.update",
            json!({"branch":"develop","add":["Frontend"],"remove":["Old"]}),
        ),
        (
            "repository.required_checks.update",
            json!({"branch":"develop","add":["Frontend"]}),
        ),
        (
            "repository.branch_protection.update",
            json!({"branch":"develop","allow_force_pushes":false}),
        ),
        (
            "repository.settings.set",
            json!({"description":"Updated","has_discussions":true}),
        ),
        ("repository.settings.set", json!({"description":"Updated"})),
    ] {
        let intent = OperationIntent {
            operation: operation.into(),
            params,
        };
        let approval = approve(&intent);
        let refused = run(&mut env, &intent, &approval.id)
            .unwrap_err()
            .to_string();
        assert!(
            refused.contains("refused") && refused.contains("The owner"),
            "{refused}"
        );
        assert!(
            !authority::approvals(repo.path())
                .unwrap()
                .iter()
                .find(|entry| entry.id == approval.id)
                .unwrap()
                .consumed
        );
    }
    assert_eq!(requests.lock().unwrap().len(), request_count);

    let mut results = vec![discussion_result];
    for (operation, params, changed_key, expected) in [
        ("pr.reopen", json!({"number":7}), "state", json!("open")),
        (
            "pr.review.submit",
            json!({"number":8,"event":"COMMENT","body":"Review notes"}),
            "state",
            json!("COMMENTED"),
        ),
        (
            "release.metadata.set",
            json!({"tag":"v1","body":"Corrected notes"}),
            "body",
            json!("Corrected notes"),
        ),
    ] {
        let intent = OperationIntent {
            operation: operation.into(),
            params,
        };
        let approval = approve(&intent);
        let (code, output) = run(&mut env, &intent, &approval.id).unwrap();
        assert_eq!(code, 0, "{operation}: {output}");
        let result: Value = serde_json::from_str(&output).unwrap();
        assert_eq!(result["after"][changed_key], expected, "{operation}");
        results.push(result);
    }

    let audit: Vec<Value> = fs::read_to_string(&audit_path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let completed: Vec<_> = audit
        .iter()
        .filter(|entry| entry["event"] == "succeeded")
        .collect();
    assert_eq!(completed.len(), results.len());
    for (entry, result) in completed.iter().zip(&results) {
        assert_eq!(entry["attempt_id"], result["attempt_id"]);
        assert_eq!(entry["before"], result["before"]);
        assert_eq!(entry["after"], result["after"]);
    }

    let unused = approve(&discussion);
    let request_count = requests.lock().unwrap().len();
    let mut foreign =
        DefaultCliEnv::new_with_client_factory("other", "gwt", repo.path().to_path_buf(), factory);
    assert!(run(&mut foreign, &discussion, &unused.id)
        .unwrap_err()
        .to_string()
        .contains("canonical GitHub repository"));
    git(&[
        "remote",
        "set-url",
        "origin",
        "https://github.com/other/fork.git",
    ]);
    assert!(run(&mut env, &discussion, &unused.id)
        .unwrap_err()
        .to_string()
        .contains("canonical GitHub repository"));
    git(&[
        "remote",
        "set-url",
        "origin",
        "https://github.com/akiojin/gwt.git",
    ]);
    assert!(
        !authority::approvals(repo.path())
            .unwrap()
            .iter()
            .find(|entry| entry.id == unused.id)
            .unwrap()
            .consumed
    );

    let requests = requests.lock().unwrap();
    assert_eq!(
        requests.len(),
        request_count,
        "repository refusals must make zero HTTP writes or reads"
    );
    assert_eq!(
        requests
            .iter()
            .map(|(method, uri, _, _, _)| (method.as_str(), uri.path()))
            .collect::<Vec<_>>(),
        vec![
            ("POST", "/graphql"),
            ("POST", "/graphql"),
            ("GET", "/repos/akiojin/gwt/pulls/7"),
            ("PATCH", "/repos/akiojin/gwt/pulls/7"),
            ("GET", "/repos/akiojin/gwt/pulls/8"),
            ("POST", "/repos/akiojin/gwt/pulls/8/reviews"),
            ("GET", "/repos/akiojin/gwt/releases/tags/v1"),
            ("PATCH", "/repos/akiojin/gwt/releases/17"),
        ]
    );
    assert_eq!(
        requests[0].3["variables"],
        json!({"owner":"akiojin","repo":"gwt","after":null})
    );
    assert_eq!(
        requests[1].3["variables"],
        json!({"repositoryId":"R_gwt","categoryId":"C_general","title":"Coordination","body":"Board updates"})
    );
    assert_eq!(requests[3].3, json!({"state":"open"}));
    assert_eq!(
        requests[5].3,
        json!({"event":"COMMENT","body":"Review notes"})
    );
    assert_eq!(requests[7].3, json!({"body":"Corrected notes"}));
    for (index, operation) in [
        (1, "discussion.create"),
        (3, "pr.reopen"),
        (5, "pr.review.submit"),
        (7, "release.metadata.set"),
    ] {
        assert_eq!(
            requests[index].4["event"], "authorized",
            "authorization audit must precede the HTTP write"
        );
        assert_eq!(
            requests[index].4["attempt"]["scope"]["operation"],
            operation
        );
    }
    for (_, _, headers, _, _) in requests.iter() {
        assert_eq!(headers["authorization"], "Bearer loopback-token");
    }
}

/// pm-self-completion-operations AC-030, AC-031: through the JSON front door
/// and the production env, against a GitHub that lives in this test.
#[test]
fn a_kept_branch_comes_back_only_for_the_pm_and_on_the_users_word() {
    use axum::http::{Method, StatusCode, Uri};
    use gwt_core::{
        pm_authorization as authority,
        test_support::{ScopedEnvOverride, ScopedGwtHome},
        user_instruction::{record_from_prompt, UserInstructionInput, UserInstructionKind},
    };
    use gwt_github::client::http::{HttpIssueClient, ReqwestTransport};
    use serde_json::{json, Value};

    const BRANCH: &str = "work/issue-9910";
    const REFS: &str = "/repos/akiojin/gwt/git/ref/heads/work/issue-9910";
    let head = "d".repeat(40);
    let _env_lock = crate::env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().unwrap();
    let _home = ScopedGwtHome::set(home.path());
    let repo = tempfile::tempdir().unwrap();
    for args in [
        &["init", "-q"][..],
        &["remote", "add", "origin", "https://github.com/akiojin/gwt.git"],
    ] {
        assert!(gwt_core::process::hidden_command("git")
            .args(args)
            .current_dir(repo.path())
            .status()
            .unwrap()
            .success());
    }
    let prefs = serde_json::from_value(json!({"registration":{
        "session_id":"pm-restores", "agent_id":"codex", "worktree_path":repo.path(),
    }}))
    .unwrap();
    crate::pm_registry::save_pm_prefs(
        &crate::pm_registry::pm_prefs_path_for_repo_path(repo.path()),
        &prefs,
    )
    .unwrap();

    // The one branch GitHub has, and how often somebody wrote.
    let github = Arc::new(std::sync::Mutex::new((None::<String>, 0)));
    // A clean-up takes the branch as soon as somebody has seen it.
    let swept = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let sweeping = swept.clone();
    let (server, submitted) = (github.clone(), head.clone());
    let app = axum::Router::new().fallback(move |method: Method, uri: Uri, body: String| {
        let (server, submitted) = (server.clone(), submitted.clone());
        let sweeping = sweeping.clone();
        async move {
            let mut github = server.lock().unwrap();
            let reference = |sha: &str| json!({"ref":format!("refs/heads/{BRANCH}"),"object":{"sha":sha}});
            let pull = json!({"number":9970,"merged":true,
                "head":{"ref":BRANCH,"sha":submitted,"repo":{"full_name":"akiojin/gwt"}},
                "base":{"ref":"develop","repo":{"full_name":"akiojin/gwt"}}});
            let (status, answer) = match (method.as_str(), uri.path()) {
                ("GET", "/repos/akiojin/gwt/pulls/9970") => (StatusCode::OK, pull),
                ("GET", "/repos/akiojin/gwt/pulls") => (StatusCode::OK, json!([pull])),
                ("GET", REFS) if github.0.is_some() => {
                    let answer = reference(github.0.as_ref().unwrap());
                    if sweeping.swap(false, Ordering::SeqCst) {
                        github.0 = None;
                    }
                    (StatusCode::OK, answer)
                }
                ("POST", "/repos/akiojin/gwt/git/refs") => {
                    let sent: Value = serde_json::from_str(&body).unwrap();
                    let sha = sent["sha"].as_str().unwrap().to_string();
                    github.1 += 1;
                    github.0 = Some(sha.clone());
                    (StatusCode::CREATED, reference(&sha))
                }
                ("GET", _) => (StatusCode::NOT_FOUND, json!({"message":"Not Found"})),
                other => panic!("no other write is allowed: {other:?}"),
            };
            (status, answer.to_string())
        }
    });
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    runtime.spawn(async move { axum::serve(listener, app).await.unwrap() });
    let factory: Arc<IssueClientFactory> = Arc::new(move |owner, repo| {
        HttpIssueClient::with_transport(
            ReqwestTransport::new().unwrap(),
            "loopback-token".into(),
            owner,
            repo,
        )
        .with_test_endpoints(base.clone(), format!("{base}/graphql"), true)
    });
    let call = |session: &str, params: Value| -> Result<Value, String> {
        let _session = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, session);
        let mut env = DefaultCliEnv::new_with_client_factory(
            "akiojin",
            "gwt",
            repo.path().to_path_buf(),
            factory.clone(),
        );
        let input = json!({"schema_version":1,"operation":"branch.restore_retained","params":params});
        let mut answer = Vec::new();
        let code = crate::cli::json_envelope::dispatch_input(
            &mut env,
            "gwtd",
            &input.to_string(),
            Some(&mut answer),
        );
        let answer = String::from_utf8(answer).unwrap();
        if code != 0 {
            return Err(answer);
        }
        let answer: Value = serde_json::from_str(&answer).unwrap();
        Ok(serde_json::from_str(answer["output"].as_str().unwrap()).unwrap())
    };
    let said = |turn: &str, original: &str| {
        record_from_prompt(
            repo.path(),
            UserInstructionInput {
                original: original.into(),
                summary: format!("Keep {BRANCH}"),
                answer: "Noted".into(),
                actions: Vec::new(),
                issue_numbers: Vec::new(),
                kind: UserInstructionKind::OneOff,
                supersedes: Vec::new(),
                authorizations: Vec::new(),
            },
            "pm-restores",
            turn,
        )
        .unwrap()
        .id
    };
    let writes = || github.lock().unwrap().1;
    let audit = || fs::read_to_string(authority::audit_path(repo.path())).unwrap_or_default();

    let vague = said("1", "Keep the branch");
    let kept = said("2", &format!("{BRANCH} stays on GitHub."));
    for (session, params, expected) in [
        ("pm-restores", json!({"number":9970}), "protected_branches"),
        ("pm-restores", json!({"number":9970,"retained_by":vague}), "do not name"),
        ("an-agent", json!({"number":9970,"retained_by":kept}), "registered repository PM"),
    ] {
        let refused = call(session, params).unwrap_err();
        assert!(refused.contains(expected), "{refused}");
    }
    assert_eq!((writes(), audit().as_str()), (0, ""));

    let params = json!({"number":9970,"retained_by":kept});
    let restored = call("pm-restores", params.clone()).unwrap();
    assert_eq!(restored["before"]["current_sha"], Value::Null);
    assert_eq!(restored["after"]["current_sha"], head);
    assert_eq!(restored["after"]["created"], true);
    assert_eq!(github.lock().unwrap().0.as_ref(), Some(&head));
    let recorded = audit();
    let recorded: Vec<Value> = recorded
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(recorded.len(), 2);
    assert_eq!(recorded[1]["event"], "succeeded");
    assert_eq!(recorded[1]["params"]["retained_by"], kept);
    let cards = gwt_core::decision_queue::list(repo.path(), None, true).unwrap();
    assert_eq!(cards.len(), 1);

    let again = call("pm-restores", params.clone()).unwrap();
    assert_eq!(again["after"]["created"], false);
    assert_eq!((writes(), audit().lines().count()), (1, 2));

    swept.store(true, Ordering::SeqCst);
    let restored = call("pm-restores", params.clone()).unwrap();
    assert_eq!(restored["after"]["created"], true, "it went after the first look");
    assert_eq!(writes(), 2);

    github.lock().unwrap().0 = Some("e".repeat(40));
    let refused = call("pm-restores", params).unwrap_err();
    assert!(refused.contains("another commit"), "{refused}");
    assert_eq!(writes(), 2);

    // What the settings protect needs no instruction.
    github.lock().unwrap().0 = None;
    let settings = gwt_core::paths::gwt_config_path();
    fs::create_dir_all(settings.parent().unwrap()).unwrap();
    fs::write(&settings, format!("protected_branches = [\"{BRANCH}\"]\n")).unwrap();
    let restored = call("pm-restores", json!({"number":9970})).unwrap();
    assert_eq!(restored["after"]["created"], true);
}

#[test]
fn default_cli_env_construction_does_not_touch_issue_client_factory() {
    let calls = Arc::new(AtomicUsize::new(0));
    let env = DefaultCliEnv::new_with_client_factory(
        "akiojin",
        "gwt",
        PathBuf::from("."),
        failing_factory(calls.clone()),
    );

    assert_eq!(calls.load(Ordering::SeqCst), 0);

    let result = env.client().list_spec_issues(&SpecListFilter::default());
    assert!(matches!(
        result,
        Err(gwt_github::client::ApiError::Unauthorized)
    ));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn owner_runtime_override_requires_complete_explicit_loopback_environment() {
    let _env_lock = crate::env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    const KEYS: [&str; 4] = [
        "GWT_OWNER_GITHUB_TEST_MODE",
        "GWT_OWNER_GITHUB_REST_BASE",
        "GWT_OWNER_GITHUB_GRAPHQL_URL",
        "GWT_OWNER_GITHUB_TOKEN",
    ];
    let _cleared = KEYS.map(gwt_core::test_support::ScopedEnvOverride::unset);
    let _mode =
        gwt_core::test_support::ScopedEnvOverride::set("GWT_OWNER_GITHUB_TEST_MODE", "loopback-v1");
    let _rest = gwt_core::test_support::ScopedEnvOverride::set(
        "GWT_OWNER_GITHUB_REST_BASE",
        "http://127.0.0.1:43123",
    );
    let _graphql = gwt_core::test_support::ScopedEnvOverride::set(
        "GWT_OWNER_GITHUB_GRAPHQL_URL",
        "http://localhost:43123/graphql",
    );
    let _token =
        gwt_core::test_support::ScopedEnvOverride::set("GWT_OWNER_GITHUB_TOKEN", "test-token");
    let deadline = ResolutionDeadline::new(Duration::from_secs(1), Duration::from_secs(5));

    let loopback = gwt_github::client::http::HttpIssueClient::from_owner_environment_with_deadline(
        "akiojin", "gwt", &deadline,
    );
    assert!(loopback.is_ok());

    let _remote_rest = gwt_core::test_support::ScopedEnvOverride::set(
        "GWT_OWNER_GITHUB_REST_BASE",
        "https://example.com",
    );
    let remote = gwt_github::client::http::HttpIssueClient::from_owner_environment_with_deadline(
        "akiojin", "gwt", &deadline,
    );
    assert!(matches!(
        remote,
        Err(gwt_github::client::ApiError::TestOverrideRejected { .. })
    ));
}

#[test]
fn new_for_hooks_keeps_detached_cache_root() {
    let _env_lock = crate::env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let env = DefaultCliEnv::new_for_hooks();

    assert_eq!(
        env.cache_root(),
        crate::issue_cache::detached_issue_cache_root()
    );
}

#[test]
fn test_env_records_io_and_pr_side_effects() {
    let mut env = TestEnv::new(PathBuf::from("cache-root"));
    env.stdin = "from stdin".to_string();
    env.files.insert("input.md".to_string(), "body".to_string());

    assert_eq!(env.read_stdin().expect("stdin"), "from stdin");
    assert_eq!(env.read_stdin().expect("stdin second read"), "");
    assert_eq!(env.read_file("input.md").expect("file"), "body");
    assert_eq!(
        env.read_file("missing.md").expect_err("missing").kind(),
        io::ErrorKind::NotFound
    );

    env.seed_linked_prs(
        42,
        vec![LinkedPrSummary {
            number: 128,
            title: "Coverage".to_string(),
            state: "OPEN".to_string(),
            url: "https://example.test/pr/128".to_string(),
            will_close_target: true,
            merged_at: None,
        }],
    );
    assert_eq!(
        env.fetch_linked_prs(IssueNumber(42)).expect("linked").len(),
        1
    );
    assert_eq!(env.linked_pr_calls(), vec![42]);
    env.clear_linked_pr_calls();
    assert!(env.linked_pr_calls().is_empty());

    env.seed_current_pr(Some(sample_pr_status()));
    assert!(env.fetch_current_pr().expect("current").is_some());
    assert_eq!(env.pr_current_call_count, 1);

    env.seed_created_pr(sample_pr_status());
    let created = env
        .create_pr(
            "develop",
            Some("feature/coverage"),
            "Raise coverage",
            "Body",
            &["coverage".to_string()],
            true,
        )
        .expect("create pr");
    assert_eq!(created.number, 128);
    assert_eq!(env.pr_create_call_log.len(), 1);
    assert_eq!(
        env.pr_create_call_log[0].head.as_deref(),
        Some("feature/coverage")
    );
    assert!(env.pr_create_call_log[0].draft);

    env.seed_pr(7, sample_pr_status());
    let edited = env
        .edit_pr(
            7,
            None,
            Some("Edited"),
            Some("New body"),
            &["tested".to_string()],
        )
        .expect("edit pr");
    assert_eq!(edited.number, 128);
    assert_eq!(env.pr_edit_call_log[0].number, 7);
    assert_eq!(env.pr_edit_call_log[0].title.as_deref(), Some("Edited"));
    assert_eq!(env.fetch_pr(7).expect("fetch pr").number, 128);
    assert_eq!(env.pr_view_call_log, vec![7]);

    env.comment_on_pr(7, "looks good").expect("comment");
    assert_eq!(env.pr_comments, vec![(7, "looks good".to_string())]);

    env.seed_pr_reviews(
        7,
        vec![PrReview {
            id: "review-1".to_string(),
            state: "APPROVED".to_string(),
            body: "Ship it".to_string(),
            submitted_at: "2026-04-20T10:00:00Z".to_string(),
            author: "codex".to_string(),
        }],
    );
    assert_eq!(env.fetch_pr_reviews(7).expect("reviews").len(), 1);
    assert_eq!(env.pr_reviews_call_log, vec![7]);

    env.seed_pr_review_threads(
        7,
        vec![
            PrReviewThread {
                id: "thread-1".to_string(),
                is_resolved: false,
                is_outdated: false,
                path: "src/main.rs".to_string(),
                line: Some(10),
                comments: vec![crate::cli::PrReviewThreadComment {
                    id: "comment-1".to_string(),
                    body: "Please add tests".to_string(),
                    created_at: "2026-04-20T10:00:00Z".to_string(),
                    updated_at: "2026-04-20T10:00:00Z".to_string(),
                    author: "reviewer".to_string(),
                }],
            },
            PrReviewThread {
                id: "thread-2".to_string(),
                is_resolved: true,
                is_outdated: false,
                path: "src/lib.rs".to_string(),
                line: Some(20),
                comments: Vec::new(),
            },
            PrReviewThread {
                id: "thread-3".to_string(),
                is_resolved: false,
                is_outdated: true,
                path: "src/old.rs".to_string(),
                line: None,
                comments: Vec::new(),
            },
        ],
    );
    assert_eq!(env.fetch_pr_review_threads(7).expect("threads").len(), 3);
    assert_eq!(
        env.reply_and_resolve_pr_review_threads(7, "done", None)
            .expect("reply"),
        2
    );
    assert_eq!(
        env.pr_reply_and_resolve_call_log,
        vec![(7, "done".to_string(), None)]
    );

    env.seed_pr_checks(
        7,
        PrChecksSummary {
            summary: "All green".to_string(),
            ci_status: "SUCCESS".to_string(),
            merge_status: "CLEAN".to_string(),
            review_status: "APPROVED".to_string(),
            checks: Vec::new(),
            check_counts: None,
            required_pending_count: None,
        },
    );
    assert_eq!(env.fetch_pr_checks(7).expect("checks").summary, "All green");
    assert_eq!(env.pr_checks_call_log, vec![7]);

    env.seed_run_log(90, "run log");
    env.seed_job_log(91, "job log");
    assert_eq!(env.fetch_actions_run_log(90).expect("run log"), "run log");
    assert_eq!(env.fetch_actions_job_log(91).expect("job log"), "job log");
    assert_eq!(env.run_log_call_log, vec![90]);
    assert_eq!(env.job_log_call_log, vec![91]);

    let output = env
        .run_internal_command(&["gwt".to_string(), "issue".to_string()], "")
        .expect("internal command");
    assert_eq!(output.status, 2);
    assert_eq!(env.internal_command_call_log.len(), 1);
    assert_eq!(
        env.internal_command_call_log[0],
        InternalCommandCall {
            args: vec!["gwt".to_string(), "issue".to_string()],
            stdin: String::new(),
        }
    );
}

#[test]
fn dispatch_accepts_json_envelope_workspace_update_without_argv_flags() {
    use gwt_core::test_support::{ScopedEnvOverride, ScopedGwtHome};

    let _env_lock = crate::env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _forward_url = ScopedEnvOverride::unset(gwt_agent::GWT_HOOK_FORWARD_URL_ENV);
    let _forward_token = ScopedEnvOverride::unset(gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV);
    let _runtime_path = ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV);
    let temp = tempfile::tempdir().expect("tempdir");
    let home = tempfile::tempdir().expect("home tempdir");
    let _home = ScopedGwtHome::set(home.path());
    crate::cli::workspace::tests::seed_valid_update_target(temp.path(), "session-json");
    let _session = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, "session-json");
    let mut env = TestEnv::new(temp.path().to_path_buf());
    env.stdin = r#"{
        "schema_version": 1,
        "operation": "workspace.update",
        "params": {
            "agent_session": "session-json",
            "purpose": "JSON envelope contract",
            "current_focus": "writing RED tests"
        }
    }"#
    .to_string();

    let code = dispatch(&mut env, &["gwtd".to_string()]);

    assert_eq!(
        code,
        0,
        "JSON envelope dispatch should succeed, stderr: {}",
        String::from_utf8_lossy(&env.stderr)
    );
    let stdout: serde_json::Value =
        serde_json::from_slice(&env.stdout).expect("parse JSON envelope response");
    assert_eq!(
        stdout.get("ok").and_then(|value| value.as_bool()),
        Some(true),
        "JSON envelope output must be machine-readable success JSON, got: {}",
        String::from_utf8_lossy(&env.stdout)
    );
    let projection =
        load_or_default_workspace_projection(temp.path()).expect("load workspace projection");
    let agent = projection
        .agents
        .iter()
        .find(|agent| agent.session_id == "session-json")
        .expect("agent upserted by workspace update");
    assert_eq!(
        agent.title_summary.as_deref(),
        Some("JSON envelope contract")
    );
    assert_eq!(agent.current_focus.as_deref(), Some("writing RED tests"));
}

#[test]
fn dispatch_json_envelope_hook_health_returns_managed_health_json() {
    let _env_lock = crate::env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempfile::tempdir().expect("tempdir");
    let stable_hook_bin = temp.path().join(format!(
        "stable O'Brien gwtd{}",
        std::env::consts::EXE_SUFFIX
    ));
    write_executable_fixture(&stable_hook_bin, "test binary");
    let _hook_bin =
        gwt_core::test_support::ScopedEnvOverride::set("GWT_HOOK_BIN", stable_hook_bin.as_os_str());
    gwt_skills::generate_settings_local(temp.path()).expect("claude hooks");
    gwt_skills::generate_codex_hooks(temp.path()).expect("codex hooks");
    let runtime_path = temp.path().join("runtime-state.json");
    crate::cli::hook::runtime_state::write_for_event(&runtime_path, "PreToolUse")
        .expect("runtime state");
    let profile_path = temp.path().join("profile.jsonl");
    fs::write(
        &profile_path,
        serde_json::to_string(&serde_json::json!({
            "event": "PreToolUse",
            "handler": "workflow-policy",
            "status": "ok",
            "duration_ms": 1400.0,
            "occurred_at": "2026-06-17T00:00:00.000Z"
        }))
        .unwrap(),
    )
    .expect("profile");
    let mut env = TestEnv::new(temp.path().to_path_buf());
    env.stdin = serde_json::json!({
        "schema_version": 1,
        "operation": "hook.health",
        "params": {
            "runtime_state_path": runtime_path,
            "profile_path": profile_path
        }
    })
    .to_string();

    let code = dispatch(&mut env, &["gwtd".to_string()]);

    assert_eq!(
        code,
        0,
        "hook.health JSON envelope should succeed, stderr: {}",
        String::from_utf8_lossy(&env.stderr)
    );
    let stdout: serde_json::Value =
        serde_json::from_slice(&env.stdout).expect("parse JSON envelope response");
    assert_eq!(stdout["ok"].as_bool(), Some(true));
    assert_eq!(stdout["operation"].as_str(), Some("hook.health"));
    let health: serde_json::Value =
        serde_json::from_str(stdout["output"].as_str().expect("output string"))
            .expect("parse hook health output");
    assert_eq!(health["status"].as_str(), Some("needs_attention"));
    assert_eq!(health["last_event"].as_str(), Some("PreToolUse"));
    assert_eq!(
        health["slow_handlers"][0]["handler"].as_str(),
        Some("workflow-policy")
    );

    let paths = [
        temp.path().join(".claude/settings.local.json"),
        temp.path().join(".codex/hooks.json"),
    ];
    let before: Vec<_> = paths.iter().map(|path| fs::read(path).unwrap()).collect();
    let runtime_bin = temp.path().join("runtime-gwtd");
    let _runtime_bin =
        gwt_core::test_support::ScopedEnvOverride::set("GWT_BIN_PATH", runtime_bin.as_os_str());
    let opt_in_profile = temp.path().join("opt-in-profile.jsonl");
    let _profile = gwt_core::test_support::ScopedEnvOverride::set(
        "GWT_HOOK_PROFILE_PATH",
        opt_in_profile.as_os_str(),
    );
    for explicit_profile in [Some(&profile_path), None] {
        env.stdout.clear();
        env.stdin = serde_json::json!({
            "schema_version": 1, "operation": "hook.doctor",
            "params": {"profile_path": explicit_profile}
        })
        .to_string();
        assert_eq!(dispatch(&mut env, &["gwtd".to_string()]), 0);
        let envelope: serde_json::Value = serde_json::from_slice(&env.stdout).unwrap();
        let doctor: serde_json::Value =
            serde_json::from_str(envelope["output"].as_str().unwrap()).unwrap();
        let audit = &doctor["configuration_audit"];
        assert_eq!(audit["asset_root"], serde_json::json!(temp.path()));
        assert_eq!(audit["gwt_bin_path"], serde_json::json!(runtime_bin));
        assert_eq!(audit["gwt_hook_bin"], serde_json::json!(stable_hook_bin));
        assert_eq!(
            audit["profile_path"],
            serde_json::json!(explicit_profile.unwrap_or(&opt_in_profile))
        );
        let configs = audit["configs"]
            .as_array()
            .expect("configuration observations");
        assert_eq!(configs.len(), 2);
        for (config, provider) in configs.iter().zip(["claude", "codex"]) {
            assert_eq!(config["provider"], provider);
            assert_eq!(config["state"], "present");
            assert!(config["error"].is_null());
            let binaries = config["event_binaries"].as_array().unwrap();
            assert_eq!(binaries.len(), 5);
            assert_eq!(
                binaries
                    .iter()
                    .map(|entry| entry["event"].as_str().unwrap())
                    .collect::<Vec<_>>(),
                [
                    "SessionStart",
                    "UserPromptSubmit",
                    "PreToolUse",
                    "PostToolUse",
                    "Stop"
                ]
            );
            assert!(binaries
                .iter()
                .all(|entry| entry["fallback_binary"] == serde_json::json!(stable_hook_bin)));
        }
        assert!(!opt_in_profile.exists(), "audit must not enable profiling");
        for (path, original) in paths.iter().zip(&before) {
            assert_eq!(fs::read(path).unwrap(), *original);
        }
    }
}

#[test]
fn hook_doctor_configuration_audit_distinguishes_read_failures() {
    let _env_lock = crate::env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join(".claude/settings.local.json");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    for state in ["missing", "invalid_json", "unreadable"] {
        if state == "invalid_json" {
            fs::write(&path, "{invalid").unwrap();
        }
        if state == "unreadable" {
            fs::remove_file(&path).unwrap();
            fs::create_dir(&path).unwrap();
        }
        let mut env = TestEnv::new(temp.path().to_path_buf());
        env.stdin = serde_json::json!({"schema_version":1,"operation":"hook.doctor","params":{}})
            .to_string();
        assert_eq!(dispatch(&mut env, &["gwtd".to_string()]), 0);
        let envelope: serde_json::Value = serde_json::from_slice(&env.stdout).unwrap();
        let doctor: serde_json::Value =
            serde_json::from_str(envelope["output"].as_str().unwrap()).unwrap();
        let config = &doctor["configuration_audit"]["configs"][0];
        assert_eq!(config["path"], serde_json::json!(path));
        assert_eq!(config["state"], state);
        assert!(config["error"].is_string());
        assert_eq!(config["event_binaries"], serde_json::json!([]));
    }
}

#[test]
fn hook_doctor_managed_browser_fails_closed_without_current_source() {
    let _env_lock = crate::env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempfile::tempdir().unwrap();
    let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join(".gwt"));
    let _session = gwt_core::test_support::ScopedEnvOverride::unset("GWT_SESSION_ID");
    let mut env = TestEnv::new(temp.path().to_path_buf());
    env.stdin = serde_json::json!({"schema_version":1, "operation":"hook.doctor", "params":{"purpose":"managed_browser"}}).to_string();
    assert_eq!(dispatch(&mut env, &["gwtd".to_string()]), 0);
    let envelope: serde_json::Value = serde_json::from_slice(&env.stdout).unwrap();
    let doctor: serde_json::Value =
        serde_json::from_str(envelope["output"].as_str().unwrap()).unwrap();
    assert_eq!(doctor["preflight"]["result"], "unknown");
    assert_eq!(doctor["preflight"]["context"], "missing");
    assert!(doctor["health"].is_object());
}

#[test]
fn hook_doctor_reports_codex_trust_command_mismatch_without_registering_it() {
    let _env_lock = crate::env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempfile::tempdir().expect("tempdir");
    let _runtime = gwt_core::test_support::ScopedEnvOverride::unset("GWT_SESSION_RUNTIME_PATH");
    let codex_home = temp.path().join("codex-home");
    let _codex_home =
        gwt_core::test_support::ScopedEnvOverride::set("CODEX_HOME", codex_home.as_os_str());
    let stable_hook_bin = temp
        .path()
        .join(format!("stable-gwtd{}", std::env::consts::EXE_SUFFIX));
    write_executable_fixture(&stable_hook_bin, "test binary");
    let _hook_bin =
        gwt_core::test_support::ScopedEnvOverride::set("GWT_HOOK_BIN", stable_hook_bin.as_os_str());
    gwt_skills::generate_codex_hooks(temp.path()).unwrap();
    let hooks_path = temp.path().join(".codex/hooks.json");
    let mut hooks: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&hooks_path).unwrap()).unwrap();
    hooks["hooks"]["SessionStart"][0]["hooks"][0]["command"] =
        serde_json::json!("gwtd hook event SessionStart");
    fs::write(&hooks_path, serde_json::to_string(&hooks).unwrap()).unwrap();
    let hooks_before = fs::read(&hooks_path).unwrap();
    let mut env = TestEnv::new(temp.path().to_path_buf());
    env.stdin = serde_json::json!({
        "schema_version": 1,
        "operation": "hook.doctor",
        "params": {}
    })
    .to_string();
    assert_eq!(dispatch(&mut env, &["gwtd".to_string()]), 0);
    let envelope: serde_json::Value = serde_json::from_slice(&env.stdout).unwrap();
    let doctor: serde_json::Value =
        serde_json::from_str(envelope["output"].as_str().unwrap()).unwrap();
    assert_eq!(
        doctor["repair_plan"],
        serde_json::json!({
            "automatic": ["materialize_managed_git_hooks", "regenerate_managed_provider_configs"],
            "user_actions": ["verify_codex_hook_trust"],
            "new_session_actions": ["start_new_agent_session"]
        })
    );
    let audit = &doctor["codex_hook_audit"];
    assert_eq!(audit["discovery_mode"], "both");
    assert_eq!(
        audit["expected_hook_paths"],
        serde_json::json!([hooks_path])
    );
    assert_eq!(audit["trust"]["wrote_trust_state"], false);
    let observation = &doctor["configuration_audit"]["configs"][1];
    assert_eq!(observation["path"], serde_json::json!(hooks_path));
    assert_eq!(observation["state"], "present");
    assert_eq!(observation["event_binaries"][0]["event"], "SessionStart");
    assert_eq!(observation["event_binaries"][0]["fallback_binary"], "gwtd");
    assert_eq!(
        doctor["managed_hook_bin"].as_str(),
        Some(stable_hook_bin.to_str().unwrap()),
        "doctor must expose the same fallback selected by ordinary materialization"
    );
    // Join the decoded issue strings: serializing the array would JSON-escape
    // Windows `\` separators and hide the trust key from a substring match.
    let issues = doctor["health"]["issues"]
        .as_array()
        .expect("health issues array")
        .iter()
        .map(|issue| issue.as_str().expect("health issue string"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        issues.contains("Codex hook trust") && issues.contains("stored_hash=<missing>"),
        "doctor must expose persisted trust failures: {issues}"
    );
    assert!(issues.contains("hook.register_codex_managed_hook_trust"));
    // The trust key uses the shared derivation (native separators), not a
    // hand-built `/` path, so the expectation holds on Windows too.
    let session_start_key = format!(
        "{}:session_start:0:0",
        gwt_skills::codex_hook_trust_key_path(&hooks_path)
            .expect("derive Codex hook trust key")
            .display()
    );
    assert!(
        issues.contains(&session_start_key),
        "doctor must name the mismatched trust key {session_start_key}: {issues}"
    );
    assert!(issues.contains("command mismatch") && issues.contains("expected_command="));
    assert!(issues.contains("actual_command=`gwtd hook event SessionStart`"));
    assert_eq!(
        audit["trust"]["modified_gwt_hooks"],
        serde_json::json!([session_start_key])
    );
    assert_eq!(fs::read(&hooks_path).unwrap(), hooks_before);
    assert!(!codex_home.join("config.toml").exists());

    for (kind, command) in [
        (
            "command",
            "echo private-value; gwtd hook event SessionStart",
        ),
        (
            "command",
            r#"printf '%s' "gwt_fallback='private-value';"; gwtd hook event SessionStart"#,
        ),
        (
            "command",
            r#"gwt_fallback='/opt/first'; gwt_fallback='/opt/second'; "$gwt_fallback" hook event SessionStart"#,
        ),
        ("prompt", "gwtd hook event SessionStart"),
    ] {
        // A displayed assignment or a reassigned variable is not a known binary.
        hooks["hooks"]["SessionStart"][0]["hooks"][0]["type"] = serde_json::json!(kind);
        hooks["hooks"]["SessionStart"][0]["hooks"][0]["command"] = serde_json::json!(command);
        fs::write(&hooks_path, serde_json::to_vec(&hooks).unwrap()).unwrap();
        let before = fs::read(&hooks_path).unwrap();
        env.stdout.clear();
        env.stdin = serde_json::json!({"schema_version":1,"operation":"hook.doctor","params":{}})
            .to_string();
        assert_eq!(dispatch(&mut env, &["gwtd".to_string()]), 0);
        let envelope: serde_json::Value = serde_json::from_slice(&env.stdout).unwrap();
        let doctor: serde_json::Value =
            serde_json::from_str(envelope["output"].as_str().unwrap()).unwrap();
        let observations = &doctor["configuration_audit"];
        let binaries = observations["configs"][1]["event_binaries"]
            .as_array()
            .unwrap();
        if kind == "command" {
            assert!(binaries[0]["fallback_binary"].is_null(), "{command}");
        } else {
            assert!(!binaries
                .iter()
                .any(|entry| entry["event"] == "SessionStart"));
        }
        assert!(!observations.to_string().contains("private-value"));
        assert_eq!(fs::read(&hooks_path).unwrap(), before);
    }
}

#[test]
fn hook_doctor_keeps_unmaterialized_worktree_inactive_with_shared_hooks() {
    let _env_lock = crate::env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _hook_bin = gwt_skills::settings_local::ScopedHookBin::set("gwtd");
    let temp = tempfile::tempdir().unwrap();
    let _runtime = gwt_core::test_support::ScopedEnvOverride::unset("GWT_SESSION_RUNTIME_PATH");
    let repo = temp.path().join("project");
    let gitdir = repo.join("project.git/worktrees/linked");
    let worktree = repo.join("work/linked");
    fs::create_dir_all(&gitdir).unwrap();
    fs::create_dir_all(&worktree).unwrap();
    fs::write(
        worktree.join(".git"),
        format!("gitdir: {}\n", gitdir.display()),
    )
    .unwrap();
    let codex_home = temp.path().join("codex-home");
    let _codex_home =
        gwt_core::test_support::ScopedEnvOverride::set("CODEX_HOME", codex_home.as_os_str());
    gwt_skills::generate_codex_hooks_for_mode(
        &worktree,
        gwt_skills::CodexHookDiscoveryMode::WorkspaceHome,
    )
    .unwrap();
    assert!(repo.join(".codex/hooks.json").exists());
    assert!(!worktree.join(".codex").exists());
    let mut env = TestEnv::new(worktree.clone());
    let doctor_request = serde_json::json!({
        "schema_version": 1, "operation": "hook.doctor", "params": {}
    })
    .to_string();
    env.stdin = doctor_request.clone();
    assert_eq!(dispatch(&mut env, &["gwtd".to_string()]), 0);
    let envelope: serde_json::Value = serde_json::from_slice(&env.stdout).unwrap();
    let doctor: serde_json::Value =
        serde_json::from_str(envelope["output"].as_str().unwrap()).unwrap();
    assert_eq!(doctor["health"]["status"].as_str(), Some("inactive"));
    assert!(doctor["codex_hook_audit"].is_null());
    assert_eq!(
        doctor["configuration_audit"]["asset_root"],
        serde_json::json!(worktree)
    );
    let configs = doctor["configuration_audit"]["configs"].as_array().unwrap();
    assert_eq!(
        configs[1]["path"],
        serde_json::json!(worktree.join(".codex/hooks.json"))
    );
    assert_eq!(configs[1]["state"], "missing");
    assert_eq!(
        configs[2]["path"],
        serde_json::json!(repo.join(".codex/hooks.json"))
    );
    assert_eq!(configs[2]["state"], "present");
    assert_eq!(
        doctor["repair_plan"],
        serde_json::json!({
            "automatic": ["materialize_managed_git_hooks"],
            "user_actions": [],
            "new_session_actions": []
        })
    );
    assert!(!codex_home.join("config.toml").exists());

    // A materialized local surface must audit both discovery paths even when
    // no runtime sidecar exists and the shared hooks file has disappeared.
    gwt_skills::generate_codex_hooks_for_mode(
        &worktree,
        gwt_skills::CodexHookDiscoveryMode::WorktreeLocal,
    )
    .unwrap();
    fs::remove_dir_all(repo.join(".codex")).unwrap();
    let hooks_path = worktree.join(".codex/hooks.json");
    let hooks_before = fs::read(&hooks_path).unwrap();
    env.stdout.clear();
    env.stdin = doctor_request.clone();
    assert_eq!(dispatch(&mut env, &["gwtd".to_string()]), 0);
    let envelope: serde_json::Value = serde_json::from_slice(&env.stdout).unwrap();
    let doctor: serde_json::Value =
        serde_json::from_str(envelope["output"].as_str().unwrap()).unwrap();
    let audit = &doctor["codex_hook_audit"];
    assert_eq!(audit["discovery_mode"], "both");
    assert_eq!(
        audit["expected_hook_paths"],
        serde_json::json!([
            worktree.join(".codex/hooks.json"),
            repo.join(".codex/hooks.json")
        ])
    );
    assert_eq!(
        audit["trust"]["missing_managed_events"]
            .as_array()
            .unwrap()
            .len(),
        5
    );
    let shared_hook_key =
        gwt_skills::codex_hook_trust_key_path(&repo.join(".codex/hooks.json")).unwrap();
    assert!(audit["trust"]["missing_managed_events"]
        .as_array()
        .unwrap()
        .iter()
        .all(|entry| entry
            .as_str()
            .unwrap()
            .starts_with(shared_hook_key.to_str().unwrap())));
    assert_eq!(fs::read(hooks_path).unwrap(), hooks_before);
    assert!(!codex_home.join("config.toml").exists());

    gwt_skills::generate_codex_hooks_for_mode(&worktree, gwt_skills::CodexHookDiscoveryMode::Both)
        .unwrap();
    let config = codex_home.join("config.toml");
    gwt_skills::register_codex_managed_hook_trust_for_mode(
        &worktree,
        &config,
        gwt_skills::CodexHookDiscoveryMode::Both,
    )
    .unwrap();
    let config_before = fs::read(&config).unwrap();
    let hooks_path = worktree.join(".codex/hooks.json");
    let mut hooks: serde_json::Value =
        serde_json::from_slice(&fs::read(&hooks_path).unwrap()).unwrap();
    hooks["hooks"].as_object_mut().unwrap().remove("PreToolUse");
    hooks["hooks"]["Stop"].as_array_mut().unwrap().push(
        serde_json::json!({"matcher":"*","hooks":[{"type":"command","command":"echo user hook"}]}),
    );
    fs::write(&hooks_path, serde_json::to_vec(&hooks).unwrap()).unwrap();
    let hooks_before = fs::read(&hooks_path).unwrap();
    env.stdout.clear();
    env.stdin = doctor_request.clone();
    assert_eq!(dispatch(&mut env, &["gwtd".to_string()]), 0);
    let envelope: serde_json::Value = serde_json::from_slice(&env.stdout).unwrap();
    let doctor: serde_json::Value =
        serde_json::from_str(envelope["output"].as_str().unwrap()).unwrap();
    let trust = &doctor["codex_hook_audit"]["trust"];
    assert_eq!(
        trust["missing_managed_events"],
        serde_json::json!([format!(
            "{}:PreToolUse",
            gwt_skills::codex_hook_trust_key_path(&hooks_path)
                .unwrap()
                .display()
        )])
    );
    assert_eq!(trust["trusted_entries"].as_array().unwrap().len(), 9);
    assert_eq!(trust["modified_gwt_hooks"], serde_json::json!([]));
    assert_eq!(fs::read(hooks_path).unwrap(), hooks_before);
    assert_eq!(fs::read(config).unwrap(), config_before);
}

#[test]
fn dispatch_json_envelope_hook_doctor_can_repair_missing_managed_configs() {
    let _env_lock = crate::env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _runtime_path =
        gwt_core::test_support::ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV);
    let temp = tempfile::tempdir().expect("tempdir");
    let codex_home = temp.path().join("codex-home");
    let _codex_home =
        gwt_core::test_support::ScopedEnvOverride::set("CODEX_HOME", codex_home.as_os_str());
    let stable_hook_bin = temp
        .path()
        .join(format!("stable-gwtd{}", std::env::consts::EXE_SUFFIX));
    write_executable_fixture(&stable_hook_bin, "test binary");
    let _hook_bin =
        gwt_core::test_support::ScopedEnvOverride::set("GWT_HOOK_BIN", stable_hook_bin.as_os_str());
    fs::create_dir_all(temp.path().join(".codex")).expect("codex dir");
    let mut env = TestEnv::new(temp.path().to_path_buf());
    env.stdin = serde_json::json!({
        "schema_version": 1,
        "operation": "hook.doctor",
        "params": {
            "repair": true
        }
    })
    .to_string();

    let code = dispatch(&mut env, &["gwtd".to_string()]);

    assert_eq!(
        code,
        0,
        "hook.doctor JSON envelope should succeed, stderr: {}",
        String::from_utf8_lossy(&env.stderr)
    );
    assert!(temp.path().join(".codex/hooks.json").exists());
    let stdout: serde_json::Value =
        serde_json::from_slice(&env.stdout).expect("parse JSON envelope response");
    let doctor: serde_json::Value =
        serde_json::from_str(stdout["output"].as_str().expect("output string"))
            .expect("parse hook doctor output");
    assert_eq!(doctor["repair"]["repaired"].as_bool(), Some(true));
    assert_eq!(
        doctor["repair_plan"],
        serde_json::json!({
            "automatic": ["materialize_managed_git_hooks", "regenerate_managed_provider_configs"],
            "user_actions": ["verify_codex_hook_trust"],
            "new_session_actions": ["start_new_agent_session"]
        })
    );
    assert_eq!(
        doctor["repair_writer"]["pid"].as_u64(),
        Some(u64::from(std::process::id()))
    );
    assert_eq!(
        doctor["repair_writer"]["executable"].as_str(),
        std::env::current_exe().unwrap().to_str()
    );
    let guarantee = doctor["repair_guarantee"].as_str().unwrap_or_default();
    assert!(
        guarantee.contains("managed hook configuration")
            && guarantee.contains("launch success require separate verification"),
        "repair must state its configuration-only guarantee: {guarantee}"
    );
    assert_eq!(doctor["health"]["status"].as_str(), Some("needs_attention"));
    assert!(doctor["health"]["issues"]
        .to_string()
        .contains("stored_hash=<missing>"));
    assert!(!codex_home.join("config.toml").exists());
}

#[test]
fn hook_doctor_repair_does_not_persist_path_local_build_binary() {
    let _env_lock = crate::env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempfile::tempdir().expect("tempdir");
    let git_status = gwt_core::process::hidden_command("git")
        .args(["init", "-q"])
        .current_dir(temp.path())
        .status()
        .expect("git init");
    assert!(git_status.success());
    let local_bin = temp
        .path()
        .join(format!("target/debug/gwtd{}", std::env::consts::EXE_SUFFIX));
    fs::create_dir_all(local_bin.parent().expect("bin parent")).expect("bin dir");
    write_executable_fixture(&local_bin, "local");
    fs::create_dir_all(temp.path().join(".codex")).expect("codex dir");
    let old_path = std::env::var_os("PATH").unwrap_or_default();
    let joined = std::env::join_paths(
        std::iter::once(local_bin.parent().unwrap().to_path_buf())
            .chain(std::env::split_paths(&old_path)),
    )
    .expect("PATH");
    let _path = gwt_core::test_support::ScopedEnvOverride::set("PATH", joined);
    assert_eq!(
        crate::cli::gwtd_resolver::hook_binary_on_path("gwtd").expect("PATH-local gwtd candidate"),
        local_bin
    );
    let _hook_bin = gwt_core::test_support::ScopedEnvOverride::set("GWT_HOOK_BIN", "");
    let mut env = TestEnv::new(temp.path().to_path_buf());
    env.stdin = serde_json::json!({
        "schema_version": 1,
        "operation": "hook.doctor",
        "params": { "repair": true }
    })
    .to_string();

    let code = dispatch(&mut env, &["gwtd".to_string()]);

    assert_eq!(code, 0, "{}", String::from_utf8_lossy(&env.stderr));
    let rendered = fs::read_to_string(temp.path().join(".codex/hooks.json")).unwrap();
    let hooks: serde_json::Value = serde_json::from_str(&rendered).unwrap();
    let local_bin_text = local_bin.display().to_string().replace('\\', "/");
    let mut command_count = 0;
    for groups in hooks["hooks"].as_object().unwrap().values() {
        for group in groups.as_array().unwrap() {
            for hook in group["hooks"].as_array().unwrap() {
                command_count += 1;
                let command = hook["command"].as_str().unwrap();
                let payload = gwt_skills::decode_powershell_encoded_command(command)
                    .unwrap_or_else(|| command.to_string());
                assert!(payload.contains("GWT_BIN_PATH"), "{payload}");
                assert!(
                    !payload.replace('\\', "/").contains(&local_bin_text),
                    "doctor persisted a worktree-local binary: {payload}"
                );
            }
        }
    }
    assert!(command_count > 0, "doctor must generate managed hooks");
}

#[test]
fn dispatch_json_envelope_board_post_rejects_purpose_fields() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut env = TestEnv::new(temp.path().to_path_buf());
    env.stdin = r#"{
        "schema_version": 1,
        "operation": "board.post",
        "params": {
            "kind": "status",
            "body": "現在の状態: Board投稿です。",
            "purpose": "Should not update title"
        }
    }"#
    .to_string();

    let code = dispatch(&mut env, &["gwtd".to_string()]);

    assert_eq!(code, 2);
    let stderr = String::from_utf8(env.stderr.clone()).expect("stderr utf8");
    assert!(
        stderr.contains("board.post") && stderr.contains("purpose"),
        "JSON envelope must reject Board purpose mutation, got: {stderr}"
    );
}

#[test]
fn dispatch_json_envelope_actions_logs_uses_json_params() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut env = TestEnv::new(temp.path().to_path_buf());
    env.seed_run_log(273, "run log from JSON envelope");
    env.stdin = r#"{
        "schema_version": 1,
        "operation": "actions.logs",
        "params": {
            "run_id": 273
        }
    }"#
    .to_string();

    let code = dispatch(&mut env, &["gwtd".to_string()]);

    assert_eq!(
        code,
        0,
        "actions.logs JSON envelope should succeed, stderr: {}",
        String::from_utf8_lossy(&env.stderr)
    );
    assert_eq!(env.run_log_call_log, vec![273]);
    let stdout = String::from_utf8(env.stdout.clone()).expect("stdout utf8");
    assert!(stdout.contains(r#""operation":"actions.logs""#), "{stdout}");
    assert!(stdout.contains("run log from JSON envelope"), "{stdout}");
}

/// Issue #3865 AC-1: `issue.edit` updates a plain Issue body and the change
/// is readable through `issue.view` with `refresh:true`.
#[test]
fn dispatch_json_envelope_issue_edit_roundtrips_through_issue_view_refresh() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut env = TestEnv::new(temp.path().to_path_buf());
    env.client.seed(sample_issue_snapshot(7, &["bug"]));
    env.stdin = r#"{
        "schema_version": 1,
        "operation": "issue.edit",
        "params": {
            "number": 7,
            "body": "Corrected: the official curl installer exists"
        }
    }"#
    .to_string();

    let code = dispatch(&mut env, &["gwtd".to_string()]);
    assert_eq!(
        code,
        0,
        "issue.edit JSON envelope should succeed, stderr: {}",
        String::from_utf8_lossy(&env.stderr)
    );
    let stdout = String::from_utf8(env.stdout.clone()).expect("stdout utf8");
    assert!(stdout.contains(r#""operation":"issue.edit""#), "{stdout}");
    assert!(stdout.contains("updated issue #7"), "{stdout}");

    env.stdout.clear();
    env.stdin = r#"{
        "schema_version": 1,
        "operation": "issue.view",
        "params": { "number": 7, "refresh": true }
    }"#
    .to_string();
    let code = dispatch(&mut env, &["gwtd".to_string()]);
    assert_eq!(code, 0, "stderr: {}", String::from_utf8_lossy(&env.stderr));
    let stdout = String::from_utf8(env.stdout.clone()).expect("stdout utf8");
    assert!(
        stdout.contains("Corrected: the official curl installer exists"),
        "{stdout}"
    );
    assert!(
        stdout.contains("Issue 7"),
        "title must be untouched: {stdout}"
    );
    assert!(
        stdout.contains("labels: bug"),
        "labels must be untouched: {stdout}"
    );
}

#[test]
fn dispatch_json_envelope_issue_create_uses_body_param() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut env = TestEnv::new(temp.path().to_path_buf());
    env.stdin = r#"{
        "schema_version": 1,
        "operation": "issue.create",
        "params": {
            "title": "JSON body issue",
            "body": "Body supplied directly through params.body",
            "labels": ["bug", "agent"]
        }
    }"#
    .to_string();

    let code = dispatch(&mut env, &["gwtd".to_string()]);

    assert_eq!(
        code,
        0,
        "issue.create JSON envelope should succeed, stderr: {}",
        String::from_utf8_lossy(&env.stderr)
    );
    let snapshot = match env
        .client
        .fetch(IssueNumber(1), None)
        .expect("created issue fetch")
    {
        gwt_github::client::FetchResult::Updated(snapshot) => snapshot,
        gwt_github::client::FetchResult::NotModified => panic!("fresh fetch should update"),
    };
    assert_eq!(snapshot.title, "JSON body issue");
    assert_eq!(snapshot.body, "Body supplied directly through params.body");
    assert_eq!(snapshot.labels, vec!["bug", "agent"]);
}

#[test]
fn dispatch_json_envelope_pr_create_uses_body_param() {
    let _lock = crate::env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _session = gwt_core::test_support::ScopedEnvOverride::unset(GWT_SESSION_ID_ENV);
    let temp = tempfile::tempdir().expect("tempdir");
    for args in [
        vec!["init", "-q"],
        vec![
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "chore: fixture",
        ],
        vec!["update-ref", "refs/remotes/origin/develop", "HEAD"],
    ] {
        assert!(gwt_core::process::hidden_command("git")
            .args(args)
            .current_dir(temp.path())
            .status()
            .unwrap()
            .success());
    }
    let mut env = TestEnv::new(temp.path().to_path_buf());
    env.seed_created_pr(sample_pr_status());
    env.stdin = r#"{
        "schema_version": 1,
        "operation": "pr.create",
        "params": {
            "base": "develop",
            "head": "work/json-envelope",
            "title": "Wire JSON envelope",
            "body": "PR body supplied directly through params.body",
            "labels": ["agent"],
            "draft": false
        }
    }"#
    .to_string();

    let code = dispatch(&mut env, &["gwtd".to_string()]);

    assert_eq!(
        code,
        0,
        "pr.create JSON envelope should succeed, stderr: {}",
        String::from_utf8_lossy(&env.stderr)
    );
    assert_eq!(env.pr_create_call_log.len(), 1);
    let call = &env.pr_create_call_log[0];
    assert_eq!(call.base, "develop");
    assert_eq!(call.head.as_deref(), Some("work/json-envelope"));
    assert_eq!(call.title, "Wire JSON envelope");
    assert_eq!(call.body, "PR body supplied directly through params.body");
    assert_eq!(call.labels, vec!["agent"]);
    assert!(!call.draft);
}

fn issue_3693_transport_env(repo_path: &Path) -> DefaultCliEnv {
    DefaultCliEnv::new_with_client_factory_and_cache_root(
        "akiojin",
        "gwt",
        repo_path.to_path_buf(),
        repo_path.join(".cache"),
        failing_factory(Arc::new(AtomicUsize::new(0))),
    )
}

fn issue_3693_recorded_argv(path: &Path) -> Vec<String> {
    fs::read_to_string(path)
        .expect("read fake gh argument log")
        .lines()
        .map(str::to_string)
        .collect()
}

#[test]
fn issue_4323_pr_view_names_a_confirmed_issue_and_preserves_other_failures() {
    crate::cli::test_support::with_fake_gh("issue-4323", |repo_path| {
        let _home = gwt_core::test_support::ScopedGwtHome::set(repo_path.join("home"));
        let _sandbox = gwt_core::test_support::ScopedEnvOverride::set("GWT_TEST_GH_SANDBOX", "1");
        let mut env = DefaultCliEnv::new("akiojin", "gwt", repo_path.to_path_buf());

        let error = env.fetch_pr(4323).unwrap_err().to_string();
        assert!(error.contains("Issue #4323"), "{error}");
        assert!(error.contains("issue.view"), "{error}");
        assert!(!error.contains("Could not resolve"), "{error}");

        // A PR, failed probe, invalid JSON, or mismatched number is not proof
        // that the requested number is an Issue.
        for number in [4122, 404, 403, 502, 17, 18, 19] {
            let error = env.fetch_pr(number).unwrap_err().to_string();
            assert!(
                error.contains(&format!(
                    "Could not resolve to a PullRequest with the number of {number}"
                )),
                "{error}"
            );
            assert!(!error.contains("issue.view"), "{error}");
        }
    });
}

#[test]
fn issue_4323_successful_pr_view_does_not_probe_the_issue_endpoint() {
    crate::cli::test_support::with_fake_gh("issue-4323", |repo_path| {
        let _home = gwt_core::test_support::ScopedGwtHome::set(repo_path.join("home"));
        let _sandbox = gwt_core::test_support::ScopedEnvOverride::set("GWT_TEST_GH_SANDBOX", "1");
        let log_path = repo_path.join("gh-argv");
        let _log =
            gwt_core::test_support::ScopedEnvOverride::set("GWT_FAKE_GH_ARGV_FILE", &log_path);
        let mut env = DefaultCliEnv::new("akiojin", "gwt", repo_path.to_path_buf());

        assert_eq!(env.fetch_pr(12).unwrap().number, 12);
        let calls = issue_3693_recorded_argv(&log_path);
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert!(calls[0].starts_with("[\"pr\", \"view\""), "{calls:?}");
    });
}

#[test]
fn issue_3693_base_only_edit_reaches_rest_patch_through_default_env() {
    crate::cli::test_support::with_fake_gh("issue-3693-success", |repo_path| {
        let _home = gwt_core::test_support::ScopedGwtHome::set(repo_path.join("home"));
        let _session = gwt_core::test_support::ScopedEnvOverride::unset(GWT_SESSION_ID_ENV);
        let _sandbox = gwt_core::test_support::ScopedEnvOverride::set("GWT_TEST_GH_SANDBOX", "1");
        let log_path = repo_path.join("gh-argv");
        fs::write(&log_path, "").expect("initialize argument log");
        let _log =
            gwt_core::test_support::ScopedEnvOverride::set("GWT_FAKE_GH_ARGV_FILE", &log_path);
        let state_path =
            gwt_core::env::var_os("GWT_FAKE_GH_STATE_FILE").expect("fake PR state path");
        fs::write(&state_path, "main").expect("seed the mistakenly selected base");
        let command =
            crate::cli::parse_pr_args(&["edit", "12", "--base", "develop"].map(str::to_string))
                .expect("a base-only edit is a supported recovery operation");
        let mut env = issue_3693_transport_env(repo_path);

        let result = crate::cli::json_envelope::run_collect_governed(&mut env, command)
            .expect("base edit dispatch");

        assert_eq!(result.exit_code, 0, "{}", result.output);
        assert_eq!(
            fs::read_to_string(&state_path).expect("read recovered PR base"),
            "develop",
            "the existing PR must be retargeted from main to develop"
        );
        let calls = issue_3693_recorded_argv(&log_path);
        assert_eq!(
            calls.first(),
            Some(&format!(
                "{:?}",
                [
                    "api",
                    "--method",
                    "PATCH",
                    "repos/akiojin/gwt/pulls/12",
                    "-f",
                    "base=develop",
                ]
            )),
            "the recovery must send the requested base to GitHub"
        );
        assert!(result.output.contains("#12 [OPEN]"));
        assert!(!calls
            .iter()
            .any(|call| call.starts_with("[\"pr\", \"edit\"")));
    });
}

#[test]
fn issue_3693_close_records_optional_comment_before_rest_close_without_deleting_branch() {
    crate::cli::test_support::with_fake_gh("issue-3693-success", |repo_path| {
        let _home = gwt_core::test_support::ScopedGwtHome::set(repo_path.join("home"));
        let _session = gwt_core::test_support::ScopedEnvOverride::unset(GWT_SESSION_ID_ENV);
        let _sandbox = gwt_core::test_support::ScopedEnvOverride::set("GWT_TEST_GH_SANDBOX", "1");
        let log_path = repo_path.join("gh-argv");
        let _log =
            gwt_core::test_support::ScopedEnvOverride::set("GWT_FAKE_GH_ARGV_FILE", &log_path);
        for comment in [None, Some("Wrong base=main.\nRecreate against develop.")] {
            fs::write(&log_path, "").expect("initialize argument log");
            let state_path =
                gwt_core::env::var_os("GWT_FAKE_GH_STATE_FILE").expect("fake PR state path");
            fs::write(state_path, "open").expect("reset PR state");
            let mut args = vec!["close".to_string(), "12".to_string()];
            if let Some(comment) = comment {
                args.extend(["--comment".to_string(), comment.to_string()]);
            }
            let command = crate::cli::parse_pr_args(&args)
                .expect("close supports an optional closure comment");
            let mut env = issue_3693_transport_env(repo_path);

            let result = crate::cli::json_envelope::run_collect_governed(&mut env, command)
                .expect("close dispatch");

            assert_eq!(result.exit_code, 0, "{}", result.output);
            assert!(result.output.contains("#12 [CLOSED]"), "{}", result.output);
            let calls = issue_3693_recorded_argv(&log_path);
            let mut expected_mutations = Vec::new();
            if let Some(comment) = comment {
                expected_mutations.push(format!(
                    "{:?}",
                    [
                        "pr",
                        "comment",
                        "12",
                        "--repo",
                        "akiojin/gwt",
                        "--body",
                        comment
                    ]
                ));
            }
            expected_mutations.push(format!(
                "{:?}",
                [
                    "api",
                    "--method",
                    "PATCH",
                    "repos/akiojin/gwt/pulls/12",
                    "-f",
                    "state=closed",
                ]
            ));
            assert_eq!(
                &calls[..expected_mutations.len()],
                expected_mutations.as_slice(),
                "record the comment before closing the PR"
            );
            assert!(!calls.iter().any(|call| call.contains("--delete-branch")));
            assert!(!calls
                .iter()
                .any(|call| call.starts_with("[\"pr\", \"close\"")));
        }
    });
}

#[test]
fn issue_3693_recovery_transport_failures_propagate_without_later_mutations() {
    crate::cli::test_support::with_fake_gh("issue-3693-success", |repo_path| {
        let _home = gwt_core::test_support::ScopedGwtHome::set(repo_path.join("home"));
        let _session = gwt_core::test_support::ScopedEnvOverride::unset(GWT_SESSION_ID_ENV);
        let _sandbox = gwt_core::test_support::ScopedEnvOverride::set("GWT_TEST_GH_SANDBOX", "1");
        let log_path = repo_path.join("gh-argv");
        let _log =
            gwt_core::test_support::ScopedEnvOverride::set("GWT_FAKE_GH_ARGV_FILE", &log_path);
        for (mode, args, expected_error) in [
            (
                "issue-3693-edit-failure",
                vec!["edit", "12", "--base", "develop"],
                "base update failed",
            ),
            (
                "issue-3693-comment-failure",
                vec!["close", "12", "--comment", "Wrong base"],
                "closure comment failed",
            ),
            (
                "issue-3693-close-failure",
                vec!["close", "12"],
                "PR close failed",
            ),
        ] {
            fs::write(&log_path, "").expect("initialize argument log");
            let state_path =
                gwt_core::env::var_os("GWT_FAKE_GH_STATE_FILE").expect("fake PR state path");
            fs::write(&state_path, "main").expect("seed the mistakenly selected base");
            let _mode = gwt_core::test_support::ScopedEnvOverride::set("GWT_FAKE_GH_MODE", mode);
            let args: Vec<String> = args.into_iter().map(str::to_string).collect();
            let command = crate::cli::parse_pr_args(&args).expect("parse recovery operation");
            let mut env = issue_3693_transport_env(repo_path);

            let failure = crate::cli::json_envelope::run_collect_governed(&mut env, command)
                .expect_err("a failed GitHub mutation must fail the operation");

            assert!(
                failure.error.to_string().contains(expected_error),
                "unexpected {mode} error: {}",
                failure.error
            );
            let calls = issue_3693_recorded_argv(&log_path);
            assert_eq!(calls.len(), 1, "{mode} must stop after its failed mutation");
            assert_eq!(
                fs::read_to_string(&state_path).expect("read PR state after failed recovery"),
                "main",
                "{mode} must preserve the original PR state"
            );
            if mode == "issue-3693-comment-failure" {
                assert!(calls[0].starts_with("[\"pr\", \"comment\""));
                assert!(!calls[0].contains("state=closed"));
            }
        }
    });
}

#[test]
fn default_cli_env_routes_gh_backed_methods_and_internal_dispatch() {
    with_fake_gh(|repo_path| {
        for args in [
            vec!["init", "-b", "feature/coverage"],
            vec![
                "remote",
                "add",
                "origin",
                "https://github.com/akiojin/gwt.git",
            ],
        ] {
            assert!(gwt_core::process::hidden_command("git")
                .args(args)
                .current_dir(repo_path)
                .status()
                .expect("initialize current PR identity")
                .success());
        }
        let cache_root = repo_path.join(".cache");
        let mut env = DefaultCliEnv::new_with_client_factory_and_cache_root(
            "akiojin",
            "gwt",
            repo_path.to_path_buf(),
            cache_root,
            failing_factory(Arc::new(AtomicUsize::new(0))),
        );

        {
            let log = repo_path.join("completion-pr-argv");
            let _ambient =
                gwt_core::test_support::ScopedEnvOverride::set("GH_REPO", "other/unrelated");
            let _log =
                gwt_core::test_support::ScopedEnvOverride::set("GWT_FAKE_GH_ARGV_FILE", &log);
            let snapshot = env.fetch_completion_pr(12).expect("completion snapshot");
            assert_eq!(snapshot.inventory.number, 12);
            let argv = fs::read_to_string(log).unwrap();
            assert!(
                argv.contains("--repo\ngithub.com/akiojin/gwt"),
                "completion evidence must use the mutation repository: {argv}"
            );
        }

        let linked = env.fetch_linked_prs(IssueNumber(42)).expect("linked prs");
        assert_eq!(linked.len(), 1);
        assert_eq!(linked[0].number, 12);

        let current = env
            .fetch_current_pr()
            .expect("current pr")
            .expect("current pr exists");
        assert_eq!(current.number, 12);

        let created = env
            .create_pr(
                "develop",
                Some("feature/coverage"),
                "Raise coverage",
                "Body",
                &["coverage".to_string()],
                true,
            )
            .expect("create pr");
        assert_eq!(created.number, 12);

        let edited = env
            .edit_pr(
                12,
                None,
                Some("Edited"),
                Some("Updated"),
                &["tested".to_string()],
            )
            .expect("edit pr");
        assert_eq!(edited.number, 12);

        let readied = env.mark_pr_ready(12).expect("mark pr ready");
        assert_eq!(readied.number, 12);

        let drafted = env.convert_pr_to_draft(12).expect("convert pr to draft");
        assert_eq!(drafted.number, 12);

        let fetched = env.fetch_pr(12).expect("fetch pr");
        assert_eq!(fetched.number, 12);

        env.comment_on_pr(12, "done").expect("comment");

        let reviews = env.fetch_pr_reviews(12).expect("reviews");
        assert_eq!(reviews.len(), 1);
        assert_eq!(reviews[0].author, "reviewer");

        let threads = env.fetch_pr_review_threads(12).expect("threads");
        assert_eq!(threads.len(), 1);
        assert_eq!(threads[0].path, "src/lib.rs");

        assert_eq!(
            env.reply_and_resolve_pr_review_threads(12, "done", None)
                .expect("reply and resolve"),
            1
        );

        let checks = env.fetch_pr_checks(12).expect("checks");
        assert_eq!(checks.checks.len(), 1);
        assert_eq!(checks.checks[0].conclusion, "SUCCESS");

        assert_eq!(
            env.fetch_actions_run_log(90).expect("run log").trim(),
            "run log 90"
        );
        assert_eq!(
            env.fetch_actions_job_log(91).expect("job log"),
            "job log 91"
        );

        // Issue #3515: `actions.rerun` reaches gh for both target shapes, and
        // refuses a run id that the current repository does not own.
        assert!(env
            .rerun_actions(crate::cli::ActionsRerunTarget::Run {
                run_id: 90,
                failed_only: true,
            })
            .expect("rerun failed jobs")
            .contains("run 90"));
        assert!(env
            .rerun_actions(crate::cli::ActionsRerunTarget::Job { job_id: 91 })
            .expect("rerun job")
            .contains("job 91"));
        assert!(env
            .rerun_actions(crate::cli::ActionsRerunTarget::Run {
                run_id: 106,
                failed_only: false,
            })
            .expect("a distinct workflow containing @ remains rerunnable")
            .contains("run 106"));
        let refused = env
            .rerun_actions(crate::cli::ActionsRerunTarget::Run {
                run_id: 777,
                failed_only: false,
            })
            .expect_err("a run owned by another repository must be refused");
        assert!(
            refused
                .to_string()
                .contains("run 777 does not belong to akiojin/gwt"),
            "unexpected error: {refused}"
        );

        {
            let log = repo_path.join("refused-rerun-argv");
            let _log =
                gwt_core::test_support::ScopedEnvOverride::set("GWT_FAKE_GH_ARGV_FILE", &log);
            for target in [
                crate::cli::ActionsRerunTarget::Run {
                    run_id: 92,
                    failed_only: false,
                },
                crate::cli::ActionsRerunTarget::Run {
                    run_id: 92,
                    failed_only: true,
                },
                crate::cli::ActionsRerunTarget::Run {
                    run_id: 94,
                    failed_only: false,
                },
                crate::cli::ActionsRerunTarget::Job { job_id: 93 },
                crate::cli::ActionsRerunTarget::Job { job_id: 95 },
                crate::cli::ActionsRerunTarget::Job { job_id: 96 },
                crate::cli::ActionsRerunTarget::Job { job_id: 97 },
                crate::cli::ActionsRerunTarget::Job { job_id: 101 },
                crate::cli::ActionsRerunTarget::Job { job_id: 105 },
            ] {
                let refused = env
                    .rerun_actions(target)
                    .expect_err("fixed or unconfirmed workflow must not be rerun");
                assert!(refused.to_string().contains("actions.rerun"), "{refused}");
            }
            assert!(!fs::read_to_string(log).unwrap().contains("\"POST\""));
        }
        let mut other = DefaultCliEnv::new("other", "project", repo_path.to_path_buf());
        assert!(
            other
                .rerun_actions(crate::cli::ActionsRerunTarget::Run {
                    run_id: 90,
                    failed_only: false
                })
                .is_ok(),
            "the diagnostic filename remains ordinary in another repository"
        );
        {
            let log = repo_path.join("ordinary-job-rerun-argv");
            let _log =
                gwt_core::test_support::ScopedEnvOverride::set("GWT_FAKE_GH_ARGV_FILE", &log);
            assert!(other
                .rerun_actions(crate::cli::ActionsRerunTarget::Job { job_id: 91 })
                .is_ok());
            let calls = fs::read_to_string(log).unwrap();
            assert_eq!(
                calls.lines().count(),
                2,
                "an ordinary job keeps one lookup and one POST"
            );
            assert!(
                !calls.contains("/actions/runs/"),
                "an ordinary job needs no parent lookup"
            );
        }

        let note_path = repo_path.join("note.md");
        fs::write(&note_path, "hello").expect("write note");
        assert_eq!(
            env.read_file(note_path.to_str().expect("utf8 path"))
                .expect("read file"),
            "hello"
        );

        // `DefaultCliEnv` spawns `current_exe()`, which is the Rust test harness in unit tests.
        // Use `--help` so the spawned binary exits successfully regardless of whether it is the
        // real CLI binary or the harness wrapper.
        let output = env
            .run_internal_command(&["gwt".to_string(), "--help".to_string()], "")
            .expect("internal dispatch");
        assert_eq!(output.status, 0);
    });
}

#[test]
fn client_ref_forwards_issue_client_methods_to_the_underlying_fake_client() {
    let client = FakeIssueClient::new();
    client.seed(sample_issue_snapshot(7, &[]));
    let client_ref = ClientRef { inner: &client };

    assert!(matches!(
        client_ref.fetch(IssueNumber(7), None).expect("fetch"),
        gwt_github::client::FetchResult::Updated(_)
    ));
    client_ref
        .patch_body(
            IssueNumber(7),
            "<!-- gwt-spec id=7 version=1 -->\nUpdated body",
        )
        .expect("patch body");
    client_ref
        .patch_title(IssueNumber(7), "Updated title")
        .expect("patch title");
    client_ref
        .patch_comment(gwt_github::client::CommentId(9), "Updated comment")
        .expect("patch comment");
    client_ref
        .create_comment(IssueNumber(7), "Another comment")
        .expect("create comment");

    let created = client_ref
        .create_issue("New issue", "Body", &["bug".to_string()])
        .expect("create issue");
    client_ref
        .set_labels(created.number, &["chore".to_string()])
        .expect("set labels");
    client_ref
        .set_state(created.number, gwt_github::IssueState::Closed, None)
        .expect("set state");

    let specs = client_ref
        .list_spec_issues(&SpecListFilter::default())
        .expect("list spec issues");
    assert_eq!(specs.len(), 1);
    assert_eq!(specs[0].number, IssueNumber(7));

    let call_log = client.call_log();
    for expected in [
        "fetch:#7",
        "patch_body:#7",
        "patch_title:#7",
        "patch_comment:comment:9",
        "create_comment:#7",
        "create_issue:#8",
        "set_labels:#8",
        "set_state:#8",
        "list_spec_issues:*",
    ] {
        assert!(
            call_log.iter().any(|entry| entry == expected),
            "missing forwarded call {expected:?} in {call_log:?}"
        );
    }
}

// Issue #3080: the CLI error prefix must reflect the invoked binary name
// (`gwt` vs `gwtd`), not a hardcoded `"gwt"`. `gwt` and `gwtd` share this
// `dispatch()`, so a hardcoded prefix makes `gwtd` errors read as `gwt ...`,
// which misleads users into thinking the wrong binary was used.

/// Issue #3655 AC-2: the escalation must be raised by the JSON envelope
/// surface itself, not by a helper nobody calls.
///
/// `execution.adopt` with no ambient session is a genuine governance refusal
/// that needs no fixture, so this exercises the real dispatch path end to end
/// rather than the classifier in isolation.
#[test]
fn dispatch_does_not_escalate_a_pm_pane_governance_refusal() {
    let _env_lock = crate::env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _session = gwt_core::test_support::ScopedEnvOverride::unset(GWT_SESSION_ID_ENV);
    let home = tempfile::tempdir().expect("home");
    let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
    let worktree = crate::pm_registry::pm_worktree_path_for_repo_path(&home.path().join("repo"));
    fs::create_dir_all(&worktree).expect("PM worktree");
    let mut env = TestEnv::new(worktree.clone());
    env.stdin = r#"{"schema_version":1,"operation":"execution.adopt","params":{"reason":"crash recovery"}}"#
        .to_string();

    assert_ne!(dispatch(&mut env, &["gwtd".to_string()]), 0);
    assert!(
        gwt_core::coordination::load_open_escalations(&worktree)
            .expect("read the escalation index")
            .is_empty(),
        "a PM refusal must not escalate back to the PM"
    );
}

#[test]
fn dispatch_escalates_a_governance_refusal_to_the_board() {
    let _env_lock = crate::env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _session = gwt_core::test_support::ScopedEnvOverride::unset(GWT_SESSION_ID_ENV);
    let temp = tempfile::tempdir().expect("tempdir");
    let mut env = TestEnv::new(temp.path().to_path_buf());
    env.stdin = r#"{"schema_version":1,"operation":"execution.adopt","params":{"reason":"crash recovery"}}"#
        .to_string();

    let code = dispatch(&mut env, &["gwtd".to_string()]);
    assert_ne!(code, 0, "the operation itself must still report failure");

    let payload: serde_json::Value =
        serde_json::from_slice(&env.stdout).expect("parse governed JSON response");
    assert_eq!(
        payload["refusal"]["reason_code"],
        "execution_recovery_scope_unavailable"
    );
    assert_eq!(payload["refusal"]["recoverability"], "human_required");
    assert_eq!(payload["refusal"]["escalation_kind"], "authority");

    let open = gwt_core::coordination::load_open_escalations(temp.path())
        .expect("read the escalation index");
    assert_eq!(
        open.len(),
        1,
        "a refused governance operation must reach the Board on its own"
    );
    assert!(
        open[0].body.contains("execution.adopt"),
        "the escalation must name the refused operation: {:?}",
        open[0]
    );
    assert!(
        open[0].body.contains("原因: authority"),
        "the typed cause, not display wording, must explain the escalation: {:?}",
        open[0]
    );
}

/// A failure the agent can fix by calling differently must stay quiet, or the
/// PM learns to ignore escalations.
#[test]
fn dispatch_does_not_escalate_an_ordinary_operation_failure() {
    let _env_lock = crate::env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _session = gwt_core::test_support::ScopedEnvOverride::unset(GWT_SESSION_ID_ENV);
    let temp = tempfile::tempdir().expect("tempdir");
    let mut env = TestEnv::new(temp.path().to_path_buf());
    env.stdin =
        r#"{"schema_version":1,"operation":"issue.view","params":{"number":999999}}"#.to_string();

    dispatch(&mut env, &["gwtd".to_string()]);

    assert!(gwt_core::coordination::load_open_escalations(temp.path())
        .expect("read the escalation index")
        .is_empty());
}

fn dispatch_stderr(program: &str) -> String {
    let mut env = TestEnv::new(PathBuf::from("cache-root"));
    let args = vec![program.to_string(), "board".to_string(), "list".to_string()];
    // `board list` fails at parse time (board only has `show`/`post`), so the
    // error path runs without needing a repo or board backend.
    let code = dispatch(&mut env, &args);
    assert_eq!(code, 2, "parse error must exit with code 2");
    String::from_utf8(env.stderr.clone()).expect("stderr is utf8")
}

#[test]
fn dispatch_error_prefix_reflects_gwtd_binary() {
    let stderr = dispatch_stderr("gwtd");
    assert!(
        stderr.starts_with("gwtd board: unknown subcommand: list"),
        "gwtd invocation must use a `gwtd` prefix, got: {stderr:?}"
    );
}

#[test]
fn dispatch_error_prefix_uses_basename_of_full_path() {
    let stderr = dispatch_stderr("/Applications/GWT.app/Contents/MacOS/gwtd");
    assert!(
        stderr.starts_with("gwtd board:"),
        "full-path invocation must derive `gwtd` from the basename, got: {stderr:?}"
    );
}

#[test]
fn dispatch_error_prefix_reflects_gwt_binary() {
    let stderr = dispatch_stderr("gwt");
    assert!(
        stderr.starts_with("gwt board:"),
        "gwt invocation must keep the `gwt` prefix, got: {stderr:?}"
    );
}

// Regression guard for the OTHER changed line: the run-error arm
// (`dispatch()` exit code 1, reached when `run()` returns `Err`). The three
// tests above only drive the parse-error arm (exit code 2), so without this a
// future single-line revert of the run-error arm would silently reintroduce
// #3080 for execution failures. `board post -f <unseeded path>` parses
// successfully then fails reading the missing file before any session/board
// access, so it reaches the run-error arm deterministically and offline.
#[test]
fn dispatch_run_error_prefix_reflects_gwtd_binary() {
    let mut env = TestEnv::new(PathBuf::from("cache-root"));
    let args = vec![
        "gwtd".to_string(),
        "board".to_string(),
        "post".to_string(),
        "--kind".to_string(),
        "note".to_string(),
        "-f".to_string(),
        "/no/such/file".to_string(),
    ];
    let code = dispatch(&mut env, &args);
    assert_eq!(code, 1, "run error must exit with code 1");
    let stderr = String::from_utf8(env.stderr.clone()).expect("stderr is utf8");
    assert!(
        stderr.starts_with("gwtd board:"),
        "run-error arm must also use the invoked binary prefix, got: {stderr:?}"
    );
}

// Lock the `program_name` contract directly (it is module-private but reachable
// via `use super::*`): the `.exe` stripping and the fallback-to-"gwt" branches
// are not reachable through `dispatch()` with real binary names.
#[test]
fn program_name_strips_exe_extension() {
    assert_eq!(program_name(&["gwtd.exe".to_string()]), "gwtd");
    assert_eq!(program_name(&["gwt.exe".to_string()]), "gwt");
}

#[test]
fn program_name_falls_back_to_gwt_for_unusable_args() {
    assert_eq!(program_name(&[]), "gwt");
    assert_eq!(program_name(&[String::new()]), "gwt");
    assert_eq!(program_name(&["/".to_string()]), "gwt");
}

/// Issue #5909: an operation that names another project talks to that
/// project's GitHub repository, never to the caller's.
#[test]
fn a_named_project_owns_the_github_part_of_the_operation() {
    let home = tempfile::tempdir().unwrap();
    let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
    let repository = |remote: Option<&str>| {
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            assert!(gwt_core::process::hidden_command("git")
                .args(args)
                .current_dir(dir.path())
                .output()
                .unwrap()
                .status
                .success());
        };
        git(&["init"]);
        if let Some(remote) = remote {
            git(&["remote", "add", "origin", remote]);
        }
        dir
    };
    let caller = repository(Some("https://github.com/example/caller.git"));
    let other = repository(Some("https://github.com/example/other.git"));
    let local_only = repository(None);
    let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = asked.clone();
    let factory: Arc<IssueClientFactory> = Arc::new(move |owner, repo| {
        seen.lock().unwrap().push(format!("{owner}/{repo}"));
        Err(gwt_github::client::ApiError::Network("fixture".into()))
    });
    let named = |project: &std::path::Path| {
        DefaultCliEnv::new_with_client_factory(
            "example",
            "caller",
            caller.path().to_path_buf(),
            factory.clone(),
        )
        .for_named_project_with_factory(project, factory.clone())
    };
    let ask = |env: &DefaultCliEnv| {
        let error = env.client().list_recent_open_issues().unwrap_err();
        (
            std::mem::take(&mut *asked.lock().unwrap()),
            error.to_string(),
        )
    };
    let subdirectory = caller.path().join("docs");
    fs::create_dir_all(&subdirectory).unwrap();

    for own in [
        caller.path(),
        subdirectory.as_path(),
        std::path::Path::new("docs"),
    ] {
        let env = named(own);
        assert_eq!(ask(&env).0, ["example/caller"], "{}", own.display());
        assert_eq!(
            env.cache_root(),
            crate::issue_cache::issue_cache_root_for_repo_path(caller.path()).unwrap()
        );
    }

    let env = named(other.path());
    assert_eq!(ask(&env).0, ["example/other"]);
    assert_eq!(
        env.client_repository(),
        Some(("example".into(), "other".into()))
    );
    assert_eq!(
        env.cache_root(),
        crate::issue_cache::issue_cache_root_for_repo_path(other.path()).unwrap()
    );
    assert_eq!(env.repo_path(), caller.path(), "the caller does not move");

    // No repository to talk to is an error, not a reason to use the caller's.
    for unusable in [local_only.path(), &caller.path().join("missing/project")] {
        let env = named(unusable);
        let (asked, error) = ask(&env);
        assert!(asked.is_empty(), "{asked:?}");
        assert!(error.contains("no usable GitHub repository"), "{error}");
        assert_eq!(env.client_repository(), None);
    }
}
