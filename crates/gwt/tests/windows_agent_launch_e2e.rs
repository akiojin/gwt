//! SPEC-1921 Phase L1b: credential-free Windows installed-provider launch E2E.
//!
//! CI runs both providers through `GWT_WINDOWS_AGENT_PROVIDER`. The loopback
//! registry installs a fixture CLI before launch; every launch then probes and
//! dispatches the installed direct command without package-runner activity.
//!
//! Positive evidence is deliberately compositional: the 32-case matrix drives
//! the exact shared launch boundary, the source contract proves every reachable
//! app route converges on that boundary without a process bypass, and the public
//! WebSocket fixture drives a real Board route through gwt/gwtd, ConPTY, and an
//! authenticated SessionStart. A route label by itself is never treated as
//! proof that the public route executed.

#![cfg(windows)]

#[path = "windows_shell_observer.rs"]
mod shell_observer;

#[path = "support/installed_provider_fixture.rs"]
mod installed_provider_fixture;

use std::{
    io::Read,
    path::{Path, PathBuf},
    sync::mpsc,
    time::{Duration, Instant},
};

use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use gwt_agent::{prepare_agent_launch, AgentId, AgentLaunchBuilder, Session, SessionMode};
use gwt_core::test_support::{
    summarize_pty_output_for_diagnostics, WindowsNpmRegistryFixture, WindowsRealGwtFixture,
};
use gwt_terminal::{
    pty::{PtyHandle, SpawnConfig},
    TerminalError,
};

const PROVIDER_ENV: &str = "GWT_WINDOWS_AGENT_PROVIDER";
const CREDENTIAL_FREE_ENV: &str = "GWT_WINDOWS_AGENT_E2E_CREDENTIAL_FREE";
const TEST_FIXTURE_INSTALL_TIMEOUT: Duration = Duration::from_secs(180);
// Keep the saturated-runner marker budget and report observed latency.
const TEST_AGENT_READY_TIMEOUT: Duration = Duration::from_secs(180);
// The direct provider process must exit after its readiness marker.
const TEST_PROVIDER_EXIT_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the public GUI route may stay silent. It only ends a hang, so it is
/// far longer than a loaded runner needs.
const PUBLIC_ROUTE_HANG_GUARD: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Provider {
    Codex,
    Claude,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RouteMode {
    Fresh,
    Resume,
    Continue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RouteCase {
    id: &'static str,
    mode: RouteMode,
}

const ROUTE_CASES: [RouteCase; 32] = [
    route("wizard.branch.configure", RouteMode::Fresh),
    route("wizard.work.configure", RouteMode::Fresh),
    route("wizard.intake.configure", RouteMode::Fresh),
    route("wizard.agent-kanban.configure", RouteMode::Fresh),
    route("wizard.knowledge.issue.configure", RouteMode::Fresh),
    route("wizard.knowledge.spec-selected.configure", RouteMode::Fresh),
    route("wizard.start-method.last-settings", RouteMode::Fresh),
    route(
        "wizard.start-method.continue-last.exact",
        RouteMode::Continue,
    ),
    route(
        "wizard.start-method.continue-last.latest",
        RouteMode::Continue,
    ),
    route("wizard.start-method.native-picker", RouteMode::Resume),
    route("monitor.manual.launch-now", RouteMode::Fresh),
    route("monitor.manual.quick-register-launch", RouteMode::Fresh),
    route("monitor.autonomous.implementation-fresh", RouteMode::Fresh),
    route("monitor.autonomous.review-fresh", RouteMode::Fresh),
    route(
        "monitor.autonomous.existing-resume.persisted",
        RouteMode::Resume,
    ),
    route("workspace-agent-resume.linked-exact", RouteMode::Resume),
    route("workspace-agent-resume.linked-handoff", RouteMode::Resume),
    route("workspace-agent-resume.legacy-exact", RouteMode::Resume),
    route("workspace-agent-resume.legacy-picker", RouteMode::Resume),
    route("branch-latest-resume.persisted-resume", RouteMode::Resume),
    route("board-origin-resume.persisted-resume", RouteMode::Resume),
    route("continue-work.continued-conversation", RouteMode::Continue),
    route("continue-work.started-with-handoff", RouteMode::Fresh),
    route("restore.startup-auto-resume", RouteMode::Resume),
    route("restore.open-project.exact", RouteMode::Resume),
    route("restore.open-project.fresh-fallback", RouteMode::Fresh),
    route("restore.reopen-recent.exact", RouteMode::Resume),
    route("restore.reopen-recent.fresh-fallback", RouteMode::Fresh),
    route("restore.restart-stopped.exact", RouteMode::Resume),
    route("restore.restart-stopped.fresh-fallback", RouteMode::Fresh),
    route("restore.restart-error.exact", RouteMode::Resume),
    route("restore.restart-error.fresh-fallback", RouteMode::Fresh),
];

const fn route(id: &'static str, mode: RouteMode) -> RouteCase {
    RouteCase { id, mode }
}

impl Provider {
    fn from_env() -> Self {
        match required_env(PROVIDER_ENV).as_str() {
            "codex" => Self::Codex,
            "claude" => Self::Claude,
            value => panic!("{PROVIDER_ENV} must be codex or claude, got {value:?}"),
        }
    }

    fn agent_id(self) -> AgentId {
        match self {
            Self::Codex => AgentId::Codex,
            Self::Claude => AgentId::ClaudeCode,
        }
    }

    fn package(self) -> &'static str {
        match self {
            Self::Codex => "@openai/codex",
            Self::Claude => "@anthropic-ai/claude-code",
        }
    }
}

fn required_env(key: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| panic!("{key} must be set for an explicit CI shard"))
}

#[test]
#[ignore = "installs a fixture CLI from a loopback registry, then runs direct Windows launches"]
fn windows_official_provider_launch_uses_installed_direct_runner() {
    init_test_tracing();
    assert_eq!(
        required_env(CREDENTIAL_FREE_ENV),
        "1",
        "the Windows launch E2E must run in credential-free mode"
    );
    let provider = Provider::from_env();
    let temp = tempfile::tempdir().expect("Phase 75 E2E tempdir");
    let fixture = WindowsNpmRegistryFixture::create(temp.path())
        .expect("create loopback npm registry fixture");
    let worktree = temp.path().join("作業ツリー with spaces");
    std::fs::create_dir_all(&worktree).expect("create E2E worktree");
    let git_init = gwt_core::process::hidden_command("git")
        .args(["init", "--quiet"])
        .current_dir(&worktree)
        .output()
        .expect("initialize E2E Git worktree");
    assert!(
        git_init.status.success(),
        "initialize E2E Git worktree: {}",
        String::from_utf8_lossy(&git_init.stderr)
    );
    let sessions_dir = fixture.profile.join(".gwt").join("sessions");
    std::fs::create_dir_all(&sessions_dir).expect("create isolated Session directory");
    let _hook_bin =
        gwt_core::test_support::ScopedEnvOverride::set("GWT_HOOK_BIN", env!("CARGO_BIN_EXE_gwtd"));
    let installed_bin = install_fixture_provider(&fixture, provider);
    let launch_env = launch_env_with_real_gwtd(&fixture, &installed_bin);
    let registry_requests_after_install = fixture.requests().len();
    assert_canonical_route_manifest();
    let public_route_only = std::env::var_os("GWT_WINDOWS_AGENT_E2E_PUBLIC_ROUTE_ONLY")
        .is_some_and(|value| value == "1");

    let mut executed_route_count = 0;
    if !public_route_only {
        for route in ROUTE_CASES {
            run_shared_launch_boundary_case(
                route,
                provider,
                &fixture,
                &launch_env,
                &worktree,
                &sessions_dir,
                temp.path(),
            );
            executed_route_count += 1;
        }
        assert_eq!(
            executed_route_count,
            ROUTE_CASES.len(),
            "every advertised route must execute the shared launch boundary"
        );
    }

    // Issue #5102 AC-2: independent launches on the same tree must retain the
    // exact persisted identity assertion on every run, not pass by retrying.
    for repetition in 1..=3 {
        eprintln!("public Board installed identity {provider:?} repetition {repetition}/3");
        assert_public_ws_agent_route_boundary(
            &temp.path().join(format!("public-repeat-{repetition}")),
            provider,
            &fixture,
            &launch_env,
        );
    }

    assert_eq!(
        fixture.requests().len(),
        registry_requests_after_install,
        "installed launches must not access the registry"
    );
    let requests = fixture.requests();
    assert!(!requests.is_empty(), "npm must use the loopback registry");
    assert!(
        requests.iter().all(|request| {
            !request.headers.contains_key("authorization")
                && !request.headers.contains_key("proxy-authorization")
        }),
        "loopback npm requests must not carry ambient credentials: {requests:?}"
    );
    assert!(
        requests.iter().any(|request| {
            let path = request.path.to_ascii_lowercase();
            path.contains("%2f") || path.contains(provider.package())
        }),
        "registry log must contain official-package packument access: {requests:?}"
    );
    assert!(
        requests
            .iter()
            .any(|request| request.path.ends_with(".tgz")),
        "registry log must contain a package tarball access: {requests:?}"
    );
    assert!(
        !fixture.bunx_marker.exists(),
        "the bunx tripwire fired during the route matrix"
    );
}

fn assert_public_ws_agent_route_boundary(
    temp_root: &Path,
    provider: Provider,
    npm_fixture: &WindowsNpmRegistryFixture,
    launch_env: &std::collections::HashMap<String, String>,
) {
    let (fixture, expectation) =
        prepare_public_ws_agent_route(temp_root, provider, npm_fixture, launch_env);
    let fixture = RestoreApp::new(fixture);
    let socket = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("Phase 75 Tokio runtime")
        .block_on(assert_public_ws_conpty_boundary_async(expectation))
        .unwrap_or_else(|error| {
            panic!(
                "real gwt public /ws -> ConPTY boundary failed: {error}\ngwt stderr:\n{}",
                fixture.stderr()
            )
        });
    drop(socket);
    let owned_pid = fixture.pid();
    drop(fixture);
    // A terminated Windows process object can remain in a Toolhelp snapshot
    // while another handle is open. Probe its exit signal, not PID membership.
    assert!(
        !gwt::process::is_host_process_alive(owned_pid),
        "WindowsRealGwtFixture leaked its owned gwt process {owned_pid}"
    );
}

// Keep the public launch setup shared with the startup-restore regression.
// The source is only the Board origin; the runtime under test must be created
// and saved by the production public route, never a hand-written live Session.
fn prepare_public_ws_agent_route(
    temp_root: &Path,
    provider: Provider,
    npm_fixture: &WindowsNpmRegistryFixture,
    launch_env: &std::collections::HashMap<String, String>,
) -> (WindowsRealGwtFixture, PublicRouteExpectation) {
    let workspace = temp_root.join("public ws 作業ツリー");
    let home = temp_root.join("public ws browser profile");
    let seed = temp_root.join("public ws source");
    std::fs::create_dir_all(&seed).expect("create public WS source repository");
    std::fs::create_dir_all(&home).expect("create isolated public WS profile");
    for args in [
        vec![
            "init".to_string(),
            "--quiet".into(),
            "-b".into(),
            "main".into(),
        ],
        vec![
            "-c".into(),
            "user.name=gwt fixture".into(),
            "-c".into(),
            "user.email=gwt@example.invalid".into(),
            "commit".into(),
            "--allow-empty".into(),
            "-qm".into(),
            "native public route fixture".into(),
        ],
        vec![
            "remote".into(),
            "add".into(),
            "origin".into(),
            format!(
                "https://github.com/fixture/native-startup-{}.git",
                uuid::Uuid::new_v4()
            ),
        ],
    ] {
        let mut git = gwt_core::process::hidden_command("git");
        gwt_core::process::scrub_git_env(&mut git);
        let output = git
            .args(args)
            .current_dir(&seed)
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .output()
            .expect("prepare public WS source repository");
        assert!(
            output.status.success(),
            "prepare public WS source repository: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    // A Normal repository must first accept migration in the product UI.
    // Match the headed fixture's already admitted, actual linked worktree.
    let mut git = gwt_core::process::hidden_command("git");
    gwt_core::process::scrub_git_env(&mut git);
    let linked = git
        .args(["worktree", "add", "--quiet", "-b", "master"])
        .arg(&workspace)
        .arg("main")
        .current_dir(&seed)
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .output()
        .expect("create public WS linked worktree");
    assert!(
        linked.status.success(),
        "create public WS linked worktree: {}",
        String::from_utf8_lossy(&linked.stderr)
    );
    assert!(workspace.join(".git").is_file());
    let scope = gwt_core::daemon::RuntimeScope::from_project_root(
        &workspace,
        gwt_core::daemon::RuntimeTarget::Host,
    )
    .expect("public WS canonical project scope");
    let preferences = home
        .join(".gwt/projects")
        .join(scope.repo_hash)
        .join("project-state");
    std::fs::create_dir_all(&preferences).expect("create isolated public WS project preferences");
    // Seed the machine policy before the first project opens. The native
    // tree acceptance owns exactly one agent pane per app.
    gwt::pm_registry::save_pm_prefs(
        &preferences.join("agents.json"),
        &gwt::pm_registry::PmPrefs {
            settings: gwt::pm_registry::PmSettings {
                auto_start: false,
                ..Default::default()
            },
            ..Default::default()
        },
    )
    .expect("disable automatic PM launch in the isolated public WS profile");
    let sessions_dir = home.join(".gwt").join("sessions");
    std::fs::create_dir_all(&sessions_dir).expect("create public WS sessions directory");
    std::fs::copy(&npm_fixture.npmrc, home.join(".npmrc"))
        .expect("install isolated loopback npmrc for the real gwt route");
    let provider_session_id = format!("phase75-public-{}-installed", provider.agent_id().command());
    let mut source = Session::new(&workspace, "master", provider.agent_id());
    if source.agent_id == AgentId::ClaudeCode {
        // Resume the fixture's own default account. Production must refuse
        // a Board origin without a recorded Claude account (#8552).
        let claude = home.join(".claude");
        std::fs::create_dir_all(&claude).unwrap();
        std::fs::write(
            claude.join(".credentials.json"),
            r#"{"claudeAiOauth":{"accessToken":"fixture"}}"#,
        )
        .unwrap();
        // The resumed conversation must belong to the signed-in owner (#8574).
        std::fs::write(
            home.join(".claude.json"),
            r#"{"oauthAccount":{"accountUuid":"fixture-account"}}"#,
        )
        .unwrap();
        source.execution_account = Some(gwt_agent::ExecutionAccount {
            account_id: "claude".into(),
            env_key: "CLAUDE_CONFIG_DIR".into(),
            credential_home: None,
            owner_identity: gwt_core::usage::claude::read_profile_account_identity(&claude),
        });
    }
    source.agent_session_id = Some(format!("source-{provider_session_id}"));
    source.tool_version = Some(npm_fixture.exact_version.clone());
    source
        .save(&sessions_dir)
        .expect("persist public WS Board origin Session");
    let capture = temp_root.join("public ws agent receipt.json");
    let mut public_env = launch_env.clone();
    public_env.insert(
        "GWT_PHASE75_CAPTURE".to_string(),
        capture.to_string_lossy().into_owned(),
    );
    public_env.insert(
        "GWT_PHASE75_PROVIDER_SESSION_ID".to_string(),
        provider_session_id.clone(),
    );
    public_env
        .entry("GWT_PHASE75_HOLD_OPEN_MS".to_string())
        .or_insert_with(|| "30000".to_string());
    let fixture = WindowsRealGwtFixture::start(
        &temp_root.join("real gwt fixture"),
        Path::new(env!("CARGO_BIN_EXE_gwt")),
        &home,
        &workspace,
        &public_env,
    )
    .expect("start isolated real gwt.exe");
    let expectation = PublicRouteExpectation {
        ws_url: fixture.public_ws_url(),
        workspace: fixture.workspace.to_string_lossy().into_owned(),
        origin_session_id: source.id,
        capture,
        provider,
        observed_version: npm_fixture.exact_version.clone(),
        provider_session_id,
        sessions_dir,
    };
    (fixture, expectation)
}

/// Issue #4644: since #4537 the bootstrap `/ws` connection is Hub-only. It
/// answers `frontend_ready` with the lightweight `hub_state` catalog (the
/// browser's `receiveHubState`); project `workspace_state` is sent only on a
/// connection bound to a project key.
#[derive(Debug, PartialEq, Eq)]
enum HubBootstrapReply {
    Synced,
    Pending,
}

fn classify_hub_bootstrap_reply(kind: &str) -> Result<HubBootstrapReply, String> {
    match kind {
        "hub_state" => Ok(HubBootstrapReply::Synced),
        "workspace_state" => Err(
            "Hub bootstrap connection received project-scoped workspace_state; \
             the Hub contract (#4537) syncs with hub_state only"
                .to_string(),
        ),
        _ => Ok(HubBootstrapReply::Pending),
    }
}

fn hub_project_keys(hub_state: &serde_json::Value) -> Vec<String> {
    hub_state["hub"]["projects"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|project| project["project_key"].as_str().map(str::to_owned))
        .collect()
}

#[test]
fn hub_bootstrap_reply_names_the_scope_violation_instead_of_timing_out() {
    assert_eq!(
        classify_hub_bootstrap_reply("hub_state"),
        Ok(HubBootstrapReply::Synced)
    );
    for pending in ["runtime_health", "provider_usage", "update_state"] {
        assert_eq!(
            classify_hub_bootstrap_reply(pending),
            Ok(HubBootstrapReply::Pending)
        );
    }
    let error = classify_hub_bootstrap_reply("workspace_state").unwrap_err();
    assert!(error.contains("hub_state"), "{error}");
    assert_eq!(
        hub_project_keys(&serde_json::json!({
            "kind": "hub_state",
            "hub": {"projects": [{"project_key": "0123456789abcdef"}]},
        })),
        vec!["0123456789abcdef".to_string()]
    );
}

struct PublicRouteExpectation {
    ws_url: String,
    workspace: String,
    origin_session_id: String,
    capture: PathBuf,
    provider: Provider,
    observed_version: String,
    provider_session_id: String,
    sessions_dir: PathBuf,
}

async fn assert_public_ws_conpty_boundary_async(
    expectation: PublicRouteExpectation,
) -> Result<RestoreSocket, String> {
    let PublicRouteExpectation {
        ws_url,
        workspace,
        origin_session_id,
        capture,
        provider,
        observed_version,
        provider_session_id,
        sessions_dir,
    } = expectation;
    let (mut socket, _) = tokio_tungstenite::connect_async(&ws_url)
        .await
        .map_err(|error| format!("connect {ws_url}: {error}"))?;
    // The URL handoff is written immediately before tao enters `run()`. A
    // browser can therefore connect during that narrow startup seam. Re-send
    // the idempotent readiness handshake until the event loop proves it is
    // consuming frontend events instead of racing one pre-run send.
    // test-hygiene: allow-wall-clock-deadline Hang guard only: the observed websocket event decides.
    let handshake_deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    let mut observed_kinds = Vec::new();
    let mut known_project_keys = None;
    // test-hygiene: allow-wall-clock-deadline Hang guard only: the observed websocket event decides.
    while known_project_keys.is_none() && tokio::time::Instant::now() < handshake_deadline {
        socket
            .send(tokio_tungstenite::tungstenite::Message::Text(
                r#"{"kind":"frontend_ready"}"#.into(),
            ))
            .await
            .map_err(|error| format!("send frontend_ready: {error}"))?;
        let attempt_deadline = std::cmp::min(
            // test-hygiene: allow-wall-clock-deadline Hang guard only: the observed websocket event decides.
            tokio::time::Instant::now() + Duration::from_millis(500),
            handshake_deadline,
        );
        // test-hygiene: allow-wall-clock-deadline Hang guard only: the observed websocket event decides.
        while tokio::time::Instant::now() < attempt_deadline {
            let remaining = attempt_deadline.saturating_duration_since(tokio::time::Instant::now());
            // test-hygiene: allow-wall-clock-deadline The websocket event decides; the deadline ends a hang.
            let Ok(message) = tokio::time::timeout(remaining, socket.next()).await else {
                break;
            };
            let message = message
                .ok_or_else(|| "public websocket closed during frontend handshake".to_string())?
                .map_err(|error| format!("read frontend handshake: {error}"))?;
            let Some(payload) = message.to_text().ok() else {
                continue;
            };
            let Ok(value) = serde_json::from_str::<serde_json::Value>(payload) else {
                continue;
            };
            if let Some(kind) = value["kind"].as_str() {
                observed_kinds.push(kind.to_string());
                if classify_hub_bootstrap_reply(kind)? == HubBootstrapReply::Synced {
                    known_project_keys = Some(hub_project_keys(&value));
                    break;
                }
            }
        }
    }
    let Some(known_project_keys) = known_project_keys else {
        return Err(format!(
            "Hub bootstrap connection never answered frontend_ready with hub_state; \
             observed={observed_kinds:?}"
        ));
    };
    socket
        .send(tokio_tungstenite::tungstenite::Message::Text(
            serde_json::json!({
                "kind": "reopen_recent_project",
                "path": workspace,
            })
            .to_string()
            .into(),
        ))
        .await
        .map_err(|error| format!("send reopen_recent_project: {error}"))?;
    // test-hygiene: allow-wall-clock-deadline Hang guard only: the observed websocket event decides.
    let project_deadline = tokio::time::Instant::now() + PUBLIC_ROUTE_HANG_GUARD;
    let canonical_workspace = std::fs::canonicalize(&workspace)
        .map_err(|error| format!("canonicalize public workspace: {error}"))?;
    let mut project_key = None;
    let mut project_event_kinds = Vec::new();
    // test-hygiene: allow-wall-clock-deadline Hang guard only: the observed websocket event decides.
    while project_key.is_none() && tokio::time::Instant::now() < project_deadline {
        let remaining = project_deadline.saturating_duration_since(tokio::time::Instant::now());
        // test-hygiene: allow-wall-clock-deadline The websocket event decides; the deadline ends a hang.
        let message = tokio::time::timeout(remaining, socket.next())
            .await
            .map_err(|_| {
                format!(
                    "timed out waiting for the opened project in hub_state; observed={project_event_kinds:?}"
                )
            })?
            .ok_or_else(|| "public websocket closed before project open".to_string())?
            .map_err(|error| format!("read project hub_state: {error}"))?;
        let Some(payload) = message.to_text().ok() else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(payload) else {
            continue;
        };
        let Some(kind) = value["kind"].as_str() else {
            continue;
        };
        project_event_kinds.push(kind.to_string());
        if kind == "project_open_error" {
            return Err(format!("reopen_recent_project failed: {value}"));
        }
        if classify_hub_bootstrap_reply(kind)? == HubBootstrapReply::Synced {
            project_key = hub_project_keys(&value)
                .into_iter()
                .find(|key| !known_project_keys.contains(key));
        }
    }
    let project_key =
        project_key.ok_or_else(|| "project tab key was not materialized".to_string())?;
    // Match the browser: the bootstrap connection is Hub-only; project
    // mutations require a new connection bound to the materialized key.
    socket
        .close(None)
        .await
        .map_err(|error| format!("close Hub websocket: {error}"))?;
    let mut project_ws_url = reqwest::Url::parse(&ws_url)
        .map_err(|error| format!("parse public websocket URL: {error}"))?;
    project_ws_url
        .query_pairs_mut()
        .append_pair("repo_hash", &project_key);
    let (mut socket, _) = tokio_tungstenite::connect_async(project_ws_url.as_str())
        .await
        .map_err(|error| format!("connect project websocket: {error}"))?;
    socket
        .send(tokio_tungstenite::tungstenite::Message::Text(
            r#"{"kind":"frontend_ready"}"#.into(),
        ))
        .await
        .map_err(|error| format!("send project frontend_ready: {error}"))?;
    // test-hygiene: allow-wall-clock-deadline Hang guard only: the observed websocket event decides.
    let board_deadline = tokio::time::Instant::now() + PUBLIC_ROUTE_HANG_GUARD;
    synchronize_public_project_view(
        &mut socket,
        &project_key,
        &canonical_workspace,
        board_deadline,
    )
    .await?;

    socket
        .send(tokio_tungstenite::tungstenite::Message::Text(
            r#"{"kind":"create_window","preset":"board","bounds":{"x":0,"y":0,"width":1000,"height":700}}"#.into(),
        ))
        .await
        .map_err(|error| format!("send create Board window: {error}"))?;
    let mut board_id = None;
    // test-hygiene: allow-wall-clock-deadline Hang guard only: the observed websocket event decides.
    while board_id.is_none() && tokio::time::Instant::now() < board_deadline {
        let remaining = board_deadline.saturating_duration_since(tokio::time::Instant::now());
        // test-hygiene: allow-wall-clock-deadline The websocket event decides; the deadline ends a hang.
        let message = tokio::time::timeout(remaining, socket.next())
            .await
            .map_err(|_| "timed out waiting for Board workspace_state".to_string())?
            .ok_or_else(|| "public websocket closed before Board creation".to_string())?
            .map_err(|error| format!("read Board workspace_state: {error}"))?;
        let Some(payload) = message.to_text().ok() else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(payload) else {
            continue;
        };
        if value["kind"] != "workspace_state" {
            continue;
        }
        let tab = &value["workspace"]["tabs"][0];
        let tab_root = tab["project_root"]
            .as_str()
            .and_then(|path| std::fs::canonicalize(Path::new(path)).ok());
        if tab["project_key"].as_str() != Some(project_key.as_str())
            || tab_root.as_deref() != Some(canonical_workspace.as_path())
        {
            return Err(format!(
                "project connection {project_key} served another project: {}",
                value["workspace"]["tabs"]
            ));
        }
        board_id = value["workspace"]["tabs"]
            .as_array()
            .and_then(|tabs| {
                tabs.iter()
                    .filter_map(|tab| tab["workspace"]["windows"].as_array())
                    .flat_map(|windows| windows.iter())
                    .find(|window| window["preset"] == "board")
                    .and_then(|window| window["id"].as_str())
            })
            .map(str::to_string);
    }
    let board_id = board_id.ok_or_else(|| "Board window was not materialized".to_string())?;
    socket
        .send(tokio_tungstenite::tungstenite::Message::Text(
            serde_json::json!({
                "kind": "open_board_origin_agent",
                "id": board_id.clone(),
                "origin_session_id": origin_session_id,
                "bounds": null,
            })
            .to_string()
            .into(),
        ))
        .await
        .map_err(|error| format!("send open_board_origin_agent: {error}"))?;

    // test-hygiene: allow-wall-clock-deadline Hang guard only: the observed websocket event decides.
    let agent_deadline = tokio::time::Instant::now() + Duration::from_secs(180);
    let mut route_events = Vec::new();
    let mut route_diagnostics = Vec::new();
    // test-hygiene: allow-wall-clock-deadline Hang guard only: the observed websocket event decides.
    while !capture.is_file() && tokio::time::Instant::now() < agent_deadline {
        let attempt_deadline = std::cmp::min(
            // test-hygiene: allow-wall-clock-deadline Hang guard only: the observed websocket event decides.
            tokio::time::Instant::now() + Duration::from_millis(250),
            agent_deadline,
        );
        let remaining = attempt_deadline.saturating_duration_since(tokio::time::Instant::now());
        // test-hygiene: allow-wall-clock-deadline The websocket event decides; the deadline ends a hang.
        match tokio::time::timeout(remaining, socket.next()).await {
            Ok(Some(Ok(message))) => {
                if let Ok(payload) = message.to_text() {
                    if let Ok(value) = serde_json::from_str::<serde_json::Value>(payload) {
                        if let Some(kind) = value["kind"].as_str() {
                            route_events.push(kind.to_string());
                            if matches!(
                                kind,
                                "launch_progress" | "terminal_status" | "window_state"
                            ) {
                                route_diagnostics.push(value.to_string());
                            } else if matches!(kind, "terminal_output" | "terminal_snapshot") {
                                if let Some(encoded) = value["data_base64"].as_str() {
                                    if let Ok(bytes) =
                                        base64::engine::general_purpose::STANDARD.decode(encoded)
                                    {
                                        if bytes.windows(4).any(|window| window == b"\x1b[6n") {
                                            return Err("owner-handled agent cursor query leaked to the public stream".into());
                                        }
                                        route_diagnostics
                                            .push(String::from_utf8_lossy(&bytes).into_owned());
                                    }
                                }
                            }
                        }
                        if value["kind"] == "launch_error" || value["kind"] == "board_error" {
                            return Err(format!(
                                "public Board route failed before authenticated SessionStart: {value}"
                            ));
                        }
                        if value["kind"] == "terminal_status" && value["status"] == "error" {
                            return Err(format!(
                                "public Board route entered Error before authenticated SessionStart: {value}; diagnostics={route_diagnostics:?}"
                            ));
                        }
                    }
                }
            }
            Ok(Some(Err(error))) => {
                return Err(format!("read public Board route event: {error}"));
            }
            Ok(None) => {
                return Err("public websocket closed during Board route launch".to_string());
            }
            Err(_) => {}
        }
    }
    if !capture.is_file() {
        return Err(format!(
            "timed out waiting for public Board route provider receipt; observed={route_events:?}; diagnostics={route_diagnostics:?}"
        ));
    }
    let receipt: serde_json::Value = serde_json::from_slice(
        &std::fs::read(&capture)
            .map_err(|error| format!("read public Board route receipt: {error}"))?,
    )
    .map_err(|error| format!("parse public Board route receipt: {error}"))?;
    if receipt["package"] != provider.package()
        || receipt["version"] != observed_version
        || receipt["provider_session_id"] != provider_session_id
        || receipt["hook_status"].as_i64() != Some(0)
        || receipt["hook_forward_token_present"].as_bool() != Some(true)
        || receipt["tty"].as_bool() != Some(true)
    {
        return Err(format!(
            "public Board route receipt did not prove installed authenticated ConPTY launch: {receipt}"
        ));
    }
    let launched_session_id = receipt["gwt_session_id"]
        .as_str()
        .ok_or_else(|| format!("public Board route receipt omitted gwt Session id: {receipt}"))?;
    let persisted = Session::load(&sessions_dir.join(format!("{launched_session_id}.toml")))
        .map_err(|error| format!("load public Board route Session: {error}"))?;
    if persisted.agent_session_id.as_deref() != Some(provider_session_id.as_str())
        || persisted.tool_version.as_deref() != Some(observed_version.as_str())
        || persisted.tool_runtime_provenance.is_some()
        || receipt["npm_exec_identity"] != serde_json::Value::Null
    {
        return Err(format!(
            "public Board route Session did not commit authenticated installed identity: {persisted:?}; receipt={receipt}"
        ));
    }
    let capture_before_focus = std::fs::read(&capture)
        .map_err(|error| format!("snapshot public Board route receipt: {error}"))?;
    let session_count_before_focus = std::fs::read_dir(&sessions_dir)
        .map_err(|error| format!("list Sessions before live focus: {error}"))?
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .path()
                .extension()
                .is_some_and(|extension| extension == "toml")
        })
        .count();
    socket
        .send(tokio_tungstenite::tungstenite::Message::Text(
            serde_json::json!({
                "kind": "open_board_origin_agent",
                "id": board_id,
                "origin_session_id": launched_session_id,
                "bounds": null,
            })
            .to_string()
            .into(),
        ))
        .await
        .map_err(|error| format!("send live Board origin focus: {error}"))?;
    tokio::time::sleep(Duration::from_millis(750)).await;
    let session_count_after_focus = std::fs::read_dir(&sessions_dir)
        .map_err(|error| format!("list Sessions after live focus: {error}"))?
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .path()
                .extension()
                .is_some_and(|extension| extension == "toml")
        })
        .count();
    if session_count_after_focus != session_count_before_focus
        || std::fs::read(&capture)
            .map_err(|error| format!("read receipt after live focus: {error}"))?
            != capture_before_focus
    {
        return Err(
            "live Board origin focus unexpectedly spawned or resolved another provider".to_string(),
        );
    }

    socket
        .send(tokio_tungstenite::tungstenite::Message::Text(
            r#"{"kind":"create_window","preset":"shell","bounds":{"x":0,"y":0,"width":1000,"height":700}}"#.into(),
        ))
        .await
        .map_err(|error| format!("send create_window: {error}"))?;

    // test-hygiene: allow-wall-clock-deadline Hang guard only: the observed websocket event decides.
    let deadline = tokio::time::Instant::now() + PUBLIC_ROUTE_HANG_GUARD;
    let mut shell_id = None;
    let mut early_shell_events = std::collections::VecDeque::new();
    // test-hygiene: allow-wall-clock-deadline Hang guard only: the observed websocket event decides.
    while shell_id.is_none() && tokio::time::Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        // test-hygiene: allow-wall-clock-deadline The websocket event decides; the deadline ends a hang.
        let message = tokio::time::timeout(remaining, socket.next())
            .await
            .map_err(|_| "timed out waiting for shell workspace_state".to_string())?
            .ok_or_else(|| "public websocket closed before shell creation".to_string())?
            .map_err(|error| format!("read workspace_state: {error}"))?;
        let Some(payload) = message.to_text().ok() else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(payload) else {
            continue;
        };
        if value["kind"] != "workspace_state" {
            // The owner can publish startup output before the GUI's window
            // projection. Retain those frames until its exact id is known.
            early_shell_events.push_back(value);
            continue;
        }
        shell_id = value["workspace"]["tabs"]
            .as_array()
            .and_then(|tabs| {
                tabs.iter()
                    .filter_map(|tab| tab["workspace"]["windows"].as_array())
                    .flat_map(|windows| windows.iter())
                    .find(|window| window["preset"] == "shell")
                    .and_then(|window| window["id"].as_str())
            })
            .map(str::to_string);
    }
    let shell_id = shell_id.ok_or_else(|| "shell window was not materialized".to_string())?;
    let marker = "PHASE75-PUBLIC-WS-CONPTY";
    // test-hygiene: allow-wall-clock-deadline Hang guard only: the observed websocket event decides.
    let deadline = tokio::time::Instant::now() + PUBLIC_ROUTE_HANG_GUARD;
    let mut decoded_output = String::new();
    let mut command_sent = false;
    let mut remote_snapshot_seen = false;
    let mut child_ready = false;
    let mut shell_screen = vt100::Parser::new(32, 120, 0);
    let mut shell_events = Vec::new();
    // test-hygiene: allow-wall-clock-deadline Hang guard only: the observed websocket event decides.
    while tokio::time::Instant::now() < deadline {
        let value = if let Some(value) = early_shell_events.pop_front() {
            value
        } else {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            // test-hygiene: allow-wall-clock-deadline The websocket event decides; the deadline ends a hang.
            let message = tokio::time::timeout(remaining, socket.next())
                .await
                .map_err(|_| format!("timed out waiting for Shell marker; shell={shell_id}, remote_snapshot={remote_snapshot_seen}, child_ready={child_ready}, command_sent={command_sent}, events={shell_events:?}; output={decoded_output:?}"))?
                .ok_or_else(|| "public websocket closed before terminal output".to_string())?
                .map_err(|error| format!("read terminal output: {error}"))?;
            let Some(payload) = message.to_text().ok() else {
                continue;
            };
            let Ok(value) = serde_json::from_str::<serde_json::Value>(payload) else {
                continue;
            };
            value
        };
        if value["id"].as_str() == Some(shell_id.as_str()) {
            shell_events.push((value["kind"].clone(), value["status"].clone()));
        }
        if !matches!(
            value["kind"].as_str(),
            Some("terminal_output" | "terminal_snapshot")
        ) || value["id"].as_str() != Some(shell_id.as_str())
        {
            continue;
        }
        let Some(encoded) = value["data_base64"].as_str() else {
            continue;
        };
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .map_err(|error| format!("decode terminal output: {error}"))?;
        decoded_output.push_str(&String::from_utf8_lossy(&bytes));
        if bytes.windows(4).any(|window| window == b"\x1b[6n") {
            return Err("owner-handled Shell cursor query leaked to the public stream".into());
        }
        // A Shell snapshot comes from the installed immutable remote-runtime
        // cache. Startup status/output alone can precede that input binding.
        remote_snapshot_seen |= value["kind"] == "terminal_snapshot";
        if value["kind"] == "terminal_snapshot" {
            shell_screen = vt100::Parser::new(32, 120, 0);
        }
        shell_screen.process(&bytes);
        // The banner can precede the interactive input loop. Wait for the
        // completed PowerShell/cmd prompt before sending the one-shot command.
        // The owner still answers DSR once; never inject a second report here.
        child_ready |= shell_observer::input_ready(shell_screen.screen());
        if remote_snapshot_seen && child_ready && !command_sent {
            socket
                .send(tokio_tungstenite::tungstenite::Message::Text(
                    serde_json::json!({
                        "kind": "terminal_input",
                        "id": shell_id,
                        "data": format!("echo {marker}\r"),
                    })
                    .to_string()
                    .into(),
                ))
                .await
                .map_err(|error| format!("send terminal_input after PTY output: {error}"))?;
            command_sent = true;
        }
        if command_sent
            && shell_screen
                .screen()
                .contents()
                .lines()
                .any(|line| line.trim() == marker)
        {
            return Ok(socket);
        }
    }
    Err(format!(
        "terminal marker was not observed; output={decoded_output:?}"
    ))
}

#[allow(clippy::too_many_arguments)]
fn run_shared_launch_boundary_case(
    route: RouteCase,
    provider: Provider,
    fixture: &WindowsNpmRegistryFixture,
    launch_env: &std::collections::HashMap<String, String>,
    worktree: &Path,
    sessions_dir: &Path,
    temp_root: &Path,
) {
    let capture = route_capture_path(temp_root, route.id);
    std::fs::create_dir_all(capture.parent().expect("receipt directory"))
        .expect("create route receipt directory");
    let prompt = format!("route {}: $gwt-execute #3152 — café 日本語", route.id);
    let provider_session_id = format!("phase75-{}", route.id.replace('.', "-"));
    let mut builder = AgentLaunchBuilder::new(provider.agent_id())
        .working_dir(worktree)
        .extra_arg(&prompt)
        .env("GWT_PHASE75_CAPTURE", capture.to_string_lossy())
        .env("GWT_PHASE75_PROVIDER_SESSION_ID", &provider_session_id);
    builder = match route.mode {
        RouteMode::Fresh => builder,
        RouteMode::Resume => builder
            .session_mode(SessionMode::Resume)
            .resume_session_id(format!("resume-{}", route.id)),
        RouteMode::Continue => builder.session_mode(SessionMode::Continue),
    };
    for (key, value) in launch_env {
        builder = builder.env(key, value);
    }
    let mut config = builder.build();
    config.remove_env.extend(credential_env_removals());

    let prepared = prepare_agent_launch(worktree, sessions_dir, config, None, |path| {
        gwt::refresh_managed_gwt_assets_for_agent(path, &provider.agent_id())
            .map_err(|error| error.to_string())
    })
    .unwrap_or_else(|error| panic!("{} installed launch preparation failed: {error}", route.id));
    let expected_command = format!("{}.cmd", provider.agent_id().command());
    assert!(runner_file_name_is(
        &prepared.process_launch.command,
        &expected_command
    ));
    assert_eq!(
        prepared.session.tool_version.as_deref(),
        Some(fixture.exact_version.as_str())
    );
    assert!(prepared.session.tool_runtime_provenance.is_none());
    assert_eq!(
        prepared
            .process_launch
            .args
            .iter()
            .filter(|arg| arg.as_str() == prompt)
            .count(),
        1,
        "{} must preserve the prompt as one argv element",
        route.id
    );

    let pty = PtyHandle::spawn(SpawnConfig {
        command: prepared.process_launch.command.clone(),
        args: prepared.process_launch.args.clone(),
        cols: 120,
        rows: 40,
        env: prepared.process_launch.env.clone(),
        remove_env: prepared.process_launch.remove_env.clone(),
        cwd: prepared.process_launch.cwd.clone(),
    })
    .unwrap_or_else(|error| panic!("{} ConPTY spawn failed: {error}", route.id));
    // Windows ConPTY shells issue a cursor-position query before dispatching
    // the child command. xterm.js answers this in production; the headless
    // harness supplies the same terminal response explicitly.
    pty.write_input(b"\x1b[1;1R")
        .unwrap_or_else(|error| panic!("{} ConPTY DSR response failed: {error}", route.id));
    let output = read_pty_until_marker(pty, "phase75-agent-ready", TEST_AGENT_READY_TIMEOUT)
        .unwrap_or_else(|error| panic!("{} ConPTY output failed: {error}", route.id));
    assert!(
        output.contains("phase75-agent-ready"),
        "{} did not reach fake provider readiness through ConPTY: {output}",
        route.id
    );

    let receipt: serde_json::Value = serde_json::from_slice(
        &std::fs::read(&capture).expect("fake provider package must write a receipt"),
    )
    .expect("provider receipt JSON");
    let argv = receipt["argv"].as_array().expect("provider argv array");
    assert_eq!(
        argv.last().and_then(serde_json::Value::as_str),
        Some(prompt.as_str()),
        "{} lost the final prompt boundary",
        route.id
    );
    assert_eq!(receipt["package"], provider.package());
    assert_eq!(receipt["version"], fixture.exact_version);
    assert_eq!(receipt["hook_status"].as_i64(), Some(0));
    assert_eq!(
        receipt["codex_thread_id"],
        serde_json::Value::Null,
        "credential-free child must not inherit the parent Codex identity: {receipt}"
    );
    assert_eq!(receipt["provider_session_id"], provider_session_id);
    assert_eq!(
        receipt["hook_forward_token_present"].as_bool(),
        Some(false),
        "credential-free route must not inherit the parent gwt capability"
    );
    assert_eq!(receipt["tty"].as_bool(), Some(true));
    assert_eq!(
        receipt["gwt_bin_name"].as_str(),
        Some("gwtd.exe"),
        "generated hook must execute the real sibling gwtd binary"
    );
    assert_eq!(
        dunce::canonicalize(
            receipt["gwt_bin_path"]
                .as_str()
                .expect("provider receipt must capture GWT_BIN_PATH")
        )
        .expect("canonicalize provider GWT_BIN_PATH"),
        dunce::canonicalize(env!("CARGO_BIN_EXE_gwtd")).expect("canonicalize checkout gwtd"),
        "generated hook must execute this checkout's gwtd binary"
    );
    assert_eq!(receipt["npm_exec_identity"], serde_json::Value::Null);
    assert_eq!(
        receipt["project_root"].as_str(),
        Some(worktree.to_string_lossy().as_ref())
    );

    let persisted = Session::load(&sessions_dir.join(format!("{}.toml", prepared.session.id)))
        .expect("load Session after generated SessionStart hook");
    assert_eq!(
        persisted.agent_session_id.as_deref(),
        Some(provider_session_id.as_str()),
        "{} must persist authenticated provider SessionStart identity; receipt={receipt}",
        route.id,
    );
    assert!(
        persisted
            .session_history
            .iter()
            .any(|entry| entry.agent_session_id == provider_session_id),
        "{} must append provider identity to Session history",
        route.id
    );
    assert!(persisted.tool_runtime_provenance.is_none());
    assert_eq!(
        persisted.tool_version.as_deref(),
        Some(fixture.exact_version.as_str())
    );
    eprintln!("phase75 installed launch boundary PASS: {}", route.id);
}

fn read_pty_until_marker(
    pty: PtyHandle,
    marker: &str,
    timeout: Duration,
) -> Result<String, TerminalError> {
    let mut reader = pty.reader()?;
    let (sender, receiver) = mpsc::channel();
    let reader_thread = std::thread::spawn(move || {
        let mut buffer = [0_u8; 4096];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) => {
                    let _ = sender.send(Ok(Vec::new()));
                    break;
                }
                Ok(count) => {
                    if sender.send(Ok(buffer[..count].to_vec())).is_err() {
                        break;
                    }
                }
                Err(error) => {
                    let _ = sender.send(Err(error.to_string()));
                    break;
                }
            }
        }
    });
    let wait_started = Instant::now();
    let marker_deadline = wait_started + timeout;
    let mut exit_deadline = None;
    let mut bytes = Vec::new();
    let result = loop {
        if exit_deadline.is_some() {
            match pty.try_wait() {
                Ok(Some(_)) => break Ok(String::from_utf8_lossy(&bytes).into_owned()),
                Ok(None) => {}
                Err(error) => break Err(error),
            }
        }
        let active_deadline = exit_deadline.unwrap_or(marker_deadline);
        let Some(remaining) = active_deadline.checked_duration_since(Instant::now()) else {
            break Err(TerminalError::PtyIoError {
                details: if exit_deadline.is_some() {
                    format!(
                        "PTY marker {marker:?} was observed but provider did not exit cleanly; waited={:?} budget={TEST_PROVIDER_EXIT_TIMEOUT:?}; {}",
                        wait_started.elapsed(),
                        summarize_pty_output_for_diagnostics(&bytes)
                    )
                } else {
                    format!(
                        "timed out waiting for PTY marker {marker:?}; waited={:?} budget={timeout:?}; {}",
                        wait_started.elapsed(),
                        summarize_pty_output_for_diagnostics(&bytes)
                    )
                },
            });
        };
        let receive_for = if exit_deadline.is_some() {
            remaining.min(Duration::from_millis(100))
        } else {
            remaining
        };
        // test-hygiene: allow-wall-clock-deadline Hang guard only: the PTY output or exit decides.
        match receiver.recv_timeout(receive_for) {
            Ok(Ok(chunk)) if chunk.is_empty() => {
                if exit_deadline.is_some() {
                    continue;
                }
                break Err(TerminalError::PtyIoError {
                    details: format!(
                        "PTY reached EOF before marker {marker:?}; waited={:?} budget={timeout:?}; {}",
                        wait_started.elapsed(),
                        summarize_pty_output_for_diagnostics(&bytes)
                    ),
                });
            }
            Ok(Ok(chunk)) => {
                bytes.extend_from_slice(&chunk);
                if exit_deadline.is_none() && String::from_utf8_lossy(&bytes).contains(marker) {
                    eprintln!(
                        "phase75 marker timing: marker={marker:?} elapsed_ms={} budget_ms={}",
                        wait_started.elapsed().as_millis(),
                        timeout.as_millis()
                    );
                    // Wait for the installed CLI to exit before the next route starts.
                    // test-hygiene: allow-wall-clock-deadline Hang guard only: the PTY output or exit decides.
                    exit_deadline = Some(Instant::now() + TEST_PROVIDER_EXIT_TIMEOUT);
                }
            }
            Ok(Err(error)) => {
                break Err(TerminalError::PtyIoError { details: error });
            }
            Err(mpsc::RecvTimeoutError::Timeout) if exit_deadline.is_some() => continue,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                break Err(TerminalError::PtyIoError {
                    details: format!(
                        "timed out waiting for PTY marker {marker:?}; waited={:?} budget={timeout:?}; {}",
                        wait_started.elapsed(),
                        summarize_pty_output_for_diagnostics(&bytes)
                    ),
                });
            }
            Err(mpsc::RecvTimeoutError::Disconnected) if exit_deadline.is_some() => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                break Err(TerminalError::PtyIoError {
                    details: "PTY reader disconnected before marker".to_string(),
                });
            }
        }
    };
    if result.is_err() {
        let _ = pty.kill();
    }
    drop(pty);
    let _ = reader_thread.join();
    result
}

fn launch_env_with_real_gwtd(
    fixture: &WindowsNpmRegistryFixture,
    installed_bin: &Path,
) -> std::collections::HashMap<String, String> {
    let mut env = fixture.launch_env();
    let gwtd_dir = Path::new(env!("CARGO_BIN_EXE_gwtd"))
        .parent()
        .expect("gwtd binary parent");
    let current = env.get("PATH").map(String::as_str).unwrap_or_default();
    let mut paths = vec![installed_bin.to_path_buf(), gwtd_dir.to_path_buf()];
    paths.extend(std::env::split_paths(current));
    env.insert(
        "PATH".to_string(),
        std::env::join_paths(paths)
            .expect("E2E PATH")
            .to_string_lossy()
            .into_owned(),
    );
    // `prepare_agent_launch` normally discovers the sibling `gwtd` from the
    // running `gwt.exe`. This integration test runs inside a Cargo test
    // executable, so pin the equivalent production value explicitly instead
    // of allowing an unrelated globally installed `gwtd` to satisfy lookup.
    env.insert(
        "GWT_BIN_PATH".to_string(),
        env!("CARGO_BIN_EXE_gwtd").to_string(),
    );
    env
}

fn init_test_tracing() {
    let _ = tracing_subscriber::fmt()
        .with_target(true)
        .with_test_writer()
        .try_init();
}

fn credential_env_removals() -> Vec<String> {
    [
        "CODEX_THREAD_ID",
        "NODE_AUTH_TOKEN",
        "NPM_TOKEN",
        "NPM_AUTH_TOKEN",
        "NPM_CONFIG__AUTH",
        "NPM_CONFIG__AUTHTOKEN",
    ]
    .into_iter()
    .map(str::to_string)
    .collect()
}

fn install_fixture_provider(fixture: &WindowsNpmRegistryFixture, provider: Provider) -> PathBuf {
    use gwt_core::process_console::{
        spawn_logged_blocking_with_deadline, ProcessConsoleHub, ProcessKind, SpawnOptions,
    };
    let prefix = fixture.profile.join("installed provider");
    std::fs::create_dir_all(&prefix).expect("create installed provider prefix");
    let args = vec![
        "install".to_string(),
        "--prefix".to_string(),
        prefix.to_string_lossy().into_owned(),
        "--ignore-scripts".to_string(),
        "--no-audit".to_string(),
        "--no-fund".to_string(),
        "--package-lock=false".to_string(),
        format!("{}@{}", provider.package(), fixture.exact_version),
    ];
    let mut options = SpawnOptions::new("install Windows provider fixture")
        .current_dir(&prefix)
        .forward_output(false);
    for (key, value) in fixture.launch_env() {
        options = options.env(key, value);
    }
    for key in credential_env_removals() {
        options = options.env_remove(key);
    }
    let output = spawn_logged_blocking_with_deadline(
        &ProcessConsoleHub::new(),
        ProcessKind::AgentBootstrap,
        "npm.cmd",
        &args,
        options,
        // test-hygiene: allow-wall-clock-deadline Hang guard only: the installer exit decides.
        Instant::now() + TEST_FIXTURE_INSTALL_TIMEOUT,
    )
    .expect("bounded loopback fixture install");
    assert!(output.success(), "fixture install failed: {output:?}");
    let installed_bin = prefix.join("node_modules").join(".bin");
    // This Windows fixture pins the spawnable .cmd installation entrypoint.
    // Remove npm's POSIX sibling so direct PATH lookup proves that exact path.
    installed_provider_fixture::remove_posix_shim(
        &installed_bin.join(provider.agent_id().command()),
    )
    .expect("remove fixture POSIX shim");
    assert!(installed_bin
        .join(format!("{}.cmd", provider.agent_id().command()))
        .is_file());
    installed_bin
}

fn native_shell_failure_diagnostics(
    executor: &tokio::runtime::Runtime,
    app: &WindowsRealGwtFixture,
    provider: Provider,
    phase: &str,
) -> serde_json::Value {
    let mut diagnostic = executor.block_on(async {
        // test-hygiene: allow-wall-clock-deadline Bounds only the read-only post-failure diagnostic; it never retries or extends the failed readiness assertion.
        tokio::time::timeout(Duration::from_secs(5), async {
            let Ok(client) = gwt::project_runtime::client::ProjectRuntimeClient::from_current_project(
                &app.workspace, &app.home.join(".gwt"),
            ).await else { return serde_json::json!({"owner_lookup":"unavailable"}); };
            let identity = client.identity().map(|identity| serde_json::json!({
                "pid":identity.pid, "birth":identity.host_started_at,
                "instance":identity.host_instance_id,
            }));
            let execution_status = client.command(
                gwt::project_runtime::events::OwnerCommand::ProjectExecutionStatus { operation_id: None },
            ).await.unwrap_or_else(|error| serde_json::json!({"error":error}));
            let Ok(inventory) = client.command(gwt::project_runtime::events::OwnerCommand::ListPanes).await
            else { return serde_json::json!({"owner":identity,"execution_status":execution_status,"inventory":"unavailable"}); };
            let shells = inventory["panes"].as_array().into_iter().flatten()
                .filter(|pane| pane["session_id"].is_null()).collect::<Vec<_>>();
            let shell = match shells.as_slice() {
                [pane] => {
                    let pid = pane["child_pid"].as_u64().and_then(|pid| u32::try_from(pid).ok());
                    Some(serde_json::json!({
                        "id":pane["id"], "incarnation":pane["incarnation"],
                        "child_pid":pid, "child_birth":pid.and_then(gwt::process::host_process_start_time),
                        "screen_nonempty":pane["screen"].as_str().is_some_and(|text| !text.trim().is_empty()),
                        "screen_seq":pane["screen_seq"], "status":pane["status"],
                        "raw_status":pane["raw_status"], "closing":pane["closing"],
                    }))
                }
                _ => None,
            };
            serde_json::json!({"owner":identity,"execution_status":execution_status,"shell_count":shells.len(),"shell":shell})
        }).await.unwrap_or_else(|_| serde_json::json!({"owner_diagnostic":"unavailable_before_hang_guard"}))
    });
    diagnostic["gui"] = serde_json::json!({
        "pid":app.pid(), "alive":gwt::process::host_process_liveness(app.pid()),
        "birth":gwt::process::host_process_start_time(app.pid()),
    });
    let project_key = gwt_core::paths::project_scope_hash(&app.workspace);
    let store = app.home.join(".gwt/projects").join(project_key.as_str());
    let observation_path = store.join("project-state/project-window-runtime.json");
    let observation = std::fs::read(&observation_path)
        .map_err(|error| error.to_string())
        .and_then(|bytes| {
            serde_json::from_slice::<serde_json::Value>(&bytes).map_err(|error| error.to_string())
        })
        .unwrap_or_else(|error| serde_json::json!({"error":error}));
    diagnostic["project_store"] = serde_json::json!({
        "project_key":project_key.as_str(), "path":store,
        "observation_path":observation_path, "observation":observation,
    });
    // GUI and daemon both log to this fixture HOME. Retain only the temporary
    // content-free target before unwinding removes those persistent files.
    let mut log_dirs = vec![app.home.join(".gwt/logs")];
    if let Ok(projects) = std::fs::read_dir(app.home.join(".gwt/projects")) {
        log_dirs.extend(projects.flatten().map(|entry| entry.path().join("logs")));
    }
    let mut protocol = Vec::new();
    let mut restore_admission = Vec::new();
    for dir in log_dirs {
        let Ok(files) = std::fs::read_dir(dir) else {
            continue;
        };
        for file in files.flatten() {
            let Ok(log) = gwt_core::logging::read_log_file(&file.path()) else {
                continue;
            };
            for event in log.entries {
                if event.source == "gwt.restore.admission" && restore_admission.len() < 32 {
                    restore_admission.push(serde_json::json!({
                        "timestamp":event.timestamp,"message":event.message,"fields":event.fields,
                    }));
                }
                if event.source != "gwt_terminal_protocol" || protocol.len() == 64 {
                    continue;
                }
                let fields = event
                    .fields
                    .into_iter()
                    .filter(|(key, _)| {
                        matches!(
                            key.as_str(),
                            "current"
                                | "gen"
                                | "skip"
                                | "ok"
                                | "window_id"
                                | "incarnation"
                                | "seq"
                                | "stage"
                                | "command_basename"
                                | "argc"
                                | "gate"
                                | "child_pid"
                                | "child_started_at"
                                | "read_len"
                                | "public_len"
                                | "canonical_query_seen_chunk"
                                | "report_count"
                        )
                    })
                    .collect::<serde_json::Map<_, _>>();
                protocol.push(serde_json::json!({"timestamp":event.timestamp,"message":event.message,"fields":fields}));
            }
        }
    }
    diagnostic["protocol"] = serde_json::json!(protocol);
    diagnostic["restore_admission"] = serde_json::json!(restore_admission);
    let artifact = PathBuf::from("target/issue-4735-fixforward").join(format!(
        "windows-native-shell-{}-{phase}-diagnostic.json",
        provider.agent_id().command(),
    ));
    if let Some(parent) = artifact.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(bytes) = serde_json::to_vec_pretty(&diagnostic) {
        let _ = std::fs::write(artifact, bytes);
    }
    diagnostic
}

/// AC-9 exercises startup admission and the public GUI close path, in addition
/// to the lower-level PendingPane/natural-exit coverage in gwt-terminal.
#[test]
#[ignore = "real Windows gwt/provider/ConPTY startup restore; required Windows provider shards"]
fn windows_startup_restored_provider_tree_closes_through_public_gui() {
    init_test_tracing();
    assert_eq!(required_env(CREDENTIAL_FREE_ENV), "1");
    let provider = Provider::from_env();
    let temp = tempfile::tempdir().expect("Windows restore fixture root");
    let npm = WindowsNpmRegistryFixture::create(temp.path()).expect("loopback provider registry");
    let installed_bin = install_fixture_provider(&npm, provider);
    install_restore_tree_probe(&installed_bin, provider);
    let mut env = launch_env_with_real_gwtd(&npm, &installed_bin);
    env.insert(
        "RUST_LOG".into(),
        "info,gwt.pane.teardown=info,gwt_terminal_protocol=debug".into(),
    );
    env.insert("GWT_PHASE75_HOLD_OPEN_MS".into(), "600000".into());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("restore Tokio runtime");

    let survivor_root = temp.path().join("survivor");
    let (survivor_app, survivor_expectation) =
        prepare_public_ws_agent_route(&survivor_root, provider, &npm, &env);
    let survivor_app = RestoreApp::new(survivor_app);
    let survivor_capture = survivor_expectation.capture.clone();
    let survivor_sessions = survivor_expectation.sessions_dir.clone();
    // The verified browser session owns this transient GUI's lifetime.
    let survivor_socket = runtime
        .block_on(assert_public_ws_conpty_boundary_async(survivor_expectation))
        .unwrap_or_else(|error| {
            let diagnostic =
                native_shell_failure_diagnostics(&runtime, &survivor_app, provider, "survivor");
            panic!(
                "survivor public launch: {error}\nowner diagnostic: {diagnostic}\n{}",
                survivor_app.stderr()
            )
        });
    let survivor = RestoreTree::capture(&survivor_capture, &survivor_sessions, &survivor_app.root);
    let survivor_receipt = std::fs::read(&survivor_capture).unwrap();
    let survivor_runtime = std::fs::read(&survivor.runtime_path).unwrap();

    let target_root = temp.path().join("restart target");
    let (first_app, first_expectation) =
        prepare_public_ws_agent_route(&target_root, provider, &npm, &env);
    let first_app = RestoreApp::new(first_app);
    let capture = first_expectation.capture.clone();
    let sessions_dir = first_expectation.sessions_dir.clone();
    let first_socket = runtime
        .block_on(assert_public_ws_conpty_boundary_async(first_expectation))
        .unwrap_or_else(|error| {
            let diagnostic =
                native_shell_failure_diagnostics(&runtime, &first_app, provider, "initial");
            panic!(
                "initial public launch: {error}\nowner diagnostic: {diagnostic}\n{}",
                first_app.stderr()
            )
        });
    let first = RestoreTree::capture(&capture, &sessions_dir, &first_app.root);
    assert_ne!(
        first.owner_pid, survivor.owner_pid,
        "fresh distinct projects must have distinct physical owners"
    );
    let original = Session::load(&sessions_dir.join(format!("{}.toml", first.session_id))).unwrap();
    assert!(
        original.restore_window_on_startup,
        "production launch must enable real restore"
    );
    let provider_session_id = original
        .agent_session_id
        .clone()
        .expect("authenticated provider identity");
    assert!(first.processes.iter().all(RestoreProcess::running));
    assert!(survivor.processes.iter().all(RestoreProcess::running));
    assert_eq!(live_restore_gates([&first, &survivor]), 2);

    // Simulate an abrupt app/owner restart. These are captured fixture handles,
    // not a process-name kill or a PID re-open. Persisted windows/Sessions are
    // exclusively the production launch's output; do not synthesize restore.
    let home = first_app.home.clone();
    let workspace = first_app.workspace.clone();
    // Stop the GUI before its owner so the old supervisor cannot replace the
    // owner in the same HOME while the new GUI is starting.
    // test-hygiene: allow-wall-clock-deadline exact Windows HANDLE exit signals establish order; the deadline only bounds a process exit hang
    let exit_deadline = Instant::now() + TEST_PROVIDER_EXIT_TIMEOUT;
    first_app.root.terminate();
    first_app.root.assert_exited_by(exit_deadline);
    drop(first_socket);
    first.owner.terminate();
    first.owner.assert_exited_by(exit_deadline);
    first.assert_tree_exited();
    drop(first_app);
    assert_eq!(live_restore_gates([&first, &survivor]), 1);
    std::fs::remove_file(&capture).unwrap();
    std::fs::remove_file(capture.with_extension("tree.json")).unwrap();

    // Reuse the exact HOME, saved workspace and installed provider. No
    // reopen_recent_project, Board launch, PendingPane or spawn helper is sent
    // after restart: synchronize the saved workspace, then send the browser's
    // startup_auto_resume_ready to admit the actual startup restore sweep.
    let mut restart_env = env.clone();
    restart_env.insert("GWT_PHASE75_CAPTURE".into(), capture.display().to_string());
    restart_env.insert(
        "GWT_PHASE75_PROVIDER_SESSION_ID".into(),
        provider_session_id.clone(),
    );
    restart_env.insert("GWT_PHASE75_HOLD_OPEN_MS".into(), "600000".into());
    let restored_app = WindowsRealGwtFixture::start(
        &target_root.join("restarted real gwt"),
        Path::new(env!("CARGO_BIN_EXE_gwt")),
        &home,
        &workspace,
        &restart_env,
    )
    .expect("restart real gwt with the production-saved HOME");
    let restored_app = RestoreApp::new(restored_app);
    let restored_evidence = runtime
        .block_on(wait_startup_restore_and_close(
            &restored_app,
            &capture,
            &sessions_dir,
            &original,
            &provider_session_id,
            &survivor,
            &survivor_app,
            &survivor_capture,
            &survivor_receipt,
            &survivor_runtime,
        ))
        .unwrap_or_else(|error| {
            let diagnostic =
                native_shell_failure_diagnostics(&runtime, &restored_app, provider, "restored");
            panic!(
                "real startup restore/public close failed: {error}\nowner diagnostic: {diagnostic}\n{}",
                restored_app.stderr()
            )
        });
    let evidence = PathBuf::from("target/issue-4735-fixforward");
    std::fs::create_dir_all(&evidence).unwrap();
    let evidence = serde_json::json!({
        "test": "windows_startup_restored_provider_tree_closes_through_public_gui",
        "original_session": original.id,
        "provider_session": provider_session_id,
        "original_processes": first.pids,
        "survivor_processes": survivor.pids,
        "restored": restored_evidence,
    });
    eprintln!("Windows startup restore acceptance: {evidence}");
    std::fs::write(
        PathBuf::from("target/issue-4735-fixforward").join(format!(
            "windows-restore-{}.json",
            provider.agent_id().command()
        )),
        serde_json::to_vec_pretty(&evidence).unwrap(),
    )
    .unwrap();
    // The survivor guard owns the daemon as well as its tree on migrated hosts.
    drop(restored_app);
    drop(survivor_socket);
    drop(survivor_app);
}

fn live_restore_gates<const N: usize>(trees: [&RestoreTree; N]) -> usize {
    trees
        .iter()
        .filter(|tree| tree.processes[0].running())
        .count()
}

/// Add only process observability to the already-installed credential-free
/// provider. Its generated hook execution and provider identity checks remain
/// the same script used by the existing public launch regression.
fn install_restore_tree_probe(installed_bin: &Path, provider: Provider) {
    let script = installed_bin
        .parent()
        .unwrap()
        .join(provider.package())
        .join("bin")
        .join(format!("{}.js", provider.agent_id().command()));
    let original = std::fs::read_to_string(&script).expect("installed provider script");
    assert!(original.contains("const receipt = {"));
    assert!(original
        .contains("Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, holdOpenMs);"));
    let probe = r#"
const treePath = capture.replace(/\.[^.]+$/, '.tree.json');
const descendant = `const cp=require('child_process'),fs=require('fs');
const grandchild=cp.spawn(process.execPath,['-e','setInterval(()=>{},1000)'],{stdio:'inherit'});
fs.writeFileSync(process.argv[1]+'.tmp',JSON.stringify({target:process.ppid,descendant:process.pid,grandchild:grandchild.pid}));
fs.renameSync(process.argv[1]+'.tmp',process.argv[1]);
setInterval(()=>{},1000);`;
const treeChild = childProcess.spawn(process.execPath, ['-e', descendant, treePath], {stdio:'inherit'});
const treeDeadline = Date.now() + 30000;
while (!fs.existsSync(treePath)) {
  if (Date.now() >= treeDeadline) throw new Error('fixture descendants did not start');
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 100);
}
"#;
    let observed = original.replace("const receipt = {", &format!("{probe}\nconst receipt = {{\n  runtime_path: process.env.GWT_SESSION_RUNTIME_PATH,\n  process_pid: process.pid,\n  process_parent_pid: process.ppid,"));
    // Publish complete fixture receipts, so file existence is the readiness
    // barrier rather than a race against a still-running writeFileSync.
    let observed = observed.replace(
        "fs.writeFileSync(capture, JSON.stringify(receipt));",
        "fs.writeFileSync(capture + '.tmp', JSON.stringify(receipt)); fs.renameSync(capture + '.tmp', capture);",
    );
    let observed = observed.replace(
        "Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, holdOpenMs);",
        r#"let probeInput = '';
process.stdin.setEncoding('utf8');
process.stdin.on('data', chunk => {
  probeInput += chunk;
  let newline;
  while ((newline = probeInput.indexOf('\n')) >= 0) {
    const line = probeInput.slice(0, newline);
    probeInput = probeInput.slice(newline + 1);
    const prefix = 'gwt-restore-probe:';
    const start = line.indexOf(prefix);
    if (start < 0) continue;
    const parts = JSON.parse(line.slice(start + prefix.length).trim());
    console.log('GWT-PROVIDER-REPLY:' + parts[1] + parts[0]);
  }
});
process.stdin.resume();
setTimeout(() => process.exit(0), holdOpenMs);"#,
    );
    std::fs::write(script, observed).expect("install test-local tree probe");
}

// Keep the process object originally returned by CreateProcess as the trust
// root. PID files and second-resolution sysinfo timestamps never authorize a
// destructive cleanup. Unproved candidate handles are closed without signals.
struct RestoreApp {
    app: WindowsRealGwtFixture,
    root: RestoreProcess,
}
impl RestoreApp {
    fn new(app: WindowsRealGwtFixture) -> Self {
        use std::os::windows::io::AsRawHandle;
        let root = RestoreProcess::duplicate_owned(windows::Win32::Foundation::HANDLE(
            app.process_handle().as_raw_handle(),
        ));
        Self { app, root }
    }
}
impl std::ops::Deref for RestoreApp {
    type Target = WindowsRealGwtFixture;
    fn deref(&self) -> &Self::Target {
        &self.app
    }
}
impl Drop for RestoreApp {
    fn drop(&mut self) {
        // Cover failures before a provider receipt exists. Endpoint candidates
        // remain untrusted until their actual process object is proved to be
        // a live direct child of the retained fixture GUI process object.
        let mut pending = vec![self.home.join(".gwt")];
        while let Some(dir) = pending.pop() {
            let Ok(entries) = std::fs::read_dir(dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    pending.push(path);
                    continue;
                }
                if path.extension().is_none_or(|extension| extension != "json") {
                    continue;
                }
                let Ok(bytes) = std::fs::read(path) else {
                    continue;
                };
                let Ok(endpoint) =
                    serde_json::from_slice::<gwt_core::daemon::DaemonEndpoint>(&bytes)
                else {
                    continue;
                };
                if let Ok(owner) = RestoreProcess::capture_child(endpoint.pid, &self.root) {
                    drop(owner);
                }
            }
        }
    }
}

#[repr(C)]
#[derive(Default)]
struct RestoreProcessBasicInformation {
    reserved1: usize,
    peb: usize,
    reserved2: [usize; 2],
    pid: usize,
    parent_pid: usize,
}
#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQueryInformationProcess(
        process: windows::Win32::Foundation::HANDLE,
        information_class: u32,
        information: *mut RestoreProcessBasicInformation,
        information_length: u32,
        return_length: *mut u32,
    ) -> i32;
}

struct RestoreProcess {
    handle: windows::Win32::Foundation::HANDLE,
    pid: u32,
    created: u64,
    cleanup_authorized: bool,
}
impl RestoreProcess {
    fn inspect(handle: windows::Win32::Foundation::HANDLE) -> Result<Self, String> {
        use windows::Win32::{
            Foundation::{CloseHandle, FILETIME},
            System::Threading::{GetProcessId, GetProcessTimes},
        };
        let (mut creation, mut exit, mut kernel, mut user) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        // SAFETY: query the retained process object, not a second PID lookup.
        if let Err(error) =
            unsafe { GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user) }
        {
            let _ = unsafe { CloseHandle(handle) };
            return Err(error.to_string());
        }
        Ok(Self {
            handle,
            pid: unsafe { GetProcessId(handle) },
            created: (u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime),
            cleanup_authorized: false,
        })
    }
    fn duplicate_owned(handle: windows::Win32::Foundation::HANDLE) -> Self {
        use windows::Win32::{
            Foundation::{DuplicateHandle, DUPLICATE_SAME_ACCESS, HANDLE},
            System::Threading::GetCurrentProcess,
        };
        let mut duplicate = HANDLE::default();
        // SAFETY: source is the fixture's std::Child or an already proved
        // retained handle. Duplicate preserves that exact process object.
        unsafe {
            let current = GetCurrentProcess();
            DuplicateHandle(
                current,
                handle,
                current,
                &mut duplicate,
                0,
                false,
                DUPLICATE_SAME_ACCESS,
            )
            .unwrap();
        }
        let mut process = Self::inspect(duplicate).expect("query fixture-owned process FILETIME");
        process.cleanup_authorized = true;
        process
    }
    fn capture_child(pid: u32, parent: &Self) -> Result<Self, String> {
        use windows::Win32::System::Threading::{
            OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
        };
        if pid == std::process::id() || !parent.cleanup_authorized || !parent.running() {
            return Err("fixture parent is not live".into());
        }
        // SAFETY: opening/querying a candidate does not authorize a signal.
        let handle = unsafe {
            OpenProcess(
                PROCESS_QUERY_INFORMATION | PROCESS_SYNCHRONIZE | PROCESS_TERMINATE,
                false,
                pid,
            )
        }
        .map_err(|error| error.to_string())?;
        let mut child = Self::inspect(handle)?;
        let mut information = RestoreProcessBasicInformation::default();
        // SAFETY: ProcessBasicInformation writes precisely this C layout.
        let status = unsafe {
            NtQueryInformationProcess(
                child.handle,
                0,
                &mut information,
                std::mem::size_of::<RestoreProcessBasicInformation>() as u32,
                std::ptr::null_mut(),
            )
        };
        if status < 0
            || information.pid != pid as usize
            || information.parent_pid != parent.pid as usize
            || child.created < parent.created
            || !parent.running()
            || !child.running()
        {
            return Err(format!(
                "candidate {pid} lacks exact live fixture-parent/FILETIME proof"
            ));
        }
        // The parent HANDLE is still live: its PID cannot have been reused.
        // Its exact FILETIME predates the child's, rejecting a stale parent
        // number inherited by a process born before this parent incarnation.
        child.cleanup_authorized = true;
        Ok(child)
    }
    fn running(&self) -> bool {
        // SAFETY: this exact process object remains retained until Drop.
        unsafe {
            windows::Win32::System::Threading::WaitForSingleObject(self.handle, 0)
                == windows::Win32::Foundation::WAIT_TIMEOUT
        }
    }
    fn terminate(&self) {
        assert!(
            self.cleanup_authorized,
            "unproved process cannot be signalled"
        );
        if self.running() {
            // SAFETY: only std::Child-rooted, FILETIME/lineage-proved handles.
            unsafe { windows::Win32::System::Threading::TerminateProcess(self.handle, 91) }
                .unwrap();
        }
    }
    fn assert_exited_by(&self, deadline: Instant) {
        let remaining = deadline
            .saturating_duration_since(Instant::now())
            .as_millis() as u32;
        assert_eq!(
            unsafe {
                windows::Win32::System::Threading::WaitForSingleObject(self.handle, remaining)
            },
            windows::Win32::Foundation::WAIT_OBJECT_0,
            "fixture tree process leaked"
        );
    }
}
impl Drop for RestoreProcess {
    fn drop(&mut self) {
        // A rejected candidate reaches this branch with cleanup_authorized
        // false: never signal a process merely named by a receipt/endpoint.
        if self.cleanup_authorized && self.running() {
            let _ = unsafe { windows::Win32::System::Threading::TerminateProcess(self.handle, 91) };
            let _ = unsafe {
                windows::Win32::System::Threading::WaitForSingleObject(self.handle, 5000)
            };
        }
        let _ = unsafe { windows::Win32::Foundation::CloseHandle(self.handle) };
    }
}

struct RestoreTree {
    processes: Vec<RestoreProcess>, // gate, optional cmd wrapper, provider and descendants
    pids: Vec<u32>,
    owner: RestoreProcess,
    owner_pid: u32,
    session_id: String,
    runtime_path: PathBuf,
}
impl RestoreTree {
    fn capture(capture: &Path, sessions_dir: &Path, root: &RestoreProcess) -> Self {
        let receipt: serde_json::Value =
            serde_json::from_slice(&std::fs::read(capture).unwrap()).unwrap();
        let runtime_path = PathBuf::from(
            receipt["runtime_path"]
                .as_str()
                .expect("full runtime sidecar path"),
        );
        assert!(
            runtime_path.starts_with(sessions_dir),
            "runtime outside fixture HOME"
        );
        let state: gwt_agent::SessionRuntimeState =
            serde_json::from_slice(&std::fs::read(&runtime_path).unwrap()).unwrap();
        let host_pid: u32 = runtime_path
            .parent()
            .unwrap()
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(
            gwt::process::host_process_start_time(host_pid),
            state.host_started_at
        );
        assert!(
            state.host_started_at.is_some(),
            "missing exact owner birth proof"
        );
        let owner = if host_pid == root.pid {
            let owner = RestoreProcess::duplicate_owned(root.handle);
            assert_eq!(
                owner.created, root.created,
                "same-owner HANDLE must preserve exact FILETIME"
            );
            owner
        } else {
            RestoreProcess::capture_child(host_pid, root)
                .expect("owner must descend from exact fixture GUI")
        };
        let gate_pid = state.child_pid.expect("production PTY gate identity");
        assert_eq!(
            gwt::process::host_process_start_time(gate_pid),
            state.child_started_at
        );
        assert!(
            state.child_started_at.is_some(),
            "missing exact gate birth proof"
        );
        let gate = RestoreProcess::capture_child(gate_pid, &owner)
            .expect("gate must descend from exact owner");
        let parent_pid = receipt["process_parent_pid"]
            .as_u64()
            .expect("provider parent PID") as u32;
        let mut processes = vec![gate];
        if parent_pid != gate_pid {
            processes.push(
                RestoreProcess::capture_child(parent_pid, &processes[0])
                    .expect("cmd wrapper must descend from exact gate"),
            );
        }
        let tree: serde_json::Value =
            serde_json::from_slice(&std::fs::read(capture.with_extension("tree.json")).unwrap())
                .unwrap();
        assert_eq!(tree["target"], receipt["process_pid"]);
        for role in ["target", "descendant", "grandchild"] {
            let pid = tree[role].as_u64().unwrap() as u32;
            let parent = processes.last().unwrap();
            processes.push(
                RestoreProcess::capture_child(pid, parent)
                    .unwrap_or_else(|error| panic!("{role}: {error}")),
            );
        }
        let pids = processes.iter().map(|process| process.pid).collect();
        assert!(processes.iter().all(RestoreProcess::running));
        Self {
            processes,
            pids,
            owner,
            owner_pid: host_pid,
            session_id: receipt["gwt_session_id"].as_str().unwrap().into(),
            runtime_path,
        }
    }
    fn assert_tree_exited(&self) {
        // test-hygiene: allow-wall-clock-deadline real captured Windows process handles prove tree exit; this deadline only bounds an OS process-response hang
        let deadline = Instant::now() + Duration::from_secs(30);
        for process in &self.processes {
            process.assert_exited_by(deadline);
        }
    }
}

type RestoreSocket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

// These protocol fixtures stand in for the browser's rendered Project view.
// Readiness is bound to this connection's real challenge, never a saved choice.
async fn synchronize_public_project_view(
    socket: &mut RestoreSocket,
    project_key: &str,
    canonical_workspace: &Path,
    deadline: tokio::time::Instant,
) -> Result<(), String> {
    let mut workspace_ready = false;
    let mut challenge = None;
    let mut initial_status = None;
    let mut acknowledged = false;
    let view_id = uuid::Uuid::new_v4().to_string();
    loop {
        // test-hygiene: allow-wall-clock-deadline the caller's existing public WebSocket synchronization budget also bounds view readiness
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return Err("Project view never synchronized and opened before its deadline".into());
        }
        let remaining = deadline.duration_since(now);
        // test-hygiene: allow-wall-clock-deadline the unchanged caller deadline bounds this read; buffered frames cannot extend it
        let message = tokio::time::timeout(remaining, socket.next())
            .await
            .map_err(|_| {
                "Project view never synchronized and opened before its deadline".to_string()
            })?
            .ok_or_else(|| "public websocket closed before Project view readiness".to_string())?
            .map_err(|error| format!("read Project view readiness: {error}"))?;
        let Some(payload) = message.to_text().ok() else {
            continue;
        };
        let Ok(event) = serde_json::from_str::<serde_json::Value>(payload) else {
            continue;
        };
        match event["kind"].as_str() {
            Some("workspace_state") => {
                let tab = &event["workspace"]["tabs"][0];
                let root = tab["project_root"]
                    .as_str()
                    .and_then(|path| std::fs::canonicalize(Path::new(path)).ok());
                if tab["project_key"].as_str() != Some(project_key)
                    || root.as_deref() != Some(canonical_workspace)
                {
                    return Err("Project view connection served another workspace".into());
                }
                workspace_ready = true;
            }
            Some("project_view_challenge") => {
                if event["project_key"].as_str() != Some(project_key) {
                    return Err("Project view challenge belongs to another project".into());
                }
                challenge = Some((
                    event["generation"]
                        .as_u64()
                        .ok_or("Project view generation missing")?,
                    event["nonce"]
                        .as_str()
                        .ok_or("Project view nonce missing")?
                        .to_string(),
                ));
            }
            Some("project_execution_status") => {
                let status = &event["status"];
                if status["project_key"].as_str() != Some(project_key) {
                    return Err("Project view status belongs to another project".into());
                }
                let generation = status["generation"]
                    .as_u64()
                    .ok_or("Project status generation missing")?;
                let revision = status["view_set_revision"]
                    .as_u64()
                    .ok_or("Project view revision missing")?;
                if let Some((initial_generation, initial_revision)) = initial_status {
                    if generation != initial_generation {
                        return Err("Project view generation changed during readiness".into());
                    }
                    if acknowledged && revision > initial_revision && status["view_state"] == "open"
                    {
                        return Ok(());
                    }
                } else {
                    initial_status = Some((generation, revision));
                }
            }
            Some("close_project_error" | "project_not_found") => {
                return Err(format!("Project view readiness rejected: {event}"));
            }
            _ => {}
        }
        if !acknowledged && workspace_ready {
            if let (Some((generation, nonce)), Some((initial_generation, _))) =
                (&challenge, initial_status)
            {
                if *generation != initial_generation {
                    return Err(
                        "Project view challenge generation does not match its status".into(),
                    );
                }
                restore_send(
                    socket,
                    serde_json::json!({
                        "kind":"project_view_ready", "generation":generation,
                        "nonce":nonce, "view_id":view_id,
                    }),
                )
                .await?;
                acknowledged = true;
            }
        }
    }
}

async fn restore_send(socket: &mut RestoreSocket, value: serde_json::Value) -> Result<(), String> {
    socket
        .send(tokio_tungstenite::tungstenite::Message::Text(
            value.to_string().into(),
        ))
        .await
        .map_err(|error| format!("public restore send: {error}"))
}

async fn restore_event(socket: &mut RestoreSocket) -> Result<Option<serde_json::Value>, String> {
    // test-hygiene: allow-wall-clock-deadline real WebSocket receive must yield periodically so the outer actual-process deadline remains bounded
    match tokio::time::timeout(Duration::from_millis(500), socket.next()).await {
        Err(_) => Ok(None),
        Ok(None) => Err("public restore websocket closed".into()),
        Ok(Some(Err(error))) => Err(format!("public restore receive: {error}")),
        Ok(Some(Ok(message))) => Ok(message
            .to_text()
            .ok()
            .and_then(|text| serde_json::from_str(text).ok())),
    }
}

async fn connect_saved_restore_project(
    app: &WindowsRealGwtFixture,
) -> Result<RestoreSocket, String> {
    let canonical_workspace = std::fs::canonicalize(&app.workspace)
        .map_err(|error| format!("canonicalize saved workspace: {error}"))?;
    let url = app.public_ws_url();
    let (mut hub, _) = tokio_tungstenite::connect_async(&url)
        .await
        .map_err(|error| format!("connect restored Hub: {error}"))?;
    // test-hygiene: allow-wall-clock-deadline real authenticated project WebSocket startup and saved-root discovery depend on OS listener readiness; the deadline is a hang guard
    let deadline = Instant::now() + Duration::from_secs(60);
    let key = loop {
        // test-hygiene: allow-wall-clock-deadline real authenticated project WebSocket startup and saved-root discovery depend on OS listener readiness; the deadline is a hang guard
        if Instant::now() >= deadline {
            return Err("saved project never appeared at startup".into());
        }
        restore_send(&mut hub, serde_json::json!({"kind":"frontend_ready"})).await?;
        if let Some(event) = restore_event(&mut hub).await? {
            if event["kind"] == "hub_state" {
                let keys = hub_project_keys(&event);
                if keys.len() == 1 {
                    break keys[0].clone();
                }
            }
        }
    };
    hub.close(None).await.map_err(|error| error.to_string())?;
    let mut project_url = reqwest::Url::parse(&url).map_err(|error| error.to_string())?;
    project_url.query_pairs_mut().append_pair("repo_hash", &key);
    let (mut socket, _) = tokio_tungstenite::connect_async(project_url.as_str())
        .await
        .map_err(|error| format!("connect restored project: {error}"))?;
    restore_send(&mut socket, serde_json::json!({"kind":"frontend_ready"})).await?;
    synchronize_public_project_view(
        &mut socket,
        &key,
        &canonical_workspace,
        tokio::time::Instant::from_std(deadline),
    )
    .await?;
    restore_send(
        &mut socket,
        serde_json::json!({"kind":"startup_auto_resume_ready"}),
    )
    .await?;
    Ok(socket)
}

fn restore_live_agent_count(windows: &[serde_json::Value]) -> usize {
    windows
        .iter()
        .filter(|window| {
            window["session_id"].is_string()
                && matches!(
                    window["status"].as_str(),
                    Some("running" | "waiting" | "idle")
                )
        })
        .count()
}

#[allow(clippy::too_many_arguments)]
async fn wait_startup_restore_and_close(
    app: &RestoreApp,
    capture: &Path,
    sessions_dir: &Path,
    original: &Session,
    provider_session_id: &str,
    survivor: &RestoreTree,
    survivor_app: &WindowsRealGwtFixture,
    survivor_capture: &Path,
    survivor_receipt: &[u8],
    survivor_runtime: &[u8],
) -> Result<serde_json::Value, String> {
    let mut socket = connect_saved_restore_project(app)
        .await
        .map_err(|error| format!("startup restore connection: {error}"))?;
    // test-hygiene: allow-wall-clock-deadline real provider capture, restored projection, and exact finalizer join receipts establish ordering; the deadline only bounds OS and IPC delivery
    let deadline = Instant::now() + TEST_AGENT_READY_TIMEOUT;
    let mut windows = Vec::new();
    // test-hygiene: allow-wall-clock-deadline real provider capture, restored projection, and exact finalizer join receipts establish ordering; the deadline only bounds OS and IPC delivery
    while !capture.is_file() && Instant::now() < deadline {
        restore_send(&mut socket, serde_json::json!({"kind":"list_windows"})).await?;
        if let Some(event) = restore_event(&mut socket).await? {
            if event["kind"] == "launch_error"
                || (event["kind"] == "issue_monitor_toast"
                    && event["level"] == "error"
                    && event["message"]
                        .as_str()
                        .is_some_and(|message| message.starts_with("Agent restore failed:")))
            {
                return Err(format!("startup restore failed: {event}"));
            }
            if event["kind"] == "window_list" {
                windows = event["windows"].as_array().cloned().unwrap_or_default();
            }
            if matches!(
                event["kind"].as_str(),
                Some("terminal_output" | "terminal_snapshot")
            ) {
                if let Some(encoded) = event["data_base64"].as_str() {
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(encoded)
                        .map_err(|error| error.to_string())?;
                    if bytes.windows(4).any(|part| part == b"\x1b[6n") {
                        return Err("restored owner leaked a cursor query to the GUI".into());
                    }
                }
            }
        }
    }
    if !capture.is_file() {
        return Err(format!(
            "startup restore did not produce a provider receipt; windows={windows:?}"
        ));
    }
    let receipt: serde_json::Value =
        serde_json::from_slice(&std::fs::read(capture).map_err(|error| error.to_string())?)
            .map_err(|error| error.to_string())?;
    let restored = RestoreTree::capture(capture, sessions_dir, &app.root);
    assert_ne!(
        restored.owner_pid, survivor.owner_pid,
        "restored project must retain a separate physical owner"
    );
    let session = Session::load(&sessions_dir.join(format!("{}.toml", restored.session_id)))
        .map_err(|error| error.to_string())?;
    if session.restore_source_session_id.as_deref() != Some(original.id.as_str())
        || session.agent_session_id.as_deref() != Some(provider_session_id)
        || receipt["provider_session_id"] != provider_session_id
        || receipt["hook_status"] != 0
        || receipt["hook_forward_token_present"] != true
        || receipt["tty"] != true
        || receipt["package"] != Provider::from_env().package()
        || receipt["version"].as_str() != original.tool_version.as_deref()
        || receipt["npm_exec_identity"] != serde_json::Value::Null
        || session.tool_runtime_provenance.is_some()
        || session.tool_version != original.tool_version
    {
        return Err(format!(
            "startup restore lost exact authenticated lineage: {session:?}; {receipt}"
        ));
    }
    let resume_flag = if original.agent_id == AgentId::Codex {
        "resume"
    } else {
        "--resume"
    };
    let argv = receipt["argv"]
        .as_array()
        .ok_or("restore receipt omitted argv")?;
    if !argv
        .windows(2)
        .any(|pair| pair[0] == resume_flag && pair[1] == provider_session_id)
    {
        return Err(format!(
            "startup did not resume the exact original provider conversation: {argv:?}"
        ));
    }
    if session.id == original.id {
        return Err("restore must publish its exact predecessor lineage".into());
    }
    let window_id = loop {
        if let Some(window) = windows
            .iter()
            .find(|window| window["session_id"] == session.id)
        {
            if restore_live_agent_count(&windows) == 1 {
                break window["id"]
                    .as_str()
                    .ok_or("restored window missing id")?
                    .to_string();
            }
        }
        // test-hygiene: allow-wall-clock-deadline real provider capture, restored projection, and exact finalizer join receipts establish ordering; the deadline only bounds OS and IPC delivery
        if Instant::now() >= deadline {
            return Err(format!("restored live pane not projected: {windows:?}"));
        }
        restore_send(&mut socket, serde_json::json!({"kind":"list_windows"})).await?;
        if let Some(event) = restore_event(&mut socket).await? {
            if event["kind"] == "window_list" {
                windows = event["windows"].as_array().cloned().unwrap_or_default();
            }
        }
    };
    let captured_liveness = |tree: &RestoreTree| {
        serde_json::json!({
            "owner": {"pid":tree.owner.pid,"birth":tree.owner.created,"live":tree.owner.running()},
            "processes": tree.processes.iter().enumerate().map(|(index, process)| {
                let role = match index {
                    0 => "gate",
                    index if index + 3 == tree.processes.len() => "provider",
                    index if index + 2 == tree.processes.len() => "descendant",
                    index if index + 1 == tree.processes.len() => "grandchild",
                    _ => "cmd_wrapper",
                };
                serde_json::json!({"role":role,"pid":process.pid,"birth":process.created,"live":process.running()})
            }).collect::<Vec<_>>(),
        })
    };
    assert_eq!(
        live_restore_gates([&restored, survivor]),
        2,
        "two live gated agent panes before close; restored={}; survivor={}",
        captured_liveness(&restored),
        captured_liveness(survivor),
    );
    let owner_client = gwt::project_runtime::client::ProjectRuntimeClient::from_current_project(
        &app.workspace,
        &app.home.join(".gwt"),
    )
    .await?;
    let owner_identity = owner_client
        .identity()
        .ok_or("restored owner identity missing")?;
    if owner_identity.pid != restored.owner_pid {
        return Err("restored owner changed before public close".into());
    }
    let runtime_state = gwt_agent::SessionRuntimeState::load(&restored.runtime_path)
        .map_err(|error| error.to_string())?;
    if runtime_state.host_started_at != Some(owner_identity.host_started_at) {
        return Err("restored owner birth changed before public close".into());
    }
    let inventory = owner_client
        .command(gwt::project_runtime::events::OwnerCommand::ListPanes)
        .await?;
    let panes = inventory["panes"]
        .as_array()
        .ok_or("restored owner inventory omitted panes")?;
    let exact = panes
        .iter()
        .filter(|pane| pane["session_id"] == session.id)
        .collect::<Vec<_>>();
    let [exact] = exact.as_slice() else {
        return Err("restored Session has no unique owner pane".into());
    };
    let owner_pane_id = exact["id"]
        .as_str()
        .ok_or("restored owner pane id missing")?
        .to_string();
    let owner_incarnation = exact["incarnation"]
        .as_u64()
        .ok_or("restored owner incarnation missing")?;
    if runtime_state.runtime_incarnation != Some(owner_incarnation) {
        return Err("restored owner incarnation changed before public close".into());
    }
    restore_send(
        &mut socket,
        serde_json::json!({"kind":"close_window", "id":window_id}),
    )
    .await?;
    // test-hygiene: allow-wall-clock-deadline real provider capture, restored projection, and exact finalizer join receipts establish ordering; the deadline only bounds OS and IPC delivery
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut removed = false;
    loop {
        restore_send(&mut socket, serde_json::json!({"kind":"list_windows"})).await?;
        if let Some(event) = restore_event(&mut socket).await? {
            if event["kind"] == "window_list" {
                let windows = event["windows"]
                    .as_array()
                    .ok_or("window_list omitted windows")?;
                removed = !windows.iter().any(|window| window["id"] == window_id)
                    && restore_live_agent_count(windows) == 0;
            }
        }
        if removed && restore_finalizer_join_completed(app, &owner_pane_id, owner_incarnation) {
            break;
        }
        // test-hygiene: allow-wall-clock-deadline real provider capture, restored projection, and exact finalizer join receipts establish ordering; the deadline only bounds OS and IPC delivery
        if Instant::now() >= deadline {
            return Err(format!("public close failed to remove pane and complete reader EOF/join: removed={removed}, id={window_id}"));
        }
    }
    restored.assert_tree_exited();
    assert_eq!(
        live_restore_gates([&restored, survivor]),
        1,
        "only survivor's agent gate may remain"
    );
    assert!(survivor.processes.iter().all(RestoreProcess::running));
    assert_eq!(
        std::fs::read(survivor_capture).unwrap(),
        survivor_receipt,
        "survivor must not relaunch"
    );
    let before: gwt_agent::SessionRuntimeState = serde_json::from_slice(survivor_runtime).unwrap();
    let after: gwt_agent::SessionRuntimeState =
        serde_json::from_slice(&std::fs::read(&survivor.runtime_path).unwrap()).unwrap();
    assert_eq!(
        (
            after.execution_identity,
            after.runtime_incarnation,
            after.child_pid,
            after.child_started_at,
            after.host_started_at
        ),
        (
            before.execution_identity,
            before.runtime_incarnation,
            before.child_pid,
            before.child_started_at,
            before.host_started_at
        ),
        "target close must preserve survivor Session/incarnation/exact OS identities"
    );
    assert_restore_survivor_io(survivor_app, &survivor.session_id).await?;
    Ok(serde_json::json!({
        "window_id": window_id,
        "owner_pane_id": owner_pane_id,
        "owner_incarnation": owner_incarnation,
        "session_id": session.id,
        "processes": restored.pids,
        "public_close": "completed",
        "reader_eof_join": "completed",
        "live_agent_panes": 1,
        "live_agent_gates": 1,
        "survivor_io": "pass",
    }))
}

async fn assert_restore_survivor_io(
    app: &WindowsRealGwtFixture,
    session_id: &str,
) -> Result<(), String> {
    let mut socket = connect_saved_restore_project(app)
        .await
        .map_err(|error| format!("survivor IO connection: {error}"))?;
    // test-hygiene: allow-wall-clock-deadline real survivor shell and PTY output markers establish progress after close; the deadline only bounds OS and IPC delivery
    let deadline = Instant::now() + Duration::from_secs(30);
    let provider_window = loop {
        // test-hygiene: allow-wall-clock-deadline real survivor shell and PTY output markers establish progress after close; the deadline only bounds OS and IPC delivery
        if Instant::now() >= deadline {
            return Err("survivor live pane census timed out".into());
        }
        restore_send(&mut socket, serde_json::json!({"kind":"list_windows"})).await?;
        if let Some(event) = restore_event(&mut socket).await? {
            if event["kind"] == "window_list" {
                let windows = event["windows"]
                    .as_array()
                    .ok_or("survivor windows missing")?;
                if restore_live_agent_count(windows) != 1 {
                    return Err("survivor gated agent pane count changed".into());
                }
                if let Some(provider) = windows
                    .iter()
                    .find(|window| window["session_id"] == session_id)
                {
                    break provider["id"]
                        .as_str()
                        .ok_or("survivor exact provider window id missing")?
                        .to_string();
                }
            }
        }
    };
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let (left, right) = nonce.split_at(16);
    let input = format!("gwt-restore-probe:{}\r", serde_json::json!([left, right]));
    let marker = format!("GWT-PROVIDER-REPLY:{right}{left}");
    assert!(
        !input.contains(&marker),
        "PTY input echo must never satisfy the provider response"
    );
    restore_send(
        &mut socket,
        serde_json::json!({"kind":"terminal_input", "id":provider_window, "data":input}),
    )
    .await?;
    let mut output = String::new();
    // test-hygiene: allow-wall-clock-deadline real survivor shell and PTY output markers establish progress after close; the deadline only bounds OS and IPC delivery
    while Instant::now() < deadline {
        if let Some(event) = restore_event(&mut socket).await? {
            observe_restore_survivor_output(&event, &provider_window, &mut output)?;
            if output.contains(&marker) {
                return Ok(());
            }
        }
    }
    Err(format!(
        "survivor lost public input/output after target close: {output:?}"
    ))
}

fn observe_restore_survivor_output(
    event: &serde_json::Value,
    window: &str,
    output: &mut String,
) -> Result<(), String> {
    if event["id"] == window
        && matches!(
            event["kind"].as_str(),
            Some("terminal_output" | "terminal_snapshot")
        )
    {
        if let Some(encoded) = event["data_base64"].as_str() {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .map_err(|error| error.to_string())?;
            if event["kind"] == "terminal_snapshot" {
                output.clear();
            }
            output.push_str(&String::from_utf8_lossy(&bytes));
        }
    }
    Ok(())
}

#[test]
fn survivor_probe_accepts_snapshot_only_reply() {
    let event = |kind, id, text: &str| serde_json::json!({"kind":kind,"id":id,"data_base64":base64::engine::general_purpose::STANDARD.encode(text)});
    let mut output = "stale screen".to_string();
    observe_restore_survivor_output(
        &event("terminal_snapshot", "other", "unrelated"),
        "pane",
        &mut output,
    )
    .unwrap();
    assert_eq!(output, "stale screen");
    let reply = "GWT-PROVIDER-REPLY:rightleft";
    observe_restore_survivor_output(
        &event("terminal_snapshot", "pane", reply),
        "pane",
        &mut output,
    )
    .unwrap();
    assert_eq!(output, reply, "a snapshot replaces the previous screen");
    observe_restore_survivor_output(
        &event("terminal_output", "pane", "\r\n"),
        "pane",
        &mut output,
    )
    .unwrap();
    assert_eq!(output, format!("{reply}\r\n"));
}

/// This event is emitted only after release_descriptors and successful output
/// and status joins. terminal_status alone is intentionally insufficient: its
/// independent status watcher can publish exit before the reader reaches EOF.
fn restore_finalizer_join_completed(
    app: &WindowsRealGwtFixture,
    owner_pane_id: &str,
    incarnation: u64,
) -> bool {
    let mut pending = vec![app.home.join(".gwt")];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                pending.push(path);
            } else if path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name == "gwt.log" || name.starts_with("gwt.log."))
            {
                let Ok(log) = gwt_core::logging::read_log_file(&path) else {
                    continue;
                };
                if log.entries.iter().any(|event| {
                    event.source == "gwt.pane.teardown"
                        && event
                            .fields
                            .get("window_id")
                            .and_then(|value| value.as_str())
                            == Some(owner_pane_id)
                        && event
                            .fields
                            .get("incarnation")
                            .and_then(|value| value.as_u64())
                            == Some(incarnation)
                        && event.fields.get("stage").and_then(|value| value.as_str())
                            == Some("close_finalizer")
                        && event.fields.get("outcome").and_then(|value| value.as_str())
                            == Some("completed")
                }) {
                    return true;
                }
            }
        }
    }
    false
}

fn route_capture_path(root: &Path, route_id: &str) -> PathBuf {
    root.join("route receipts").join(format!("{route_id}.json"))
}

fn assert_canonical_route_manifest() {
    let ids = ROUTE_CASES
        .iter()
        .map(|route| route.id)
        .collect::<std::collections::HashSet<_>>();
    assert_eq!(ids.len(), ROUTE_CASES.len(), "route IDs must be unique");
}

fn runner_file_name_is(command: &str, expected: &str) -> bool {
    Path::new(command)
        .file_name()
        .is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case(expected))
}
