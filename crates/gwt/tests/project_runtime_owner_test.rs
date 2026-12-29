#![cfg(unix)]
use gwt_core::daemon::{RuntimeScope, RuntimeTarget};
use serde_json::{json, Value};
use std::{
    fs,
    io::Write,
    process::Stdio,
    time::{Duration, Instant},
};

struct ChildGuard(std::process::Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct RealOwnerFixture {
    _temp: tempfile::TempDir,
    home: std::path::PathBuf,
    repo: std::path::PathBuf,
    scope: RuntimeScope,
    endpoint_path: std::path::PathBuf,
    child: ChildGuard,
    endpoint: Value,
    deadline: Instant,
}
impl RealOwnerFixture {
    fn start(startup_intent: Option<gwt_core::daemon::DaemonStartIntent>) -> Self {
        Self::start_with_settings(startup_intent, "")
    }

    fn start_with_settings(
        startup_intent: Option<gwt_core::daemon::DaemonStartIntent>,
        settings: &str,
    ) -> Self {
        let temp = gwt_core::test_support::socket_tempdir().unwrap();
        let home = temp.path().join("home");
        let repo = temp.path().join("repo");
        fs::create_dir_all(home.join(".gwt")).unwrap();
        fs::create_dir_all(&repo).unwrap();
        if !settings.is_empty() {
            fs::write(home.join(".gwt/config.toml"), settings).unwrap();
        }
        assert!(gwt_core::process::hidden_command("git")
            .args(["init", "-q", "-b", "main"])
            .current_dir(&repo)
            .status()
            .unwrap()
            .success());
        assert!(gwt_core::process::hidden_command("git")
            .args([
                "-c",
                "user.name=owner fixture",
                "-c",
                "user.email=owner@example.invalid",
                "commit",
                "--allow-empty",
                "-qm",
                "fixture"
            ])
            .current_dir(&repo)
            .status()
            .unwrap()
            .success());
        assert!(gwt_core::process::hidden_command("git")
            .args([
                "remote",
                "add",
                "origin",
                "https://github.com/example/owner-runtime-fixture.git"
            ])
            .current_dir(&repo)
            .status()
            .unwrap()
            .success());
        let scope = RuntimeScope::from_project_root(&repo, RuntimeTarget::Host).unwrap();
        {
            let _home = gwt_core::test_support::ScopedGwtHome::set(&home);
            gwt::project_runtime::test_support::seed_actual_project_view(&repo).unwrap();
        }
        let path = scope.endpoint_path(&home.join(".gwt"));
        let (child, endpoint, deadline) = Self::spawn_daemon(&home, &repo, &path, startup_intent);
        Self {
            _temp: temp,
            home,
            repo,
            scope,
            endpoint_path: path,
            child,
            endpoint,
            deadline,
        }
    }

    /// What the owners of this project said, for a failure to tell its reason.
    fn owner_log(&self) -> String {
        let mut said = fs::read_to_string(self.home.join("daemon.stderr")).unwrap_or_default();
        let mut dirs = vec![self.home.join(".gwt")];
        while let Some(dir) = dirs.pop() {
            for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    dirs.push(path);
                } else if path.to_string_lossy().contains("log") {
                    let text = fs::read_to_string(&path).unwrap_or_default();
                    for line in text
                        .lines()
                        .filter(|line| line.contains("gwt.owner.recovery"))
                    {
                        said.push_str(line);
                        said.push('\n');
                    }
                }
            }
        }
        said
    }

    /// Start the owner that follows one that is gone.
    fn restart(&mut self, startup_intent: Option<gwt_core::daemon::DaemonStartIntent>) {
        (self.child, self.endpoint, self.deadline) =
            Self::spawn_daemon(&self.home, &self.repo, &self.endpoint_path, startup_intent);
    }

    /// Ask for a daemon, without waiting until it serves.
    fn command(
        home: &std::path::Path,
        repo: &std::path::Path,
        startup_intent: Option<gwt_core::daemon::DaemonStartIntent>,
    ) -> ChildGuard {
        let mut command = gwt_core::process::hidden_command(env!("CARGO_BIN_EXE_gwtd"));
        command
            .stdin(Stdio::piped())
            .current_dir(repo)
            .env("HOME", home)
            .env("USERPROFILE", home)
            .stdout(Stdio::null())
            .stderr(Stdio::from(
                fs::File::create(home.join("daemon.stderr")).unwrap(),
            ));
        for key in [
            "GWT_HOME",
            "GWT_PROJECT_ROOT",
            "GWT_REPO_HASH",
            "GWT_SESSION_ID",
            "GWT_SESSION_KIND",
            "GWT_SESSION_RUNTIME_PATH",
            "GWT_WORKTREE_HASH",
            "GWT_DAEMON_SOCKET_DIR",
        ] {
            command.env_remove(key);
        }
        // Issue #7204 (SPEC #4740): these tests are about the owner runtime,
        // not how fast `gwtd` takes its startup lease. A loaded runner spent
        // the 250 ms prefs budget before the uncontended lease lock was taken,
        // so pin that budget for the child; load mode stays inherited.
        command.env(
            "GWT_TEST_BUDGET_ISSUE_MONITOR_PREFS_MS",
            gwt_core::deadline_budget::HANG_GUARD
                .as_millis()
                .to_string(),
        );
        let mut child = ChildGuard(command.spawn().unwrap());
        child
        .0
        .stdin
        .take()
        .unwrap()
        .write_all(format!("{}\n", json!({"schema_version":1,"operation":"daemon.start","params":startup_intent.map(|intent| json!({"startup_intent":intent})).unwrap_or(json!({}))})).as_bytes())
        .unwrap();
        child
    }

    fn spawn_daemon(
        home: &std::path::Path,
        repo: &std::path::Path,
        path: &std::path::Path,
        startup_intent: Option<gwt_core::daemon::DaemonStartIntent>,
    ) -> (ChildGuard, Value, Instant) {
        let child = Self::command(home, repo, startup_intent);
        let deadline = Instant::now() + Duration::from_secs(15); // test-hygiene: allow-wall-clock-deadline Bounds observable process or IPC progress; success depends on the actual owner receipt.
        let endpoint: Value = loop {
            if let Ok(bytes) = fs::read(path) {
                if let Ok(value) = serde_json::from_slice::<Value>(&bytes) {
                    // A killed owner leaves its endpoint behind.
                    if value["pid"] == child.0.id() {
                        break value;
                    }
                }
            }
            assert!(
                Instant::now() < deadline, // test-hygiene: allow-wall-clock-deadline Bounds observable process or IPC progress; success depends on the actual owner receipt.
                "daemon did not publish endpoint: {:?}; expected {}",
                fs::read_to_string(home.join("daemon.stderr")),
                path.display()
            );
            std::thread::sleep(Duration::from_millis(100));
        };
        (child, endpoint, deadline)
    }
}

#[test]
fn real_daemon_owns_shell_input_snapshot_resize_and_exact_close() {
    let fixture = RealOwnerFixture::start(None);
    let RealOwnerFixture {
        _temp,
        home,
        repo,
        scope,
        child,
        endpoint,
        deadline,
        ..
    } = fixture;
    assert_eq!(endpoint["startup_intent"], "standalone");
    let url = endpoint["project_transport_url"]
        .as_str()
        .expect("daemon must publish its project owner transport");
    let token = endpoint["auth_token"].as_str().unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let client = reqwest::Client::new();
        let send = |token: String, request: Value| { let client = client.clone(); let url = url.to_string(); async move {
            client.post(format!("{url}/private/project/command")).bearer_auth(token).json(&request).send().await.unwrap()
        }};
        let request = |command| json!({"project_key":scope.repo_hash,"command":command});
        let owned_id = format!("{}::owned", scope.repo_hash);
        assert_eq!(send("wrong".into(), request(json!({"type":"health"}))).await.status(), 401);
        let launched: Value = send(token.into(), request(json!({"type":"launch_shell","id":owned_id,"command":"/bin/sh","args":["-c","read line; printf 'owner-output:%s\\n' \"$line\"; read end"],"cols":80,"rows":24}))).await.json().await.unwrap();
        let incarnation = launched["incarnation"].as_u64().unwrap();
        let pid = launched["child_pid"].as_u64().unwrap() as u32;
        assert_ne!(pid, std::process::id()); assert_ne!(pid, child.0.id());
        let parent = gwt_core::process::hidden_command("ps").args(["-o", "ppid=", "-p", &pid.to_string()]).output().unwrap();
        assert!(parent.status.success());
        assert_eq!(String::from_utf8(parent.stdout).unwrap().trim().parse::<u32>().unwrap(), child.0.id(), "physical PTY process must be a child of the actual daemon");
        let exact = |kind: &str| json!({"type":kind,"id":owned_id,"incarnation":incarnation});
        let mut resize = exact("resize"); resize["cols"] = json!(100); resize["rows"] = json!(30);
        assert!(send(token.into(), request(resize)).await.status().is_success());
        let mut input = exact("input"); input["data"] = json!(b"hello\n".to_vec());
        assert!(send(token.into(), request(input)).await.status().is_success());
        loop {
            let snapshot: Value = send(token.into(), request(exact("snapshot"))).await.json().await.unwrap();
            if snapshot["screen"].as_str().unwrap().contains("owner-output:hello") { break; }
            assert!(Instant::now() < deadline, "PTY output missing"); tokio::time::sleep(Duration::from_millis(100)).await; // test-hygiene: allow-wall-clock-deadline Bounds observable process or IPC progress; success depends on the actual owner receipt.
        }
        let mut stale = exact("close"); stale["incarnation"] = json!(incarnation + 1);
        assert_eq!(send(token.into(), request(stale)).await.status(), 409);
        assert!(gwt::process::is_process_alive(pid));
        assert!(send(token.into(), request(exact("close"))).await.status().is_success());
        assert!(!gwt::process::is_process_alive(pid), "close must reap owned child before acknowledgement");
        let mut config = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Custom("owner-fixture".into()))
            .working_dir(&repo).branch("main").base_branch("main").build();
        config.command = "/bin/sh".into();
        config.args = vec!["-c".into(), "read line; printf 'agent-reply:%s\\n' \"$line\"; read end".into()];
        config.linked_issue_number = Some(42);
        config.explicit_follow_up = true;
        let response = send(token.into(), request(json!({"type":"launch_agent","id":format!("{}::agent",scope.repo_hash),"operation_id":"real-bound-launch","tab_id":scope.repo_hash,"config":config,"cols":80,"rows":24}))).await;
        let status = response.status();
        let text = response.text().await.unwrap();
        assert!(status.is_success(), "bound launch failed: {status} {text}");
        let launched: Value = serde_json::from_str(&text).unwrap();
        let incarnation = launched["incarnation"].as_u64().unwrap();
        let session_id = launched["session_id"].as_str().unwrap();
        let session = gwt_agent::Session::load(&home.join(".gwt/sessions").join(format!("{session_id}.toml"))).unwrap();
        assert!(session.execution_binding.is_some(), "fixture must prove a real producing Session");
        let sessions_dir = home.join(".gwt/sessions");
        let runtime = gwt_agent::SessionRuntimeState::load(&gwt_agent::runtime_state_path_for_pid(&sessions_dir, child.0.id(), session_id)).unwrap();
        assert_eq!(launched["host_pid"], child.0.id(), "Session physical host must be this project daemon");
        assert!(!gwt_agent::runtime_state_path_for_pid(&sessions_dir, std::process::id(), session_id).exists(), "the GUI/test process cannot publish this Session's physical observation");
        assert_eq!(runtime.host_started_at, gwt::process::host_process_start_time(child.0.id()));
        assert_eq!(runtime.runtime_incarnation, Some(incarnation));
        assert_eq!(runtime.child_pid, launched["child_pid"].as_u64().map(|pid| pid as u32));
        let pid = runtime.child_pid.unwrap();
        assert!(send(token.into(), request(json!({"type":"close","id":launched["id"],"incarnation":incarnation}))).await.status().is_success());
        assert!(!gwt::process::is_process_alive(pid));
        let closed = gwt_agent::Session::load(&home.join(".gwt/sessions").join(format!("{session_id}.toml"))).unwrap();
        assert_eq!(closed.status, gwt_agent::AgentStatus::Stopped);
        assert!(!closed.restore_window_on_startup, "public close must finish durable Session state before acknowledgement");
    });
}

#[test]
fn gui_connection_holds_presence_through_its_operation() {
    use gwt::project_runtime::{client::ProjectRuntimeClient, events::OwnerCommand};
    let fixture = RealOwnerFixture::start(None);
    let _home = gwt_core::test_support::ScopedGwtHome::set(&fixture.home);
    let prefs_path = fixture
        .home
        .join(".gwt/projects")
        .join(&fixture.scope.repo_hash)
        .join("project-state/issue-monitor.json");
    // The endpoint is bound before the authority worker starts. Sibling
    // worktrees discover the owner through its later-published authority.
    loop {
        if matches!(
            gwt::load_scheduler_authority_fence(&prefs_path),
            Ok(gwt::SchedulerAuthorityFenceState::Active(fence))
                if fence.pid == fixture.child.0.id()
        ) {
            break;
        }
        assert!(
            // test-hygiene: allow-wall-clock-deadline Bounds observable authority publication before sibling discovery.
            Instant::now() < fixture.deadline,
            "daemon did not publish its project authority: {:?}",
            fs::read_to_string(fixture.home.join("daemon.stderr"))
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    let caller = fixture._temp.path().join("sibling");
    assert!(gwt_core::process::hidden_command("git")
        .args(["clone", "--quiet"])
        .arg(&fixture.repo)
        .arg(&caller)
        .status()
        .unwrap()
        .success());
    assert!(gwt_core::process::hidden_command("git")
        .args([
            "remote",
            "set-url",
            "origin",
            "https://github.com/example/owner-runtime-fixture.git"
        ])
        .current_dir(&caller)
        .status()
        .unwrap()
        .success());
    let caller_scope = RuntimeScope::from_project_root(&caller, RuntimeTarget::Host).unwrap();
    assert_eq!(caller_scope.repo_hash, fixture.scope.repo_hash);
    assert_ne!(caller_scope.worktree_hash, fixture.scope.worktree_hash);
    let caller_endpoint = caller_scope.endpoint_path(&fixture.home.join(".gwt"));
    assert!(!caller_endpoint.exists());
    let mut endpoint = fixture.endpoint.clone();
    endpoint["daemon_version"] = json!(format!(" v{} ", env!("CARGO_PKG_VERSION")));
    gwt_core::atomic_file::write_atomic(
        &fixture.endpoint_path,
        &serde_json::to_vec(&endpoint).unwrap(),
    )
    .unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let observer =
            ProjectRuntimeClient::from_current_project(&fixture.repo, &fixture.home.join(".gwt"))
                .await
                .unwrap();
        let sibling =
            ProjectRuntimeClient::from_current_project(&caller, &fixture.home.join(".gwt"))
                .await
                .expect("a sibling worktree must discover the existing project owner");
        assert_eq!(sibling.identity(), observer.identity());
        let connection = ProjectRuntimeClient::connect_for_gui(
            caller,
            std::sync::Arc::new(gwt::daemon_supervisor::DaemonSupervisor::disabled()),
        )
        .await
        .unwrap();
        let during = observer.command(OwnerCommand::Health).await.unwrap();
        drop(connection);
        // test-hygiene: allow-wall-clock-deadline Bounds actual authenticated detach progress, not an elapsed-time ordering assumption.
        tokio::time::timeout(gwt_core::deadline_budget::HANG_GUARD, async {
            loop {
                if observer.command(OwnerCommand::Health).await.unwrap()["gui_presence_count"] == 0
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("operation completion releases its GUI presence");
        assert_eq!(
            during["gui_presence_count"], 1,
            "a launch connection must acquire residency before returning to its worker"
        );
        assert!(
            !caller_endpoint.exists(),
            "discovery must not create an alias"
        );
        endpoint["daemon_version"] = json!("0.0.0");
        let stale = serde_json::to_vec(&endpoint).unwrap();
        gwt_core::atomic_file::write_atomic(&fixture.endpoint_path, &stale).unwrap();
        assert!(ProjectRuntimeClient::from_current_project(
            &fixture.repo,
            &fixture.home.join(".gwt")
        )
        .await
        .is_err());
        assert_eq!(fs::read(&fixture.endpoint_path).unwrap(), stale);
        assert!(gwt::process::is_process_alive(fixture.child.0.id()));
    });
}

/// Issue #8479: a shutdown whose authority revocation missed its budget leaves
/// a fence naming the exited daemon. Sessions restored while the next daemon
/// already holds the lease, but has not replaced that fence yet, must wait for
/// it instead of ending as `launch_not_started`.
#[test]
fn restored_sessions_wait_for_a_daemon_that_is_replacing_an_exited_owners_fence() {
    use gwt::project_runtime::{client::ProjectRuntimeClient, events::OwnerCommand};
    const SESSIONS: usize = 5;
    let fixture = RealOwnerFixture::start(None);
    let prefs_path = fixture
        .home
        .join(".gwt/projects")
        .join(&fixture.scope.repo_hash)
        .join("project-state/issue-monitor.json");
    let own_fence = loop {
        if let Ok(gwt::SchedulerAuthorityFenceState::Active(fence)) =
            gwt::load_scheduler_authority_fence(&prefs_path)
        {
            break fence;
        }
        assert!(
            // test-hygiene: allow-wall-clock-deadline Bounds observable authority publication; the fence file decides.
            Instant::now() < fixture.deadline,
            "daemon did not publish its project authority: {:?}",
            fs::read_to_string(fixture.home.join("daemon.stderr"))
        );
        std::thread::sleep(Duration::from_millis(100));
    };
    let mut exited = own_fence.clone();
    exited.pid = i32::MAX as u32;
    exited.instance_id = "exited-owner".into();
    gwt::persist_scheduler_authority_fence(&prefs_path, &exited).unwrap();

    let home = fixture.home.clone();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .on_thread_start(move || {
            std::mem::forget(gwt_core::test_support::ScopedGwtHome::set(&home));
        })
        .build()
        .unwrap();
    // Never starts a process, so asking for a second daemon fails the restore.
    let supervisor = std::sync::Arc::new(gwt::daemon_supervisor::DaemonSupervisor::disabled());
    let results = runtime.block_on(async {
        let restores = (0..SESSIONS)
            .map(|index| {
                let (root, supervisor) = (fixture.repo.clone(), supervisor.clone());
                let id = format!("{}::restored-{index}", fixture.scope.repo_hash);
                tokio::spawn(async move {
                    let (client, _presence) =
                        ProjectRuntimeClient::connect_for_gui(root, supervisor).await?;
                    client
                        .command(OwnerCommand::LaunchShell {
                            id,
                            command: "/bin/sh".into(),
                            args: vec!["-c".into(), "read line".into()],
                            cols: 80,
                            rows: 24,
                        })
                        .await
                })
            })
            .collect::<Vec<_>>();
        // Every Session has met the exited owner's fence before it is replaced.
        while supervisor.ensure_attempts() < SESSIONS {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        gwt::persist_scheduler_authority_fence(&prefs_path, &own_fence).unwrap();
        let mut results = Vec::new();
        for restore in restores {
            results.push(restore.await.unwrap());
        }
        results
    });
    assert!(
        results.iter().all(Result::is_ok),
        "every restored Session must start: {results:?}"
    );
}

/// runtime-daemon AC-084: how the GUI of `fixture` quits when nobody hears it.
fn leave_quit_note(home: &std::path::Path, scope: &RuntimeScope) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    let dir = scope.daemon_dir(&home.join(".gwt"));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("gui-quit"), now.as_millis().to_string()).unwrap();
}

/// Well within the time a daemon waits for a GUI that does not come.
const SOON: Duration = Duration::from_secs(12);

fn ends_soon(child: &mut ChildGuard, since: Instant) -> std::process::ExitStatus {
    loop {
        if let Some(status) = child.0.try_wait().unwrap() {
            return status;
        }
        assert!(
            since.elapsed() < SOON, // test-hygiene: allow-wall-clock-deadline The contract is the time the daemon stays after a Quit.
            "the daemon stays although GWT quit"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn a_quit_that_no_daemon_could_hear_ends_it_soon() {
    use gwt_core::daemon::DaemonStartIntent;
    // It serves already, but no GUI has reached it.
    let mut fixture = RealOwnerFixture::start(Some(DaemonStartIntent::GuiManaged));
    leave_quit_note(&fixture.home, &fixture.scope);
    let status = ends_soon(&mut fixture.child, Instant::now());
    assert!(status.success(), "{}", fixture.owner_log());
    assert!(
        fixture.owner_log().contains("gui_quit"),
        "it ends in order: {}",
        fixture.owner_log()
    );
    assert!(!fixture.endpoint_path.exists());

    // Started just after its GUI quit.
    let mut late = RealOwnerFixture::command(
        &fixture.home,
        &fixture.repo,
        Some(DaemonStartIntent::GuiManaged),
    );
    assert!(ends_soon(&mut late, Instant::now()).success());
    assert!(!fixture.endpoint_path.exists());

    // One that a person started stays.
    leave_quit_note(&fixture.home, &fixture.scope);
    fixture.restart(Some(DaemonStartIntent::Standalone));
    std::thread::sleep(Duration::from_secs(2));
    assert!(fixture.child.0.try_wait().unwrap().is_none());
}

/// GWT was opened again before the daemon it had left behind ended.
#[test]
fn a_daemon_that_serves_the_next_window_stays_after_an_earlier_quit() {
    use gwt::project_runtime::client::ProjectRuntimeClient;
    use gwt_core::daemon::DaemonStartIntent;
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut stayed = 0;
    // The owner itself may hear a Quit first. Then it ends in order.
    for turn in 0..4 {
        let mut fixture = RealOwnerFixture::start(Some(DaemonStartIntent::GuiManaged));
        std::thread::sleep(Duration::from_millis(150 * turn));
        leave_quit_note(&fixture.home, &fixture.scope);
        std::thread::sleep(Duration::from_millis(300));
        let note = fixture.scope.daemon_dir(&fixture.home.join(".gwt"));
        fs::remove_file(note.join("gui-quit")).unwrap();
        runtime.block_on(async {
            let Ok(client) = ProjectRuntimeClient::from_current_project(
                &fixture.repo,
                &fixture.home.join(".gwt"),
            )
            .await
            else {
                return;
            };
            let Ok(_window) = client.gui_events().await else {
                return;
            };
            // Longer than a start that a Quit cuts off may take.
            tokio::time::sleep(Duration::from_secs(5)).await;
            assert!(
                fixture.child.0.try_wait().unwrap().is_none(),
                "it ended although a window uses it: {}",
                fixture.owner_log()
            );
            stayed += 1;
        });
    }
    assert!(stayed > 0, "no window reached a daemon");
}

#[test]
fn a_quit_ends_a_daemon_that_waits_in_the_middle_of_its_start() {
    use gwt_core::daemon::DaemonStartIntent;
    let mut fixture = RealOwnerFixture::start(Some(DaemonStartIntent::Standalone));
    fixture.child.0.kill().unwrap();
    fixture.child.0.wait().unwrap();
    fs::remove_file(&fixture.endpoint_path).unwrap();
    // Another process holds the project's records, so the start waits.
    let records = fixture
        .home
        .join(".gwt/projects")
        .join(&fixture.scope.repo_hash)
        .join("project-state/issue-monitor.lock");
    let held = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&records)
        .unwrap();
    fs2::FileExt::lock_exclusive(&held).unwrap();
    let mut child = RealOwnerFixture::command(
        &fixture.home,
        &fixture.repo,
        Some(DaemonStartIntent::GuiManaged),
    );
    std::thread::sleep(Duration::from_secs(1));
    assert!(
        child.0.try_wait().unwrap().is_none(),
        "it waits for the records"
    );
    leave_quit_note(&fixture.home, &fixture.scope);
    let status = ends_soon(&mut child, Instant::now());
    drop(held);
    assert!(status.success(), "{}", fixture.owner_log());

    // Nothing it left behind keeps the next one from starting.
    fs::remove_file(
        fixture
            .scope
            .daemon_dir(&fixture.home.join(".gwt"))
            .join("gui-quit"),
    )
    .unwrap();
    fixture.restart(Some(DaemonStartIntent::GuiManaged));
    assert_eq!(fixture.endpoint["startup_intent"], "gui_managed");
}

#[test]
fn gui_presence_drains_last_detach_and_explicit_standalone_promotion_survives() {
    use gwt::project_runtime::{client::ProjectRuntimeClient, events::OwnerCommand};
    use gwt_core::daemon::{DaemonEndpoint, DaemonStartIntent};
    let mut fixture = RealOwnerFixture::start(Some(DaemonStartIntent::GuiManaged));
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let client =
            ProjectRuntimeClient::from_current_project(&fixture.repo, &fixture.home.join(".gwt"))
                .await
                .unwrap();
        let a = client.gui_events().await.unwrap();
        let b = client.gui_events().await.unwrap();
        let mut config =
            gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Custom("owner-fixture".into()))
                .working_dir(&fixture.repo)
                .branch("main")
                .base_branch("main")
                .build();
        config.command = "/bin/sh".into();
        config.args = vec!["-c".into(), "read line".into()];
        config.linked_issue_number = Some(42);
        config.explicit_follow_up = true;
        let launched = client
            .command(OwnerCommand::LaunchAgent {
                id: format!("{}::resident-pane", fixture.scope.repo_hash),
                operation_id: "gui-lifetime-launch".into(),
                tab_id: fixture.scope.repo_hash.clone(),
                config: Box::new(config),
                metadata: Box::default(),
                cols: 80,
                rows: 24,
            })
            .await
            .unwrap();
        let session_path = fixture
            .home
            .join(".gwt/sessions")
            .join(format!("{}.toml", launched["session_id"].as_str().unwrap()));
        let before = gwt_agent::Session::load(&session_path).unwrap();
        assert!(before.execution_binding.is_some());
        assert!(
            before.restore_window_on_startup,
            "fixture must have saved restore intent"
        );
        let pane_pid = launched["child_pid"].as_u64().unwrap() as u32;
        assert_eq!(
            client.command(OwnerCommand::Health).await.unwrap()["gui_presence_count"],
            2
        );
        drop(a);
        let deadline = Instant::now() + gwt_core::deadline_budget::HANG_GUARD; // test-hygiene: allow-wall-clock-deadline Bounds observable process or IPC progress; success depends on the actual owner receipt.
        loop {
            if client.command(OwnerCommand::Health).await.unwrap()["gui_presence_count"] == 1 {
                break;
            }
            assert!(
                Instant::now() < deadline, // test-hygiene: allow-wall-clock-deadline Bounds observable process or IPC progress; success depends on the actual owner receipt.
                "first GUI detach was not observed"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(fixture.child.0.try_wait().unwrap().is_none());
        assert!(
            gwt::process::is_process_alive(pane_pid),
            "another GUI's detach cannot reap the shared pane"
        );
        drop(b);
        loop {
            if let Some(status) = fixture.child.0.try_wait().unwrap() {
                assert!(status.success());
                break;
            }
            assert!(
                Instant::now() < deadline, // test-hygiene: allow-wall-clock-deadline Bounds observable process or IPC progress; success depends on the actual owner receipt.
                "last GUI detach did not drain and stop the daemon"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(!gwt::process::is_process_alive(pane_pid));
        let stopped = gwt_agent::Session::load(&session_path).unwrap();
        assert_eq!(stopped.status, gwt_agent::AgentStatus::Stopped);
        assert!(
            stopped.restore_window_on_startup,
            "GUI lifetime drain must preserve saved restore intent"
        );
        assert!(
            !fixture.endpoint_path.exists(),
            "successful drain removes only its endpoint"
        );
    });

    let mut fixture = RealOwnerFixture::start(Some(DaemonStartIntent::GuiManaged));
    let endpoint: DaemonEndpoint = serde_json::from_value(fixture.endpoint.clone()).unwrap();
    runtime.block_on(async {
        let client = ProjectRuntimeClient::new(&endpoint).unwrap();
        let gui = client.gui_events().await.unwrap();
        let mut promotion = ChildGuard(
            gwt_core::process::hidden_command(env!("CARGO_BIN_EXE_gwtd"))
                .current_dir(&fixture.repo)
                .env("HOME", &fixture.home)
                .env("USERPROFILE", &fixture.home)
                .env_remove("GWT_HOME")
                .env_remove("GWT_PROJECT_ROOT")
                .env_remove("GWT_REPO_HASH")
                .env_remove("GWT_WORKTREE_HASH")
                .env_remove("GWT_DAEMON_SOCKET_DIR")
                .env_remove("GWT_SESSION_ID")
                .env_remove("GWT_SESSION_KIND")
                .env_remove("GWT_SESSION_RUNTIME_PATH")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        promotion
            .0
            .stdin
            .take()
            .unwrap()
            .write_all(b"{\"schema_version\":1,\"operation\":\"daemon.start\",\"params\":{}}\n")
            .unwrap();
        let deadline = Instant::now() + gwt_core::deadline_budget::HANG_GUARD; // test-hygiene: allow-wall-clock-deadline Bounds observable process or IPC progress; success depends on the actual owner receipt.
        loop {
            if let Some(status) = promotion.0.try_wait().unwrap() {
                assert!(
                    status.success(),
                    "explicit standalone reuse must authenticate and promote"
                );
                break;
            }
            assert!(
                Instant::now() < deadline, // test-hygiene: allow-wall-clock-deadline Bounds observable process or IPC progress; success depends on the actual owner receipt.
                "standalone reuse did not complete"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        drop(gui);
        loop {
            let health = client.command(OwnerCommand::Health).await.unwrap();
            let healed = fs::read(&fixture.endpoint_path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<DaemonEndpoint>(&bytes).ok());
            if health["gui_presence_count"] == 0
                && healed.is_some_and(|endpoint| {
                    endpoint.startup_intent == DaemonStartIntent::Standalone
                })
            {
                assert_eq!(health["startup_intent"], "standalone");
                break;
            }
            assert!(
                Instant::now() < deadline, // test-hygiene: allow-wall-clock-deadline Bounds observable process or IPC progress; success depends on the actual owner receipt.
                "standalone promotion was not healed into the descriptor"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(
            fixture.child.0.try_wait().unwrap().is_none(),
            "promoted standalone owner remains resident without a GUI"
        );
    });
}

#[test]
fn real_daemon_agent_frontend_uses_its_physical_owner_and_bound_session() {
    use futures_util::{SinkExt, StreamExt};
    use gwt::project_runtime::{client::ProjectRuntimeClient, events::OwnerCommand};
    use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message};
    let fixture = RealOwnerFixture::start(None);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let client=ProjectRuntimeClient::from_current_project(&fixture.repo,&fixture.home.join(".gwt")).await.unwrap();
        let id=format!("{}::agent-dispatch",fixture.scope.repo_hash);
        let capability_path=fixture.home.join("agent-capability-fixture");
        let mut config=gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Custom("owner-fixture".into()))
            .working_dir(&fixture.repo).branch("main").base_branch("main").build();
        config.command="/bin/sh".into();
        config.args=vec!["-c".into(),
            r#"printf '%s\n%s\n' "$GWT_PANE_WS_URL" "$GWT_HOOK_FORWARD_TOKEN" > "$1"; printf 'agent-dispatch-ready\n'; read line; printf 'agent-dispatch:%s\n' "$line"; read end"#.into(),
            "owner-fixture".into(),capability_path.display().to_string()];
        config.linked_issue_number=Some(42);config.explicit_follow_up=true;
        let launched=client.command(OwnerCommand::LaunchAgent {
            id:id.clone(),operation_id:"real-agent-dispatch".into(),tab_id:fixture.scope.repo_hash.clone(),
            config:Box::new(config),metadata:Box::default(),cols:80,rows:24,
        }).await.unwrap();
        assert_eq!(launched["awaiting_readiness"],false,"fixture must launch an active ordinary producing Session, not an unfinished activation");
        let incarnation=launched["incarnation"].as_u64().unwrap();
        let session_id=launched["session_id"].as_str().unwrap();
        let child_pid=launched["child_pid"].as_u64().unwrap() as u32;
        let sessions=fixture.home.join(".gwt/sessions");
        let session_path=sessions.join(format!("{session_id}.toml"));
        let bound=gwt_agent::Session::load(&session_path).unwrap();
        assert!(bound.execution_binding.is_some(),"agent frontend must exercise real producing authority");
        let registry_path=fixture.home.join(".gwt/projects").join(&fixture.scope.repo_hash).join("workspace.json");
        let original=gwt::persistence::load_workspace_state(&registry_path).unwrap();
        let authoritative=original.windows.iter().find(|row|row.id=="agent-dispatch").unwrap().clone();
        client.command(OwnerCommand::UpdateLayout {layout:gwt::persistence::empty_workspace_state()}).await.unwrap();
        assert!(gwt::persistence::load_workspace_state(&registry_path).unwrap().windows.iter().any(|row|row==&authoritative),"stale GUI omission must preserve owner process/husk rows");
        let mut layout=original;
        let mut forged=authoritative.clone();forged.id="forged-process".into();forged.session_id=Some("foreign-session".into());
        layout.windows.push(forged);
        let proposed=layout.windows.iter_mut().find(|row|row.id=="agent-dispatch").unwrap();
        proposed.session_id=Some("foreign-session".into());proposed.agent_name=Some("forged-name".into());
        proposed.status=gwt::WindowProcessStatus::Stopped;proposed.preset=gwt::WindowPreset::Logs;proposed.persist=false;
        client.command(OwnerCommand::UpdateLayout {layout}).await.unwrap();
        let retained=gwt::persistence::load_workspace_state(&registry_path).unwrap();
        assert!(retained.windows.iter().any(|row|row==&authoritative),"GUI presentation cannot rewrite an owner process identity");
        assert!(!retained.windows.iter().any(|row|row.id=="forged-process"),"GUI layout cannot create/resurrect a Session-bound process");
        let capability=loop {
            if let Ok(value)=fs::read_to_string(&capability_path) {
                if value.ends_with('\n') && value.lines().count()==2 {break value;}
            }
            // test-hygiene: allow-wall-clock-deadline Real daemon child/PTY and authenticated socket observation has no in-process completion seam.
            assert!(Instant::now()<fixture.deadline,"owned child did not receive its capability");
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        let mut lines=capability.lines();let url=lines.next().unwrap();let token=lines.next().unwrap();
        assert!(!token.is_empty());
        let mut request=url.into_client_request().unwrap();
        request.headers_mut().insert("Authorization",format!("Bearer {token}").parse().unwrap());
        let (mut socket,_)=tokio_tungstenite::connect_async(request).await.unwrap();
        socket.send(Message::Text(json!({"kind":"list_windows"}).to_string().into())).await.unwrap();
        // test-hygiene: allow-wall-clock-deadline Real daemon child/PTY and authenticated socket observation has no in-process completion seam.
        let workspace=tokio::time::timeout(Duration::from_secs(10),async {
            loop {
                let Message::Text(text)=socket.next().await.unwrap().unwrap() else {continue};
                let value:Value=serde_json::from_str(&text).unwrap();
                if value["kind"]=="workspace_state" {break value;}
            }
        }).await.expect("daemon owner must dispatch agent pane.list");
        assert_eq!(workspace["workspace"]["tabs"][0]["id"],fixture.scope.repo_hash);
        assert_eq!(workspace["workspace"]["tabs"][0]["workspace"]["windows"][0]["id"],id);
        assert_eq!(workspace["workspace"]["tabs"][0]["workspace"]["windows"][0]["session_id"],session_id);
        socket.send(Message::Text(json!({"kind":"pane_name","candidate":"ignored","request_id":"owner-name"}).to_string().into())).await.unwrap();
        // test-hygiene: allow-wall-clock-deadline Real daemon child/PTY and authenticated socket observation has no in-process completion seam.
        let name=tokio::time::timeout(Duration::from_secs(10),async {
            loop {
                let Message::Text(text)=socket.next().await.unwrap().unwrap() else {continue};
                let value:Value=serde_json::from_str(&text).unwrap();
                if value["kind"]=="pane_name_result" {break value;}
            }
        }).await.expect("daemon owner must dispatch current bound name grant");
        assert_eq!(name["ok"],true,"{name}");
        assert_eq!(name["agent_name"].as_str(),gwt_agent::Session::load(&session_path).unwrap().agent_name.as_deref());
        loop {
            let snapshot=client.command(OwnerCommand::Snapshot {id:id.clone(),incarnation}).await.unwrap();
            if snapshot["screen"].as_str().unwrap().contains("agent-dispatch-ready") {break;}
            // test-hygiene: allow-wall-clock-deadline Real daemon child/PTY and authenticated socket observation has no in-process completion seam.
            assert!(Instant::now()<fixture.deadline,"child readiness output missing");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        loop {
            socket.send(Message::Text(json!({"kind":"frontend_ready"}).to_string().into())).await.unwrap();
            // test-hygiene: allow-wall-clock-deadline Real daemon child/PTY and authenticated socket observation has no in-process completion seam.
            let read=tokio::time::timeout(Duration::from_secs(10),async {
                let mut snapshot_seen=false;
                loop {
                    let Message::Text(text)=socket.next().await.unwrap().unwrap() else {continue};
                    let value:Value=serde_json::from_str(&text).unwrap();
                    if value["kind"]=="terminal_snapshot" {
                        assert_eq!(value["id"],id);assert!(!value["data_base64"].as_str().unwrap().is_empty());
                        snapshot_seen=true;
                    }
                    if value["kind"]=="pane_sync_complete" {break snapshot_seen;}
                }
            }).await.expect("agent read must return owner snapshots and synchronization completion");
            if read {break;}
            // test-hygiene: allow-wall-clock-deadline Real daemon child/PTY and authenticated socket observation has no in-process completion seam.
            assert!(Instant::now()<fixture.deadline,"owner snapshot stayed busy");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        socket.send(Message::Text(json!({"kind":"pane_send_input","session_id":session_id,"text":"physical-owner-input\r"}).to_string().into())).await.unwrap();
        // test-hygiene: allow-wall-clock-deadline Real daemon child/PTY and authenticated socket observation has no in-process completion seam.
        let sent=tokio::time::timeout(Duration::from_secs(10),async {
            loop {
                let Message::Text(text)=socket.next().await.unwrap().unwrap() else {continue};
                let value:Value=serde_json::from_str(&text).unwrap();
                if value["kind"]=="pane_send_result" {break value;}
            }
        }).await.expect("accepted input must finish inside the current bound grant");
        assert_eq!(sent["ok"],true,"{sent}");assert_eq!(sent["window_id"],id);
        loop {
            let snapshot=client.command(OwnerCommand::Snapshot {id:id.clone(),incarnation}).await.unwrap();
            if snapshot["screen"].as_str().unwrap().contains("agent-dispatch:physical-owner-input") {break;}
            // test-hygiene: allow-wall-clock-deadline Real daemon child/PTY and authenticated socket observation has no in-process completion seam.
            assert!(Instant::now()<fixture.deadline,"actual owner child did not receive the submit");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let correlation=uuid::Uuid::new_v4().to_string();
        socket.send(Message::Text(json!({"kind":"close_window","id":id,"request_id":correlation}).to_string().into())).await.unwrap();
        // test-hygiene: allow-wall-clock-deadline Real daemon child/PTY and authenticated socket observation has no in-process completion seam.
        let accepted=tokio::time::timeout(Duration::from_secs(10),async {
            loop {
                let Message::Text(text)=socket.next().await.unwrap().unwrap() else {continue};
                let value:Value=serde_json::from_str(&text).unwrap();
                if value["kind"]=="pane_close_accepted" {break value;}
            }
        }).await.expect("self-close must answer before committing its captured teardown");
        assert_eq!(accepted["request_id"],correlation);assert_eq!(accepted["window_id"],id);
        assert!(!accepted.to_string().contains(token));
        loop {
            let closed=gwt_agent::Session::load(&session_path).unwrap();
            if !gwt::process::is_process_alive(child_pid) && closed.status==gwt_agent::AgentStatus::Stopped && !closed.restore_window_on_startup {break;}
            // test-hygiene: allow-wall-clock-deadline Real daemon child/PTY and authenticated socket observation has no in-process completion seam.
            assert!(Instant::now()<fixture.deadline,"accepted exact self-close did not finish its physical/durable work");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        loop {
            let registry=gwt::persistence::load_workspace_state(&registry_path).unwrap();
            if !registry.windows.iter().any(|row|row.id=="agent-dispatch") {break;}
            // test-hygiene: allow-wall-clock-deadline Real daemon child/PTY and authenticated socket observation has no in-process completion seam.
            assert!(Instant::now()<fixture.deadline,"exact close did not durably remove its owner registry row");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    });
}

/// An agent in a seat host, and what it was told when it was started.
struct HostedAgent {
    id: String,
    session_id: String,
    child_pid: u32,
    incarnation: u64,
    pane_url: String,
    token: String,
    runtime_path: std::path::PathBuf,
}

const SEAT_HOST_SETTINGS: &str = "[project_owner]\nseat_host = true\n";

impl HostedAgent {
    async fn launch(fixture: &RealOwnerFixture) -> Self {
        Self::launch_on(fixture, Some(42)).await
    }

    async fn launch_on(fixture: &RealOwnerFixture, issue: Option<u64>) -> Self {
        use gwt::project_runtime::events::OwnerCommand;
        let client = fixture.client().await;
        let id = format!("{}::hosted", fixture.scope.repo_hash);
        let told = fixture.home.join("agent-was-told");
        let mut config =
            gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Custom("owner-fixture".into()))
                .working_dir(&fixture.repo)
                .branch("main")
                .base_branch("main")
                .build();
        config.command = "/bin/sh".into();
        config.args = vec![
            "-c".into(),
            r#"printf '%s\n%s\n%s\n' "$GWT_PANE_WS_URL" "$GWT_HOOK_FORWARD_TOKEN" "$GWT_SESSION_RUNTIME_PATH" > "$1"; while read -r line; do case $line in hook*) event=${line#hook }; wait=${event#* }; event=${event%% *}; while [ "$wait" != "$event" ] && [ ! -e "$wait" ]; do sleep 0.1; done; echo "{\"session_id\":\"talk\",\"cwd\":\"$PWD\"}" | "$2" hook event "$event" > "$1.$event" 2>&1; printf 'hooked:%s:%s\n' "$event" "$?";; *) printf 'heard:%s\n' "$line";; esac; done"#.into(),
            "owner-fixture".into(),
            told.display().to_string(),
            env!("CARGO_BIN_EXE_gwtd").into(),
        ];
        config.linked_issue_number = issue;
        config.explicit_follow_up = true;
        let launched = client
            .command(OwnerCommand::LaunchAgent {
                id: id.clone(),
                operation_id: "hosted-launch".into(),
                tab_id: fixture.scope.repo_hash.clone(),
                config: Box::new(config),
                metadata: Box::default(),
                cols: 80,
                rows: 24,
            })
            .await
            .unwrap();
        let told = loop {
            if let Ok(told) = fs::read_to_string(&told) {
                if told.ends_with('\n') && told.lines().count() == 3 {
                    break told;
                }
            }
            fixture.wait("agent start").await;
        };
        let mut told = told.lines().map(str::to_string);
        Self {
            id,
            session_id: launched["session_id"].as_str().unwrap().into(),
            child_pid: launched["child_pid"].as_u64().unwrap() as u32,
            incarnation: launched["incarnation"].as_u64().unwrap(),
            pane_url: told.next().unwrap(),
            token: told.next().unwrap(),
            runtime_path: told.next().unwrap().into(),
        }
    }

    async fn say(&self, fixture: &RealOwnerFixture, text: &str) {
        use gwt::project_runtime::events::OwnerCommand;
        let client = fixture.client().await;
        client
            .command(OwnerCommand::Input {
                id: self.id.clone(),
                incarnation: self.incarnation,
                data: format!("{text}\r").into_bytes(),
            })
            .await
            .unwrap();
        self.shows(fixture, &format!("heard:{text}")).await;
    }

    async fn shows(&self, fixture: &RealOwnerFixture, text: &str) {
        use gwt::project_runtime::events::OwnerCommand;
        let client = fixture.client().await;
        loop {
            let snapshot = client
                .command(OwnerCommand::Snapshot {
                    id: self.id.clone(),
                    incarnation: self.incarnation,
                })
                .await
                .unwrap_or_else(|error| {
                    // Why the owner no longer has the seat is in its own log.
                    panic!("{error}: {}", fixture.owner_log())
                });
            if snapshot["screen"].as_str().unwrap().contains(text) {
                break;
            }
            fixture.wait(text).await;
        }
    }

    /// Ask the owner for its windows as the agent does, with the address and
    /// the bearer the agent was started with.
    async fn lists_itself(&self) {
        assert_eq!(self.window().await["session_id"], self.session_id);
    }

    async fn window(&self) -> Value {
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message};
        let mut request = self.pane_url.as_str().into_client_request().unwrap();
        request.headers_mut().insert(
            "Authorization",
            format!("Bearer {}", self.token).parse().unwrap(),
        );
        let (mut socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
        socket
            .send(Message::Text(
                json!({"kind":"list_windows"}).to_string().into(),
            ))
            .await
            .unwrap();
        // test-hygiene: allow-wall-clock-deadline Bounds a hang only; success is the owner's own reply.
        let listed = tokio::time::timeout(gwt_core::deadline_budget::HANG_GUARD, async {
            loop {
                let Message::Text(text) = socket.next().await.unwrap().unwrap() else {
                    continue;
                };
                let value: Value = serde_json::from_str(&text).unwrap();
                if value["kind"] == "workspace_state" {
                    break value;
                }
            }
        })
        .await
        .expect("the owner answers its agent");
        listed["workspace"]["tabs"][0]["workspace"]["windows"][0].clone()
    }

    /// The same process goes on under the present owner.
    async fn continues(&self, fixture: &RealOwnerFixture) {
        assert!(gwt::process::is_process_alive(self.child_pid));
        let sessions = fixture.home.join(".gwt/sessions");
        let session =
            gwt_agent::Session::load(&sessions.join(format!("{}.toml", self.session_id))).unwrap();
        assert_ne!(session.status, gwt_agent::AgentStatus::Interrupted);
        let owner = fixture.child.0.id();
        let path = gwt_agent::runtime_takeover::moved_runtime_state_path(&self.runtime_path)
            .expect("the agent's commands find its moved runtime state");
        assert_eq!(
            path,
            gwt_agent::runtime_state_path_for_pid(&sessions, owner, &self.session_id)
        );
        let runtime = gwt_agent::SessionRuntimeState::load(&path).unwrap();
        assert_eq!(runtime.child_pid, Some(self.child_pid));
        assert_eq!(
            runtime.host_started_at,
            gwt::process::host_process_start_time(owner)
        );
        self.lists_itself().await;
    }
}

impl RealOwnerFixture {
    /// A new owner publishes its endpoint before it replaces the fence of a
    /// crashed one, so its first clients have to wait for it.
    async fn client(&self) -> gwt::project_runtime::client::ProjectRuntimeClient {
        loop {
            match gwt::project_runtime::client::ProjectRuntimeClient::from_current_project(
                &self.repo,
                &self.home.join(".gwt"),
            )
            .await
            {
                Ok(client) => return client,
                Err(error) => self.wait(&error).await,
            }
        }
    }

    async fn wait(&self, what: &str) {
        assert!(
            Instant::now() < self.deadline, // test-hygiene: allow-wall-clock-deadline Bounds observable process or IPC progress; success depends on the actual owner receipt.
            "missing: {what}: {:?}",
            fs::read_to_string(self.home.join("daemon.stderr"))
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    fn seats(&self) -> usize {
        fs::read_dir(self.home.join(".gwt/seats")).map_or(0, |seats| seats.count())
    }

    async fn exits(&mut self) {
        while self.child.0.try_wait().unwrap().is_none() {
            self.wait("owner exit").await;
        }
    }
}

#[test]
fn a_hosted_agent_survives_the_crash_of_its_owner() {
    use gwt::project_runtime::events::OwnerCommand;
    let mut fixture = RealOwnerFixture::start_with_settings(None, SEAT_HOST_SETTINGS);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let agent = HostedAgent::launch(&fixture).await;
        agent.say(&fixture, "before").await;
        // Twice, because the second successor inherits from the first.
        for _ in 0..2 {
            fixture.child.0.kill().unwrap();
            fixture.child.0.wait().unwrap();
            fixture.restart(None);
            agent.shows(&fixture, "heard:before").await;
            agent.say(&fixture, "after").await;
            agent.continues(&fixture).await;
        }
        assert_eq!(fixture.seats(), 1);

        let client = fixture.client().await;
        client
            .command(OwnerCommand::Close {
                id: agent.id.clone(),
                incarnation: agent.incarnation,
            })
            .await
            .unwrap();
        assert!(!gwt::process::is_process_alive(agent.child_pid));
        while fixture.seats() > 0 {
            fixture.wait("seat cleanup").await;
        }
        let session = gwt_agent::Session::load(
            &fixture
                .home
                .join(".gwt/sessions")
                .join(format!("{}.toml", agent.session_id)),
        )
        .unwrap();
        assert_eq!(session.status, gwt_agent::AgentStatus::Stopped);
        assert!(!session.restore_window_on_startup);
    });
}

#[test]
fn scratch_a_turn_that_ends_between_two_owners_is_heard() {
    use gwt::project_runtime::events::OwnerCommand;
    let mut fixture = RealOwnerFixture::start_with_settings(None, SEAT_HOST_SETTINGS);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let agent = HostedAgent::launch_on(&fixture, None).await;
        let go = fixture.home.join("go");
        for text in ["hook UserPromptSubmit".to_string(), format!("hook Stop {}", go.display())] {
            fixture.client().await.command(OwnerCommand::Input { id: agent.id.clone(), incarnation: agent.incarnation, data: format!("{text}\r").into_bytes() }).await.unwrap();
            if !text.contains("Stop") { agent.shows(&fixture, "hooked:UserPromptSubmit").await; }
        }
        tokio::time::sleep(Duration::from_millis(2500)).await;
        println!("before: {}", agent.window().await);
        fixture.child.0.kill().unwrap();
        fixture.child.0.wait().unwrap();
        fs::write(&go, "").unwrap();
        while !fixture.home.join("agent-was-told.Stop").exists() { fixture.wait("stop hook").await; }
        tokio::time::sleep(Duration::from_millis(4000)).await;
        println!("stop said: {:?}", fs::read_to_string(fixture.home.join("agent-was-told.Stop")));
        fixture.restart(None);
        agent.shows(&fixture, "hooked:Stop").await;
        for _ in 0..25 {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let w = agent.window().await; println!("{} {}", w["status"], w["detail"]);
            if w["status"] != "running" { break; }
        }
        let out = std::process::Command::new("sh").arg("-c").arg("cd \"$0/.gwt/sessions\"; find hook-live runtime runtime-moved -type f; cat hook-live/*/*.json; echo; cat runtime-moved/*").arg(&fixture.home).output().unwrap();
        println!("{}", String::from_utf8_lossy(&out.stdout));
    });
}

#[test]
fn a_hosted_agent_survives_an_update_and_ends_with_a_quit() {
    use futures_util::SinkExt;
    use gwt_core::daemon::DaemonStartIntent::GuiManaged;
    use tokio_tungstenite::tungstenite::{
        protocol::{frame::coding::CloseCode, CloseFrame},
        Message,
    };
    let mut fixture = RealOwnerFixture::start_with_settings(Some(GuiManaged), SEAT_HOST_SETTINGS);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let leave = |reason: &'static str| {
            Message::Close(Some(CloseFrame {
                code: CloseCode::Normal,
                reason: reason.into(),
            }))
        };
        let mut gui = Box::pin(fixture.client().await.gui_events().await.unwrap());
        let agent = HostedAgent::launch(&fixture).await;
        agent.say(&fixture, "before").await;
        gui.send(leave("gwt-update")).await.unwrap();
        fixture.exits().await;
        assert!(gwt::process::is_process_alive(agent.child_pid));

        fixture.restart(Some(GuiManaged));
        let mut gui = Box::pin(fixture.client().await.gui_events().await.unwrap());
        agent.shows(&fixture, "heard:before").await;
        agent.say(&fixture, "after").await;
        agent.continues(&fixture).await;
        gui.send(leave("gwt-quit")).await.unwrap();
        fixture.exits().await;
        assert!(!gwt::process::is_process_alive(agent.child_pid));
        while fixture.seats() > 0 {
            fixture.wait("seat cleanup").await;
        }
    });
}

#[test]
fn hosted_agents_without_an_owner_can_be_stopped_by_a_person_only() {
    let mut fixture = RealOwnerFixture::start_with_settings(None, SEAT_HOST_SETTINGS);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let agent = HostedAgent::launch(&fixture).await;
        agent.say(&fixture, "before").await;
        fixture.child.0.kill().unwrap();
        fixture.child.0.wait().unwrap();
        let stop = |session: Option<&str>| {
            let mut command = gwt_core::process::hidden_command(env!("CARGO_BIN_EXE_gwtd"));
            command
                .current_dir(&fixture.repo)
                .env("HOME", &fixture.home)
                .env("USERPROFILE", &fixture.home)
                .env_remove("GWT_HOME")
                .env_remove("GWT_SESSION_ID")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            if let Some(session) = session {
                command.env("GWT_SESSION_ID", session);
            }
            let mut child = command.spawn().unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(
                    b"{\"schema_version\":1,\"operation\":\"daemon.stop_seats\",\"params\":{}}\n",
                )
                .unwrap();
            child.wait_with_output().unwrap()
        };
        assert!(!stop(Some(&agent.session_id)).status.success());
        assert!(gwt::process::is_process_alive(agent.child_pid));
        let stopped = stop(None);
        assert!(stopped.status.success(), "{stopped:?}");
        while gwt::process::is_process_alive(agent.child_pid) || fixture.seats() > 0 {
            fixture.wait("seat cleanup").await;
        }
    });
}

#[test]
fn a_hosted_agent_that_cannot_report_to_the_next_owner_is_ended() {
    let mut fixture = RealOwnerFixture::start_with_settings(None, SEAT_HOST_SETTINGS);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let agent = HostedAgent::launch(&fixture).await;
        agent.say(&fixture, "before").await;
        fixture.child.0.kill().unwrap();
        fixture.child.0.wait().unwrap();
        let address = agent.pane_url.strip_prefix("ws://").unwrap();
        // Any other process on this machine can be given the port of the ended
        // owner for a moment.
        let _taken = loop {
            match std::net::TcpListener::bind(address.split('/').next().unwrap()) {
                Ok(listener) => break listener,
                Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
                    fixture.wait("the port of the ended owner").await;
                }
                Err(error) => panic!("{error}"),
            }
        };
        fixture.restart(None);
        while gwt::process::is_process_alive(agent.child_pid) || fixture.seats() > 0 {
            fixture.wait("the end of an unreachable agent").await;
        }
    });
}
