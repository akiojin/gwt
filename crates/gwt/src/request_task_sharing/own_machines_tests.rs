use gwt_core::test_support::{fixture_git_command, ScopedGwtHome};

use super::{super::tests::Fixture, *};

fn unasked(_: &str) -> Result<bool, String> {
    panic!("only a GitHub address is asked about")
}

fn connect_to(project: &Path, address: &str) -> Reply {
    let address = address.into();
    answer_with(project, &Request::Connect { address }, unasked)
}

/// A machine whose settings name no address yet.
fn unset<T>(fixture: &Fixture, machine: &str, work: impl FnOnce(&Path) -> T) -> T {
    let home = fixture.directory.path().join(machine);
    let _home = ScopedGwtHome::set(&home);
    work(&fixture.project())
}

#[test]
fn an_address_is_used_once_it_answered_and_turned_off_again() {
    let fixture = Fixture::new();
    fixture.sync("laptop");
    unset(&fixture, "desk", |project| {
        let off = answer_with(project, &Request::Status, unasked);
        assert_eq!((off.address, off.error), (None, None));
        assert!(!root().exists(), "looking leaves nothing behind");

        let missing = fixture.directory.path().join("missing.git");
        let refused = connect_to(project, &missing.to_string_lossy());
        assert_eq!(refused.address, None);
        assert!(refused.error.unwrap().contains("nothing was changed"));

        let on = connect_to(project, &format!(" {} ", fixture.remote()));
        assert_eq!(on.address, Some(fixture.remote()));
        assert_eq!((on.error, on.last_error), (None, None));
        assert!(on.last_success.is_some());
        assert_eq!(on.computers.len(), 1);
        assert!(on.computers[0].requests.is_empty() && on.computers[0].work.is_empty());
        assert!(!on.this_computer.is_empty());

        let off = answer_with(project, &Request::TurnOff, unasked);
        assert_eq!((off.address, off.computers.len()), (None, 0));
    });
    assert_eq!(
        fixture.sync("laptop").machines.len(),
        1,
        "what was sent stays"
    );
}

#[test]
fn a_request_of_another_computer_is_read_with_its_title_and_goal() {
    let fixture = Fixture::new();
    fixture.track("laptop", "desk-order");
    fixture.sync("laptop");
    fixture.sync("desk");
    let reply = fixture.on("desk", |project| {
        answer_with(project, &Request::Status, unasked)
    });
    let sent = fixture.on("desk", |project| view(project).unwrap());
    let task = &sent.machines[0].tasks[0].task;
    let [request] = &reply.computers[0].requests[..] else {
        panic!("{:?}", reply.computers);
    };
    assert_eq!(request.title, task.draft.title);
    assert_eq!(request.goal, task.draft.purpose);
    assert!(!request.title.is_empty() && !request.goal.is_empty());
    assert_eq!(request.status, task.status);
}

#[test]
fn requests_that_go_on_come_before_those_that_ended() {
    let task = |title: &str, status, next: Option<&str>, wait: Option<&str>| TaskView {
        item: title.into(),
        seen: gwt_core::sharing::Version { term: 1, seq: 1 },
        changed_at: UtcTimestamp::UNIX_EPOCH,
        change_waiting: false,
        task: serde_json::from_value(serde_json::json!({
            "draft": {"id": title, "title": title, "purpose": "", "completion_conditions": [],
                "issue_numbers": [], "goal_ids": [], "assignee": null},
            "parent_id": null, "status": status, "condition_revision": 1, "review_generation": 1,
            "review_required": false, "next_action": next, "wait_reason": wait,
        }))
        .unwrap(),
    };
    let computer = computer(
        &MachineView {
            machine: gwt_core::sharing::MachineId::generate(),
            name: "laptop".into(),
            changed_at: UtcTimestamp::UNIX_EPOCH,
            tasks: vec![
                task("done", "completed", Some("nothing"), None),
                task("later", "pending", None, None),
                task("held", "waiting", Some("send it"), Some("the size")),
                task("now", "in_progress", Some("send it"), None),
            ],
        },
        &[],
        false,
    );
    let lines: Vec<_> = computer
        .requests
        .iter()
        .map(|request| (request.title.as_str(), request.next.as_deref()))
        .collect();
    assert_eq!(
        lines,
        [
            ("now", Some("send it")),
            ("held", Some("the size")),
            ("later", None),
            ("done", None)
        ]
    );
}

#[test]
fn another_address_is_used_from_the_start_and_the_first_one_again() {
    let fixture = Fixture::new();
    let second = fixture.directory.path().join("second.git");
    std::fs::create_dir_all(&second).unwrap();
    assert!(fixture_git_command(&second)
        .args(["init", "--bare", "--quiet", "."])
        .status()
        .unwrap()
        .success());
    unset(&fixture, "desk", |project| {
        for address in [
            fixture.remote(),
            second.to_string_lossy().into(),
            fixture.remote(),
        ] {
            let reply = connect_to(project, &address);
            assert_eq!((reply.error, reply.last_error), (None, None), "{address}");
            assert_eq!(reply.address, Some(address));
        }
    });
    assert_eq!(fixture.sync("laptop").machines.len(), 1);
}

#[test]
fn an_address_others_can_read_or_that_holds_a_secret_is_refused() {
    let fixture = Fixture::new();
    unset(&fixture, "desk", |project| {
        for (address, reason) in [
            ("", "Enter the address"),
            ("--upload-pack=x", "Enter the address"),
            (
                "https://me:secret@example.com/me/shared.git",
                "password or a token",
            ),
            (
                "https://secret@example.com/me/shared.git",
                "password or a token",
            ),
            (
                "ssh://me:secret@example.com/me/shared.git",
                "password or a token",
            ),
            // The fixture's own origin, written another way.
            (
                "git@example.com:me/app.git",
                "repository of the open project",
            ),
        ] {
            let reply = connect_to(project, address);
            assert!(reply.error.unwrap().contains(reason), "{address}");
            assert_eq!(reply.address, None);
        }
        let connect = Request::Connect {
            address: "https://github.com/me/shared.git".into(),
        };
        for (answer, reason) in [
            (Ok(false), "not private"),
            (Err("signed out".to_string()), "signed out"),
        ] {
            let reply = answer_with(project, &connect, |_| answer.clone());
            assert!(reply.error.unwrap().contains(reason));
            assert_eq!(reply.address, None);
        }
        assert!(!root().exists());
    });
}

#[test]
fn a_secret_written_in_the_settings_file_is_not_shown() {
    let address = "https://me:secret@example.com/me/shared.git";
    assert_eq!(
        without_sign_in(&format!("git fetch {address}: refused"), address),
        "git fetch https://example.com/me/shared.git: refused"
    );
    let ssh = "ssh://git@example.com/me/shared.git";
    assert_eq!(without_sign_in(ssh, ssh), ssh);
}

/// FR-040, AC-023: one press, the same on every computer, and the other way of
/// reaching GitHub when the first does not work here.
#[test]
fn one_press_connects_through_the_persons_own_repository() {
    let project = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let _home = ScopedGwtHome::set(home.path());
    let api = |args: &[&str]| -> Result<serde_json::Value, own_repository::Refused> {
        match args {
            ["user"] => Ok(serde_json::json!({"login": "octo"})),
            _ => Err(own_repository::Refused::Other("not now".into())),
        }
    };
    let refused = connect_mine(project.path(), &api, |_| panic!("nothing to connect to"));
    assert!(refused.unwrap_err().contains("not now"));

    let found = |args: &[&str]| match args {
        ["user"] => Ok(serde_json::json!({"login": "octo"})),
        _ => Ok(
            serde_json::json!({"name": "gwt-my-computers", "owner": {"login": "octo"},
            "visibility": "private", "description":
            "gwt uses this to share requests and work between your own computers. Keep it private."}),
        ),
    };
    let tried = std::cell::RefCell::new(Vec::new());
    let only_ssh = |address: &str| {
        tried.borrow_mut().push(address.to_string());
        let ssh = address.starts_with("git@");
        ssh.then_some(())
            .ok_or_else(|| "no way over https".to_string())
    };
    connect_mine(project.path(), &found, only_ssh).unwrap();
    assert_eq!(tried.borrow().len(), 2);
    let refused = connect_mine(project.path(), &found, |_| Err("no way".into()));
    let refused = refused.unwrap_err();
    assert!(
        refused.contains("octo/gwt-my-computers") && refused.contains("no way"),
        "{refused}"
    );
}

/// FR-040: an address the person chose is not replaced by a press on a screen
/// that was open before.
#[test]
fn one_press_leaves_a_chosen_address() {
    let fixture = Fixture::new();
    fixture.on("desk", |project| {
        let chosen = configured_remote();
        assert!(chosen.is_some());
        let unasked = |_: &[&str]| -> Result<serde_json::Value, own_repository::Refused> {
            panic!("GitHub is not asked")
        };
        let refused = connect_mine(project, &unasked, |_| panic!("nothing is connected"));
        assert!(refused.unwrap_err().contains("already connected"));
        assert_eq!(configured_remote(), chosen);
    });
}
