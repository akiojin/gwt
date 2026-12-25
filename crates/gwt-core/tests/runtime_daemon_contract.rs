use std::path::PathBuf;

use gwt_core::daemon::{
    persist_endpoint, resolve_bootstrap_action, validate_handshake, ClientFrame,
    DaemonBootstrapAction, DaemonEndpoint, DaemonFrame, DaemonStatus, HookEnvelope,
    IpcHandshakeRequest, IpcHandshakeResponse, RuntimeScope, RuntimeTarget,
    DAEMON_PROTOCOL_VERSION,
};
use serde_json::json;
use tempfile::tempdir;

#[test]
fn daemon_endpoint_path_is_scoped_by_repo_and_worktree() {
    let project_root = tempdir().unwrap();
    let scope = RuntimeScope::new(
        "repo-scope-1234",
        "worktree-scope-5678",
        project_root.path().to_path_buf(),
        RuntimeTarget::Host,
    )
    .unwrap();

    let gwt_home = tempdir().unwrap();
    let endpoint_path = scope.endpoint_path(gwt_home.path());

    assert!(endpoint_path.starts_with(
        gwt_home
            .path()
            .join("projects")
            .join("repo-scope-1234")
            .join("runtime")
            .join("daemon")
    ));
    assert_eq!(
        endpoint_path.file_name().unwrap(),
        "worktree-scope-5678.json"
    );
}

/// The descriptor carries the daemon's secret token.
#[cfg(unix)]
#[test]
fn daemon_endpoint_file_is_readable_only_by_its_owner() {
    use std::os::unix::fs::PermissionsExt;

    let project_root = tempdir().unwrap();
    let scope = RuntimeScope::new(
        "repo-scope-1234",
        "worktree-scope-5678",
        project_root.path().to_path_buf(),
        RuntimeTarget::Host,
    )
    .unwrap();
    let gwt_home = tempdir().unwrap();
    let path = scope.endpoint_path(gwt_home.path());
    let endpoint = DaemonEndpoint::new(
        scope,
        4242,
        "http://127.0.0.1:7777".into(),
        "secret-token".into(),
        "0.1.0".into(),
    );
    // A descriptor left by an earlier version is replaced, not reused.
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "{}").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();

    persist_endpoint(&path, &endpoint).unwrap();

    let mode = std::fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn bootstrap_rejects_pre_v2_endpoint_files() {
    // Locks in the v1 -> v2 protocol bump (PR #2299): an endpoint
    // file persisted by a daemon speaking the older untyped frame
    // schema (`protocol_version: 1`) must be rejected by the
    // current bootstrap path so we force a respawn instead of
    // inheriting an incompatible daemon. Without this regression
    // guard a future revert of the bump would be silent.
    let project_root = tempdir().unwrap();
    let scope = RuntimeScope::new(
        "repo-scope-1234",
        "worktree-scope-5678",
        project_root.path().to_path_buf(),
        RuntimeTarget::Host,
    )
    .unwrap();
    let gwt_home = tempdir().unwrap();

    let mut legacy = DaemonEndpoint::new(
        scope.clone(),
        4242,
        "http://127.0.0.1:7777".into(),
        "secret-token".into(),
        "0.1.0".into(),
    );
    legacy.protocol_version = 1;
    persist_endpoint(&scope.endpoint_path(gwt_home.path()), &legacy).unwrap();

    let action =
        resolve_bootstrap_action(gwt_home.path(), &scope, DAEMON_PROTOCOL_VERSION, |pid| {
            pid == 4242
        })
        .unwrap();
    assert!(
        matches!(action, DaemonBootstrapAction::Spawn { .. }),
        "expected Spawn for v1 endpoint, got: {action:?}"
    );
    // Issue #2338 AC-A: pid 4242 is alive, so the v1 descriptor is refused for
    // reuse but left in place. Whoever wrote it is still running.
    assert!(
        scope.endpoint_path(gwt_home.path()).exists(),
        "a live owner's v1 endpoint file must not be deleted by a reader"
    );
}

#[test]
fn bootstrap_reuses_live_endpoint_and_rejects_stale_or_mismatched_versions() {
    let project_root = tempdir().unwrap();
    let scope = RuntimeScope::new(
        "repo-scope-1234",
        "worktree-scope-5678",
        project_root.path().to_path_buf(),
        RuntimeTarget::Host,
    )
    .unwrap();
    let gwt_home = tempdir().unwrap();

    let endpoint = DaemonEndpoint::new(
        scope.clone(),
        4242,
        "http://127.0.0.1:7777".into(),
        "secret-token".into(),
        "0.1.0".into(),
    );
    persist_endpoint(&scope.endpoint_path(gwt_home.path()), &endpoint).unwrap();

    let reuse = resolve_bootstrap_action(gwt_home.path(), &scope, DAEMON_PROTOCOL_VERSION, |pid| {
        pid == 4242
    })
    .unwrap();
    assert_eq!(reuse, DaemonBootstrapAction::Reuse(endpoint.clone()));

    let stale =
        resolve_bootstrap_action(gwt_home.path(), &scope, DAEMON_PROTOCOL_VERSION, |_| false)
            .unwrap();
    assert!(matches!(
        stale,
        DaemonBootstrapAction::Spawn { ref endpoint_path } if endpoint_path == &scope.endpoint_path(gwt_home.path())
    ));
    assert!(!scope.endpoint_path(gwt_home.path()).exists());

    let mismatched = DaemonEndpoint {
        protocol_version: DAEMON_PROTOCOL_VERSION + 1,
        ..endpoint
    };
    persist_endpoint(&scope.endpoint_path(gwt_home.path()), &mismatched).unwrap();

    let restart =
        resolve_bootstrap_action(gwt_home.path(), &scope, DAEMON_PROTOCOL_VERSION, |pid| {
            pid == 4242
        })
        .unwrap();
    assert!(matches!(
        restart,
        DaemonBootstrapAction::Spawn { ref endpoint_path } if endpoint_path == &scope.endpoint_path(gwt_home.path())
    ));
    // Issue #2338 AC-A: the owner is still alive, so the descriptor is not
    // this caller's to delete. Not reusable is not the same as abandoned.
    assert!(scope.endpoint_path(gwt_home.path()).exists());
}

/// Issue #2338 AC-A: `daemon.status` and every other read-only resolver goes
/// through `resolve_bootstrap_action`. Deleting a live daemon's descriptor
/// because it failed one of `is_usable`'s six conditions is how "running a
/// status command broke the daemon" happened in production.
#[test]
fn resolve_bootstrap_action_keeps_a_live_owners_unusable_endpoint() {
    let gwt_home = tempdir().unwrap();
    let project_root = tempdir().unwrap();
    let scope = RuntimeScope::new(
        "repo-scope-1234",
        "worktree-scope-5678",
        project_root.path().to_path_buf(),
        RuntimeTarget::Host,
    )
    .unwrap();
    let other_scope = RuntimeScope::new(
        "repo-scope-1234",
        "worktree-scope-other",
        project_root.path().to_path_buf(),
        RuntimeTarget::Host,
    )
    .unwrap();
    let path = scope.endpoint_path(gwt_home.path());

    for unusable in [
        DaemonEndpoint {
            protocol_version: DAEMON_PROTOCOL_VERSION + 1,
            ..DaemonEndpoint::new(
                scope.clone(),
                4242,
                "live-daemon.sock".into(),
                "live-token".into(),
                "live-daemon".into(),
            )
        },
        DaemonEndpoint::new(
            other_scope.clone(),
            4242,
            "live-daemon.sock".into(),
            "live-token".into(),
            "live-daemon".into(),
        ),
    ] {
        persist_endpoint(&path, &unusable).unwrap();
        let action =
            resolve_bootstrap_action(gwt_home.path(), &scope, DAEMON_PROTOCOL_VERSION, |pid| {
                pid == 4242
            })
            .unwrap();
        assert!(matches!(action, DaemonBootstrapAction::Spawn { .. }));
        assert!(
            path.exists(),
            "a descriptor owned by live pid 4242 must survive resolution: {unusable:?}"
        );
    }
}

#[test]
fn authenticated_handshake_accepts_matching_contract_and_rejects_mismatch() {
    let project_root = tempdir().unwrap();
    let scope = RuntimeScope::new(
        "repo-scope-1234",
        "worktree-scope-5678",
        project_root.path().to_path_buf(),
        RuntimeTarget::Host,
    )
    .unwrap();
    let endpoint = DaemonEndpoint::new(
        scope.clone(),
        4242,
        "http://127.0.0.1:7777".into(),
        "secret-token".into(),
        "0.1.0".into(),
    );

    let request = IpcHandshakeRequest {
        protocol_version: DAEMON_PROTOCOL_VERSION,
        auth_token: "secret-token".into(),
        scope,
    };
    let response = IpcHandshakeResponse {
        protocol_version: DAEMON_PROTOCOL_VERSION,
        daemon_version: "0.1.0".into(),
        accepted: true,
        rejection_reason: None,
    };
    validate_handshake(&endpoint, &request, &response).unwrap();

    let bad_token = IpcHandshakeRequest {
        auth_token: "wrong-token".into(),
        ..request.clone()
    };
    assert!(validate_handshake(&endpoint, &bad_token, &response)
        .unwrap_err()
        .to_string()
        .contains("token"));

    let bad_request_protocol = IpcHandshakeRequest {
        protocol_version: DAEMON_PROTOCOL_VERSION + 1,
        ..request.clone()
    };
    assert!(
        validate_handshake(&endpoint, &bad_request_protocol, &response)
            .unwrap_err()
            .to_string()
            .contains("protocol")
    );

    let bad_response_protocol = IpcHandshakeResponse {
        protocol_version: DAEMON_PROTOCOL_VERSION + 1,
        ..response
    };
    assert!(
        validate_handshake(&endpoint, &request, &bad_response_protocol)
            .unwrap_err()
            .to_string()
            .contains("protocol")
    );
}

#[test]
fn runtime_scope_rejects_empty_repo_hash() {
    let project_root = tempdir().unwrap();
    let err = RuntimeScope::new(
        "",
        "worktree-scope-5678",
        project_root.path().to_path_buf(),
        RuntimeTarget::Host,
    )
    .unwrap_err();
    assert!(err.to_string().contains("repo_hash"));
}

#[test]
fn runtime_scope_rejects_empty_worktree_hash() {
    let project_root = tempdir().unwrap();
    let err = RuntimeScope::new(
        "repo-scope-1234",
        "  ",
        project_root.path().to_path_buf(),
        RuntimeTarget::Host,
    )
    .unwrap_err();
    assert!(err.to_string().contains("worktree_hash"));
}

#[test]
fn runtime_scope_rejects_relative_project_root() {
    let err = RuntimeScope::new(
        "repo-scope-1234",
        "worktree-scope-5678",
        PathBuf::from("relative/path"),
        RuntimeTarget::Host,
    )
    .unwrap_err();
    assert!(err.to_string().contains("absolute"));
}

#[test]
fn daemon_endpoint_is_usable_returns_false_for_mismatched_protocol() {
    let project_root = tempdir().unwrap();
    let scope = RuntimeScope::new(
        "repo-scope-1234",
        "worktree-scope-5678",
        project_root.path().to_path_buf(),
        RuntimeTarget::Host,
    )
    .unwrap();
    let endpoint = DaemonEndpoint::new(
        scope.clone(),
        4242,
        "http://127.0.0.1:7777".into(),
        "secret-token".into(),
        "0.1.0".into(),
    );
    assert!(!endpoint.is_usable(&scope, DAEMON_PROTOCOL_VERSION + 1, |_| true));
}

#[test]
fn daemon_endpoint_is_usable_returns_false_for_empty_bind() {
    let project_root = tempdir().unwrap();
    let scope = RuntimeScope::new(
        "repo-scope-1234",
        "worktree-scope-5678",
        project_root.path().to_path_buf(),
        RuntimeTarget::Host,
    )
    .unwrap();
    let endpoint = DaemonEndpoint::new(
        scope.clone(),
        4242,
        "  ".into(),
        "secret-token".into(),
        "0.1.0".into(),
    );
    assert!(!endpoint.is_usable(&scope, DAEMON_PROTOCOL_VERSION, |_| true));
}

#[test]
fn daemon_endpoint_is_usable_returns_false_for_empty_auth_token() {
    let project_root = tempdir().unwrap();
    let scope = RuntimeScope::new(
        "repo-scope-1234",
        "worktree-scope-5678",
        project_root.path().to_path_buf(),
        RuntimeTarget::Host,
    )
    .unwrap();
    let endpoint = DaemonEndpoint::new(
        scope.clone(),
        4242,
        "http://127.0.0.1:7777".into(),
        String::new(),
        "0.1.0".into(),
    );
    assert!(!endpoint.is_usable(&scope, DAEMON_PROTOCOL_VERSION, |_| true));
}

#[test]
fn daemon_endpoint_is_usable_returns_false_for_dead_process() {
    let project_root = tempdir().unwrap();
    let scope = RuntimeScope::new(
        "repo-scope-1234",
        "worktree-scope-5678",
        project_root.path().to_path_buf(),
        RuntimeTarget::Host,
    )
    .unwrap();
    let endpoint = DaemonEndpoint::new(
        scope.clone(),
        4242,
        "http://127.0.0.1:7777".into(),
        "secret-token".into(),
        "0.1.0".into(),
    );
    assert!(!endpoint.is_usable(&scope, DAEMON_PROTOCOL_VERSION, |_| false));
}

#[test]
fn validate_handshake_rejects_scope_mismatch() {
    let project_a = tempdir().unwrap();
    let project_b = tempdir().unwrap();
    let scope_a = RuntimeScope::new(
        "repo-scope-1234",
        "worktree-scope-5678",
        project_a.path().to_path_buf(),
        RuntimeTarget::Host,
    )
    .unwrap();
    let scope_b = RuntimeScope::new(
        "repo-scope-9999",
        "worktree-scope-0000",
        project_b.path().to_path_buf(),
        RuntimeTarget::Host,
    )
    .unwrap();
    let endpoint = DaemonEndpoint::new(
        scope_a,
        4242,
        "http://127.0.0.1:7777".into(),
        "secret-token".into(),
        "0.1.0".into(),
    );
    let request = IpcHandshakeRequest {
        protocol_version: DAEMON_PROTOCOL_VERSION,
        auth_token: "secret-token".into(),
        scope: scope_b,
    };
    let response = IpcHandshakeResponse {
        protocol_version: DAEMON_PROTOCOL_VERSION,
        daemon_version: "0.1.0".into(),
        accepted: true,
        rejection_reason: None,
    };
    assert!(validate_handshake(&endpoint, &request, &response)
        .unwrap_err()
        .to_string()
        .contains("scope"));
}

#[test]
fn validate_handshake_rejects_with_reason() {
    let project_root = tempdir().unwrap();
    let scope = RuntimeScope::new(
        "repo-scope-1234",
        "worktree-scope-5678",
        project_root.path().to_path_buf(),
        RuntimeTarget::Host,
    )
    .unwrap();
    let endpoint = DaemonEndpoint::new(
        scope.clone(),
        4242,
        "http://127.0.0.1:7777".into(),
        "secret-token".into(),
        "0.1.0".into(),
    );
    let request = IpcHandshakeRequest {
        protocol_version: DAEMON_PROTOCOL_VERSION,
        auth_token: "secret-token".into(),
        scope,
    };
    let response = IpcHandshakeResponse {
        protocol_version: DAEMON_PROTOCOL_VERSION,
        daemon_version: "0.1.0".into(),
        accepted: false,
        rejection_reason: Some("version too old".into()),
    };
    let err = validate_handshake(&endpoint, &request, &response)
        .unwrap_err()
        .to_string();
    assert!(err.contains("rejected"));
    assert!(err.contains("version too old"));
}

#[test]
fn validate_handshake_rejects_without_reason() {
    let project_root = tempdir().unwrap();
    let scope = RuntimeScope::new(
        "repo-scope-1234",
        "worktree-scope-5678",
        project_root.path().to_path_buf(),
        RuntimeTarget::Host,
    )
    .unwrap();
    let endpoint = DaemonEndpoint::new(
        scope.clone(),
        4242,
        "http://127.0.0.1:7777".into(),
        "secret-token".into(),
        "0.1.0".into(),
    );
    let request = IpcHandshakeRequest {
        protocol_version: DAEMON_PROTOCOL_VERSION,
        auth_token: "secret-token".into(),
        scope,
    };
    let response = IpcHandshakeResponse {
        protocol_version: DAEMON_PROTOCOL_VERSION,
        daemon_version: "0.1.0".into(),
        accepted: false,
        rejection_reason: None,
    };
    let err = validate_handshake(&endpoint, &request, &response)
        .unwrap_err()
        .to_string();
    assert!(err.contains("unknown rejection"));
}

#[test]
fn resolve_bootstrap_action_spawns_when_endpoint_file_missing() {
    let gwt_home = tempdir().unwrap();
    let project_root = tempdir().unwrap();
    let scope = RuntimeScope::new(
        "repo-scope-1234",
        "worktree-scope-5678",
        project_root.path().to_path_buf(),
        RuntimeTarget::Host,
    )
    .unwrap();
    let result =
        resolve_bootstrap_action(gwt_home.path(), &scope, DAEMON_PROTOCOL_VERSION, |_| true)
            .unwrap();
    assert!(matches!(result, DaemonBootstrapAction::Spawn { .. }));
}

#[test]
fn resolve_bootstrap_action_spawns_when_endpoint_is_malformed() {
    let gwt_home = tempdir().unwrap();
    let project_root = tempdir().unwrap();
    let scope = RuntimeScope::new(
        "repo-scope-1234",
        "worktree-scope-5678",
        project_root.path().to_path_buf(),
        RuntimeTarget::Host,
    )
    .unwrap();
    let ep_path = scope.endpoint_path(gwt_home.path());
    std::fs::create_dir_all(ep_path.parent().unwrap()).unwrap();
    std::fs::write(&ep_path, b"not-json").unwrap();

    let result =
        resolve_bootstrap_action(gwt_home.path(), &scope, DAEMON_PROTOCOL_VERSION, |_| true)
            .unwrap();
    assert!(matches!(result, DaemonBootstrapAction::Spawn { .. }));
    assert!(!ep_path.exists());
}

#[test]
fn resolve_bootstrap_action_rejects_pre_materializer_protocol_endpoint() {
    let gwt_home = tempdir().unwrap();
    let project_root = tempdir().unwrap();
    let scope = RuntimeScope::new(
        "repo-scope-1234",
        "worktree-scope-5678",
        project_root.path().to_path_buf(),
        RuntimeTarget::Host,
    )
    .unwrap();
    let path = scope.endpoint_path(gwt_home.path());
    let mut old_endpoint = DaemonEndpoint::new(
        scope.clone(),
        4242,
        "old-daemon.sock".into(),
        "old-token".into(),
        "old-daemon".into(),
    );
    old_endpoint.protocol_version = 2;
    persist_endpoint(&path, &old_endpoint).unwrap();

    let result =
        resolve_bootstrap_action(gwt_home.path(), &scope, DAEMON_PROTOCOL_VERSION, |pid| {
            pid == 4242
        })
        .unwrap();

    assert!(matches!(result, DaemonBootstrapAction::Spawn { .. }));
    // Issue #2338 AC-A: "must not be reused" never meant "must be deleted".
    // Pid 4242 is alive here, so the descriptor stays where its owner put it.
    assert!(
        path.exists(),
        "a live owner's old-protocol endpoint must not be deleted"
    );
}

/// Issue #2338 AC-D: past-generation descriptors accumulate forever because
/// the only removal path is "the caller that tried to resolve this exact one".
/// A production machine held 746 of them. The sweep must be provably safe:
/// nothing whose owner might still be serving is touched.
#[test]
fn sweep_dead_endpoints_removes_only_provably_abandoned_descriptors() {
    let gwt_home = tempdir().unwrap();
    let project_root = tempdir().unwrap();
    let scope = RuntimeScope::new(
        "repo-scope-1234",
        "worktree-scope-5678",
        project_root.path().to_path_buf(),
        RuntimeTarget::Host,
    )
    .unwrap();
    let daemon_dir = scope.daemon_dir(gwt_home.path());
    std::fs::create_dir_all(&daemon_dir).unwrap();

    let descriptor = |pid: u32, bind: &str| {
        DaemonEndpoint::new(
            scope.clone(),
            pid,
            bind.to_string(),
            "token".into(),
            "test-daemon".into(),
        )
    };
    let live = daemon_dir.join("live.json");
    let front_door_sentinel = daemon_dir.join("sentinel.json");
    let dead_but_served = daemon_dir.join("dead-served.json");
    let dead_socket_leftover = daemon_dir.join("dead-leftover.json");
    let pidless = daemon_dir.join("pidless.json");
    let malformed = daemon_dir.join("malformed.json");
    let unrelated = daemon_dir.join("notes.txt");
    persist_endpoint(&live, &descriptor(4242, "/tmp/live.sock")).unwrap();
    persist_endpoint(
        &front_door_sentinel,
        &descriptor(8741, "internal://gwt-front-door"),
    )
    .unwrap();
    persist_endpoint(&dead_but_served, &descriptor(8742, "/tmp/served.sock")).unwrap();
    persist_endpoint(
        &dead_socket_leftover,
        &descriptor(8743, "/tmp/leftover.sock"),
    )
    .unwrap();
    persist_endpoint(&pidless, &descriptor(0, "/tmp/pidless.sock")).unwrap();
    std::fs::write(&malformed, b"not-json").unwrap();
    std::fs::write(&unrelated, b"keep me").unwrap();

    let removed = gwt_core::daemon::sweep_dead_endpoints(
        &daemon_dir,
        |pid| pid == 4242,
        |bind| bind == "/tmp/served.sock",
    )
    .unwrap();

    assert!(live.exists(), "a live owner's descriptor must survive");
    assert!(
        dead_but_served.exists(),
        "something still answers on this bind; the recorded pid is not proof of abandonment"
    );
    assert!(
        malformed.exists(),
        "an unreadable descriptor names no owner, so abandonment cannot be proven"
    );
    assert!(unrelated.exists(), "non-descriptor files are not ours");
    assert!(!front_door_sentinel.exists());
    assert!(!dead_socket_leftover.exists());
    assert!(!pidless.exists());
    let mut removed = removed;
    removed.sort();
    let mut expected = vec![
        dead_socket_leftover.clone(),
        pidless.clone(),
        front_door_sentinel.clone(),
    ];
    expected.sort();
    assert_eq!(removed, expected);
}

#[test]
fn sweep_dead_endpoints_is_a_no_op_when_the_daemon_directory_is_absent() {
    let gwt_home = tempdir().unwrap();
    let project_root = tempdir().unwrap();
    let scope = RuntimeScope::new(
        "repo-scope-1234",
        "worktree-scope-5678",
        project_root.path().to_path_buf(),
        RuntimeTarget::Host,
    )
    .unwrap();
    let removed = gwt_core::daemon::sweep_dead_endpoints(
        &scope.daemon_dir(gwt_home.path()),
        |_| false,
        |_| false,
    )
    .unwrap();
    assert!(removed.is_empty());
}

#[test]
fn persist_endpoint_round_trips_through_file_system() {
    let gwt_home = tempdir().unwrap();
    let project_root = tempdir().unwrap();
    let scope = RuntimeScope::new(
        "repo-scope-1234",
        "worktree-scope-5678",
        project_root.path().to_path_buf(),
        RuntimeTarget::Host,
    )
    .unwrap();
    let endpoint = DaemonEndpoint::new(
        scope.clone(),
        4242,
        "http://127.0.0.1:7777".into(),
        "secret-token".into(),
        "0.1.0".into(),
    );
    let path = scope.endpoint_path(gwt_home.path());
    persist_endpoint(&path, &endpoint).unwrap();

    let content = std::fs::read_to_string(&path).unwrap();
    let loaded: DaemonEndpoint = serde_json::from_str(&content).unwrap();
    assert_eq!(loaded.pid, 4242);
    assert_eq!(loaded.bind, "http://127.0.0.1:7777");
    assert_eq!(loaded.auth_token, "secret-token");
}

#[test]
fn client_frame_hook_round_trips_through_json() {
    let project_root = tempdir().unwrap();
    let scope = RuntimeScope::new(
        "repo-scope-1234",
        "worktree-scope-5678",
        project_root.path().to_path_buf(),
        RuntimeTarget::Host,
    )
    .unwrap();
    let envelope = HookEnvelope {
        protocol_version: DAEMON_PROTOCOL_VERSION,
        scope,
        hook_name: "pre-command".into(),
        session_id: Some("sess-1".into()),
        cwd: PathBuf::from(project_root.path()),
        payload: json!({"command": "codex"}),
    };

    let frame = ClientFrame::Hook(envelope);
    let json_value = serde_json::to_value(&frame).unwrap();
    assert_eq!(json_value["type"], "hook");
    assert_eq!(json_value["hook_name"], "pre-command");
    assert_eq!(json_value["payload"]["command"], "codex");

    let round_trip: ClientFrame = serde_json::from_value(json_value).unwrap();
    assert_eq!(round_trip, frame);
}

#[test]
fn client_frame_subscribe_serializes_channel_list() {
    let frame = ClientFrame::Subscribe {
        channels: vec!["board".to_string(), "runtime-status".to_string()],
        gui_window: false,
    };
    let json_value = serde_json::to_value(&frame).unwrap();
    assert_eq!(json_value["type"], "subscribe");
    assert_eq!(json_value["channels"][0], "board");
    assert_eq!(json_value["channels"][1], "runtime-status");
    assert!(json_value.get("gui_window").is_none());

    let round_trip: ClientFrame = serde_json::from_value(json_value).unwrap();
    assert_eq!(round_trip, frame);
    let legacy: ClientFrame = serde_json::from_value(json!({
        "type": "subscribe",
        "channels": ["board", "runtime-status"]
    }))
    .unwrap();
    assert_eq!(legacy, frame);
}

#[test]
fn client_frame_materializer_subscribe_is_distinct_from_observer_subscribe() {
    let frame = ClientFrame::SubscribeMaterializer {
        channels: vec!["issue_monitor".to_string()],
    };
    let json_value = serde_json::to_value(&frame).unwrap();
    assert_eq!(json_value["type"], "subscribe_materializer");
    assert_eq!(json_value["channels"][0], "issue_monitor");

    let round_trip: ClientFrame = serde_json::from_value(json_value).unwrap();
    assert_eq!(round_trip, frame);
}

#[test]
fn client_frame_publish_round_trips_payload() {
    let frame = ClientFrame::Publish {
        channel: "board".to_string(),
        payload: json!({"entries": 7, "last_seq": 42}),
    };
    let json_value = serde_json::to_value(&frame).unwrap();
    assert_eq!(json_value["type"], "publish");
    assert_eq!(json_value["channel"], "board");
    assert_eq!(json_value["payload"]["entries"], 7);
    assert_eq!(json_value["payload"]["last_seq"], 42);

    let round_trip: ClientFrame = serde_json::from_value(json_value).unwrap();
    assert_eq!(round_trip, frame);
}

#[test]
fn daemon_frame_ack_serializes_to_canonical_shape() {
    let frame = DaemonFrame::Ack;
    let json_value = serde_json::to_value(&frame).unwrap();
    assert_eq!(json_value["type"], "ack");
    let round_trip: DaemonFrame = serde_json::from_value(json_value).unwrap();
    assert_eq!(round_trip, frame);
}

#[test]
fn daemon_frame_event_carries_channel_and_payload() {
    let frame = DaemonFrame::Event {
        channel: "board".to_string(),
        payload: json!({"entries": 3}),
    };
    let json_value = serde_json::to_value(&frame).unwrap();
    assert_eq!(json_value["type"], "event");
    assert_eq!(json_value["channel"], "board");
    assert_eq!(json_value["payload"]["entries"], 3);
    let round_trip: DaemonFrame = serde_json::from_value(json_value).unwrap();
    assert_eq!(round_trip, frame);
}

#[test]
fn daemon_frame_error_serializes_message() {
    let frame = DaemonFrame::Error {
        message: "unknown frame type".to_string(),
    };
    let json_value = serde_json::to_value(&frame).unwrap();
    assert_eq!(json_value["type"], "error");
    assert_eq!(json_value["message"], "unknown frame type");
    let round_trip: DaemonFrame = serde_json::from_value(json_value).unwrap();
    assert_eq!(round_trip, frame);
}

#[test]
fn client_frame_status_serializes_to_canonical_shape() {
    let frame = ClientFrame::Status;
    let json_value = serde_json::to_value(&frame).unwrap();
    assert_eq!(json_value["type"], "status");
    let round_trip: ClientFrame = serde_json::from_value(json_value).unwrap();
    assert_eq!(round_trip, frame);
}

#[test]
fn daemon_frame_status_carries_uptime_and_channel_count() {
    let frame = DaemonFrame::Status(DaemonStatus {
        protocol_version: DAEMON_PROTOCOL_VERSION,
        daemon_version: "9.14.0".to_string(),
        uptime_seconds: 42,
        broadcast_channels: 3,
        connections: 2,
        issue_monitor: None,
    });
    let json_value = serde_json::to_value(&frame).unwrap();
    assert_eq!(json_value["type"], "status");
    assert_eq!(json_value["protocol_version"], DAEMON_PROTOCOL_VERSION);
    assert_eq!(json_value["daemon_version"], "9.14.0");
    assert_eq!(json_value["uptime_seconds"], 42);
    assert_eq!(json_value["broadcast_channels"], 3);
    assert_eq!(json_value["connections"], 2);
    let round_trip: DaemonFrame = serde_json::from_value(json_value).unwrap();
    assert_eq!(round_trip, frame);
}

#[test]
fn daemon_status_connections_field_defaults_to_zero_when_missing() {
    // Older daemons may not include `connections` in their wire form;
    // serde must treat the missing field as 0 to keep forward-compat
    // working for clients reading from a daemon that predates the
    // counter.
    let json_value = json!({
        "type": "status",
        "protocol_version": DAEMON_PROTOCOL_VERSION,
        "daemon_version": "old",
        "uptime_seconds": 1,
        "broadcast_channels": 0,
    });
    let frame: DaemonFrame = serde_json::from_value(json_value).unwrap();
    match frame {
        DaemonFrame::Status(status) => {
            assert_eq!(status.connections, 0);
            assert!(status.issue_monitor.is_none());
        }
        other => panic!("expected Status frame, got: {other:?}"),
    }
}

#[test]
fn hook_envelope_serializes_runtime_scope_and_payload() {
    let project_root = tempdir().unwrap();
    let scope = RuntimeScope::new(
        "repo-scope-1234",
        "worktree-scope-5678",
        project_root.path().to_path_buf(),
        RuntimeTarget::Host,
    )
    .unwrap();
    let envelope = HookEnvelope {
        protocol_version: DAEMON_PROTOCOL_VERSION,
        scope,
        hook_name: "pre-command".into(),
        session_id: Some("session-123".into()),
        cwd: PathBuf::from(project_root.path()),
        payload: json!({
            "event": "agent-started",
            "command": "codex"
        }),
    };

    let json = serde_json::to_value(&envelope).unwrap();
    assert_eq!(json["hook_name"], "pre-command");
    assert_eq!(json["payload"]["event"], "agent-started");
    assert_eq!(json["scope"]["repo_hash"], "repo-scope-1234");
    assert_eq!(json["scope"]["worktree_hash"], "worktree-scope-5678");
}

// Issue #4038 (AC-6): a live daemon left behind by a previous gwt build must
// not be adopted after an update. The version-aware bootstrap resolver names
// it for retirement instead of reusing it; the descriptor stays because its
// owner is alive (Issue #2338 AC-A).
#[test]
fn bootstrap_retires_a_live_daemon_of_another_version_instead_of_reusing_it() {
    let project_root = tempdir().unwrap();
    let scope = RuntimeScope::new(
        "repo-scope-1234",
        "worktree-scope-5678",
        project_root.path().to_path_buf(),
        RuntimeTarget::Host,
    )
    .unwrap();
    let gwt_home = tempdir().unwrap();
    let endpoint = DaemonEndpoint::new(
        scope.clone(),
        4242,
        "http://127.0.0.1:7777".into(),
        "secret-token".into(),
        "9.30.0".into(),
    );
    persist_endpoint(&scope.endpoint_path(gwt_home.path()), &endpoint).unwrap();

    let stale = gwt_core::daemon::resolve_bootstrap_action_for_version(
        gwt_home.path(),
        &scope,
        DAEMON_PROTOCOL_VERSION,
        "9.31.0",
        |pid| pid == 4242,
    )
    .unwrap();
    assert_eq!(
        stale,
        DaemonBootstrapAction::RetireStaleVersion {
            endpoint: endpoint.clone()
        }
    );
    assert!(
        scope.endpoint_path(gwt_home.path()).exists(),
        "a live owner's descriptor is never deleted by a reader"
    );

    let same = gwt_core::daemon::resolve_bootstrap_action_for_version(
        gwt_home.path(),
        &scope,
        DAEMON_PROTOCOL_VERSION,
        "v9.30.0",
        |pid| pid == 4242,
    )
    .unwrap();
    assert_eq!(same, DaemonBootstrapAction::Reuse(endpoint));

    let dead = gwt_core::daemon::resolve_bootstrap_action_for_version(
        gwt_home.path(),
        &scope,
        DAEMON_PROTOCOL_VERSION,
        "9.31.0",
        |_| false,
    )
    .unwrap();
    assert!(
        matches!(dead, DaemonBootstrapAction::Spawn { .. }),
        "a dead stale-version daemon is simply replaced: {dead:?}"
    );
}

#[test]
fn daemon_endpoint_preserves_startup_intent_and_defaults_legacy_to_standalone() {
    let root = tempdir().unwrap();
    let scope = RuntimeScope::new(
        "abcdef0123456789",
        "feedfacecafebeef",
        root.path().to_path_buf(),
        RuntimeTarget::Host,
    )
    .unwrap();
    let endpoint = DaemonEndpoint::new(
        scope,
        42,
        "fixture.sock".into(),
        "token".into(),
        "test".into(),
    );
    let mut legacy = serde_json::to_value(&endpoint).unwrap();
    legacy.as_object_mut().unwrap().remove("startup_intent");
    let decoded: DaemonEndpoint = serde_json::from_value(legacy.clone()).unwrap();
    assert_eq!(
        serde_json::to_value(decoded).unwrap()["startup_intent"],
        "standalone"
    );
    legacy["startup_intent"] = json!("gui_managed");
    let decoded: DaemonEndpoint = serde_json::from_value(legacy).unwrap();
    assert_eq!(
        serde_json::to_value(decoded).unwrap()["startup_intent"],
        "gui_managed"
    );
}
