//! docker-devcontainer-ui FR-030 to FR-032: from the page's request to its reply.
//! The `docker` of these tests is a shell script.
#![cfg(unix)]

use super::*;

fn ask(
    runtime: &mut AppRuntime,
    recorded: &Arc<Mutex<Vec<UserEvent>>>,
    tasks: &BlockingTestTaskQueue,
    event: serde_json::Value,
) -> serde_json::Value {
    let scope = ClientScope::Project(runtime.test_context().project_key.clone());
    let immediate = runtime.handle_frontend_event_in_scope(
        "page".into(),
        serde_json::from_value(event).expect("frontend event"),
        &scope,
    );
    assert!(immediate.is_empty(), "Docker is asked off the event loop");
    let task = tasks.lock().unwrap().remove(0);
    task();
    let mut replies: Vec<serde_json::Value> = recorded
        .lock()
        .unwrap()
        .drain(..)
        .filter_map(|event| match event {
            UserEvent::ProjectCompletion { event, .. } => match *event {
                UserEvent::Dispatch(events) => Some(events),
                _ => None,
            },
            _ => None,
        })
        .flatten()
        .filter(|event| event.target == DispatchTarget::Client("page".into()))
        .map(|event| serde_json::to_value(&event.event).unwrap())
        .filter(|value| value["kind"] == "containers")
        .collect();
    assert_eq!(replies.len(), 1, "one reply to the requesting client");
    replies.remove(0)
}

/// Only agents that work in a container of this project count, and the service
/// is read from their record.
#[test]
fn a_stop_names_the_agent_that_works_in_the_container() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_repo_with_initial_commit(&repo);
    fs::write(
        repo.join("docker-compose.yml"),
        "services:\n  app:\n    image: app\n  db:\n    image: db\n",
    )
    .unwrap();
    let docker = temp.path().join("docker");
    let folder = repo.display().to_string();
    fs::write(
        &docker,
        format!("#!/bin/sh\n[ \"$1\" = ps ] && printf '{folder}\\tapp\\trunning\\n{folder}\\tdb\\trunning\\n'\nexit 0\n"),
    )
    .unwrap();
    fs::set_permissions(&docker, fs::Permissions::from_mode(0o755)).unwrap();
    let _docker = gwt_core::test_support::ScopedEnvOverride::set("GWT_DOCKER_BIN", &docker);

    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let (mut runtime, recorded) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    for (window, name, target) in [
        ("tab-1::a", "Inside", gwt_agent::LaunchRuntimeTarget::Docker),
        ("tab-1::b", "Outside", gwt_agent::LaunchRuntimeTarget::Host),
    ] {
        let mut record = gwt_agent::Session::new(&repo, "work/one", gwt_agent::AgentId::Codex);
        record.runtime_target = target;
        record.docker_service = Some("app".into());
        record.save(&runtime.sessions_dir).unwrap();
        let mut session = sample_active_agent_session("tab-1", window);
        session.session_id = record.id.clone();
        session.display_name = name.into();
        session.worktree_path = repo.clone();
        session.runtime_target = target;
        runtime.active_agent_sessions.insert(window.into(), session);
    }

    let list = ask(
        &mut runtime,
        &recorded,
        &tasks,
        serde_json::json!({"kind": "load_containers", "request_id": 1}),
    );
    assert_eq!(list["request_id"], 1);
    let rows = list["containers"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{list}");
    assert_eq!(rows[0]["service"], "app");
    assert_eq!(rows[0]["agents"], serde_json::json!(["Inside"]));
    assert_eq!(rows[1]["agents"], serde_json::json!([]));

    let mut stop = serde_json::json!({
        "kind": "change_container", "request_id": 2,
        "folder": rows[0]["folder"], "service": "app", "action": "stop",
    });
    let asked = ask(&mut runtime, &recorded, &tasks, stop.clone());
    assert_eq!(asked["confirm"]["agents"], serde_json::json!(["Inside"]));
    stop["agreed_agents"] = 1.into();
    let done = ask(&mut runtime, &recorded, &tasks, stop);
    assert!(
        done.get("confirm").is_none() && done.get("error").is_none(),
        "{done}"
    );
}
