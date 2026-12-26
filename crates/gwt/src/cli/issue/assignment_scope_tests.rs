//! Issue #8951: areas and shared items on the assignment record.

use super::*;
use gwt_core::test_support::{ScopedEnvOverride, ScopedGwtHome};
use serde_json::{json, Value};
use std::path::PathBuf;

const ISSUE: u64 = 42;

struct Project {
    _temp: tempfile::TempDir,
    _home: ScopedGwtHome,
    root: PathBuf,
    sessions: PathBuf,
    members: Vec<String>,
}

impl Project {
    /// Two members implement Issue 42 in one worktree; nobody has an area.
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let home = ScopedGwtHome::set(temp.path().join("home"));
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let roster = crate::agent_names::mutate_project_roster(
            &root,
            &sessions,
            crate::agent_names::AgentRosterAction::Resize { size: 4 },
            None,
        )
        .unwrap();
        crate::pm_registry::try_register_pm(
            &crate::pm_registry::pm_prefs_path_for_repo_path(&root),
            crate::pm_registry::PmRegistration {
                session_id: "scope-pm".into(),
                agent_id: "codex".into(),
                worktree_path: root.to_string_lossy().into_owned(),
                created_at: None,
                consecutive_crashes: 0,
                next_not_before: None,
            },
            |_| false,
        )
        .unwrap();
        let project = Self {
            _temp: temp,
            _home: home,
            root,
            sessions,
            members: roster
                .members
                .iter()
                .map(|member| member.agent_member_id.clone())
                .collect(),
        };
        project.assign("first", ISSUE, "shared-worktree");
        project.assign("second", ISSUE, "shared-worktree");
        project
    }

    fn prefs(&self) -> crate::IssueMonitorPrefs {
        crate::load_issue_monitor_prefs(&crate::issue_monitor_prefs_path_for_repo_path(&self.root))
            .unwrap()
    }

    /// Reserve an idle member and bind a Session of that worktree.
    fn assign(&self, reservation: &str, issue: u64, worktree: &str) -> String {
        let tool = self.prefs().agent_roster.unwrap().members[0]
            .agent_id
            .clone()
            .unwrap();
        let member = crate::agent_names::reserve_project_member_for_agent(
            &self.root,
            &self.sessions,
            reservation,
            Some(issue),
            None,
            None,
            None,
            &tool,
            None,
        )
        .unwrap()
        .agent_member_id;
        let worktree = self.root.join(worktree);
        std::fs::create_dir_all(&worktree).unwrap();
        let session = gwt_agent::Session::new(
            &worktree,
            format!("work/issue-{issue}"),
            gwt_agent::AgentId::ClaudeCode,
        );
        session.save(&self.sessions).unwrap();
        crate::agent_names::bind_project_member_session(
            &self.root,
            &member,
            reservation,
            &session.id,
        )
        .unwrap();
        member
    }

    fn call(&self, session: &str, operation: &str, params: Value) -> Result<Value, String> {
        let _caller = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, session);
        let crate::cli::CliCommand::Issue(command) =
            crate::cli::json_envelope::parse_operation(operation, &params).unwrap()
        else {
            panic!("expected an Issue command")
        };
        let mut out = String::new();
        run(
            &mut crate::cli::TestEnv::new(self.root.clone()),
            command,
            &mut out,
        )
        .map_err(|error| error.to_string())?;
        Ok(serde_json::from_str(out.trim()).unwrap())
    }

    fn set(&self, reservation: &str, areas: Value, shared: Value) -> Result<Value, String> {
        self.call(
            "scope-pm",
            "issue.monitor.assignment.set_scope",
            json!({"reservation_id": reservation, "areas": areas, "shared": shared}),
        )
    }

    fn read(&self) -> Value {
        // Any member may read, not only the PM.
        self.call("some-member", "issue.monitor.assignment.read", json!({}))
            .unwrap()
    }

    /// The saved assignment records, straight from the project prefs.
    fn records(&self) -> Value {
        serde_json::to_value(
            self.prefs()
                .agent_roster
                .unwrap()
                .members
                .into_iter()
                .filter_map(|member| Some((member.agent_member_id, member.assignment?)))
                .collect::<std::collections::BTreeMap<_, _>>(),
        )
        .unwrap()
    }
}

fn row<'a>(snapshot: &'a Value, reservation: &str) -> &'a Value {
    snapshot["assignments"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["reservation_id"] == reservation)
        .unwrap_or_else(|| panic!("no {reservation}: {snapshot}"))
}

/// AC-1, AC-2: the record alone names one owner of every area and shared item.
#[test]
fn the_record_names_one_owner_of_each_area_and_shared_item() {
    let project = Project::new();
    project
        .set(
            "first",
            json!(["GUI"]),
            json!([
                {"kind": "generated", "path": "./web/dist/app.js"},
                {"kind": "file", "path": "src/lib.rs"}
            ]),
        )
        .unwrap();
    project
        .set(
            "second",
            json!(["CLI", "daemon"]),
            json!([{"kind": "dependency_lock", "path": "Cargo.lock"}]),
        )
        .unwrap();

    let read = project.read();
    let (first, second) = (row(&read, "first"), row(&read, "second"));
    assert_ne!(first["agent_member_id"], second["agent_member_id"]);
    assert_eq!(first["areas"], json!(["GUI"]));
    assert_eq!(second["areas"], json!(["CLI", "daemon"]));
    assert_eq!(
        first["shared"],
        json!([
            {"kind": "generated", "path": "web/dist/app.js"},
            {"kind": "file", "path": "src/lib.rs"}
        ])
    );
    assert_eq!(
        second["shared"],
        json!([{"kind": "dependency_lock", "path": "Cargo.lock"}])
    );
    let records = project.records();
    for assignment in [first, second] {
        let member = assignment["agent_member_id"].as_str().unwrap();
        assert_eq!(records[member]["scope"]["areas"], assignment["areas"]);
        assert_eq!(records[member]["scope"]["shared"], assignment["shared"]);
    }

    // A second owner is refused under any spelling or kind; nothing moves.
    for (areas, shared, taken) in [
        (
            json!([]),
            json!([{"kind": "file", "path": "src//lib.rs"}]),
            "src/lib.rs",
        ),
        (
            json!([]),
            json!([{"kind": "file", "path": "web/dist/app.js"}]),
            "web/dist/app.js",
        ),
        (json!([" GUI "]), json!([]), "GUI"),
    ] {
        let refused = project.set("second", areas, shared).unwrap_err();
        assert!(refused.contains(taken), "{refused}");
        assert!(
            refused.contains(first["agent_member_id"].as_str().unwrap()),
            "names the current owner: {refused}"
        );
        assert_eq!(project.read(), read);
    }
    // Another worktree has its own lock file.
    project.assign("elsewhere", 43, "other-worktree");
    project
        .set(
            "elsewhere",
            json!(["GUI"]),
            json!([{"kind": "dependency_lock", "path": "Cargo.lock"}]),
        )
        .unwrap();
    // Handing an item over takes a release first.
    project.set("second", json!(["CLI"]), json!([])).unwrap();
    project
        .set(
            "first",
            json!(["GUI"]),
            json!([{"kind": "dependency_lock", "path": "Cargo.lock"}]),
        )
        .unwrap();
}

/// AC-3, AC-6: writing an area changes that one field and creates no record.
#[test]
fn an_area_changes_only_its_own_assignment_field() {
    let project = Project::new();
    let legacy = project.records();
    assert!(
        !legacy.to_string().contains("scope"),
        "an assignment without an area keeps the previous format"
    );
    let stripped = |prefs: crate::IssueMonitorPrefs| {
        let mut value = serde_json::to_value(prefs).unwrap();
        value
            .as_object_mut()
            .unwrap()
            .remove("agent_registry_revision");
        let roster = value["agent_roster"].as_object_mut().unwrap();
        roster.remove("revision");
        for member in roster["members"].as_array_mut().unwrap() {
            if let Some(assignment) = member["assignment"].as_object_mut() {
                assignment.remove("scope");
            }
        }
        value
    };
    let before = stripped(project.prefs());
    project.set("first", json!(["GUI"]), json!([])).unwrap();
    assert!(project.records().to_string().contains("GUI"));
    assert_eq!(stripped(project.prefs()), before);

    // An empty scope returns the record to what it was.
    project.set("first", json!([]), json!([])).unwrap();
    assert_eq!(project.records(), legacy);
}

/// The paths of an area have one owner each, stay when a later write names
/// none, and may nest.
#[test]
fn area_paths_have_one_owner_and_stay_until_named_again() {
    let project = Project::new();
    let set = |reservation: &str, paths: Value| {
        project.call(
            "scope-pm",
            "scheduler.assignment.set_scope",
            json!({"reservation_id": reservation, "areas": [], "paths": paths, "shared": []}),
        )
    };
    set("first", json!(["./web/", "docs"])).unwrap();
    assert_eq!(
        row(&project.read(), "first")["paths"],
        json!(["web", "docs"])
    );

    let read = project.read();
    for paths in [
        json!(["web"]),
        json!(["../x"]),
        json!(["/etc"]),
        json!(["src/*.rs"]),
        json!(["."]),
    ] {
        let refused = set("second", paths.clone()).unwrap_err();
        assert!(!refused.is_empty(), "{paths}");
        assert_eq!(project.read(), read, "{paths}");
    }
    let taken = project
        .set(
            "second",
            json!([]),
            json!([{"kind": "file", "path": "web"}]),
        )
        .unwrap_err();
    assert!(taken.contains("web"), "{taken}");
    set("second", json!(["web/cli"])).unwrap();

    project.set("first", json!(["GUI"]), json!([])).unwrap();
    assert_eq!(
        row(&project.read(), "first")["paths"],
        json!(["web", "docs"])
    );
    set("first", json!([])).unwrap();
    assert_eq!(row(&project.read(), "first")["paths"], json!([]));
}

/// AC-4: nobody needs an area to start, and an area stops nobody.
#[test]
fn members_without_an_area_start_and_keep_working() {
    let project = Project::new();
    project.assign("third", ISSUE, "shared-worktree");
    project
        .set("first", json!(["everything"]), json!([]))
        .unwrap();
    project.assign("fourth", ISSUE, "shared-worktree");
    let read = project.read();
    for reservation in ["first", "second", "third", "fourth"] {
        assert!(row(&read, reservation)["session_id"].is_string());
    }
    assert_eq!(project.members.len(), 4);
}

/// AC-5: only the registered PM writes, and only to the reservation it read.
#[test]
fn a_replaced_reservation_or_another_caller_cannot_write() {
    let project = Project::new();
    project.set("first", json!(["GUI"]), json!([])).unwrap();
    let write = |session: &str, reservation: &str| {
        project.call(
            session,
            "issue.monitor.assignment.set_scope",
            json!({"reservation_id": reservation, "areas": ["CLI"], "shared": []}),
        )
    };
    let before = project.records();
    let refused = write("some-member", "first").unwrap_err();
    assert!(refused.contains("registered project PM"), "{refused}");
    assert_eq!(project.records(), before);

    // The same member now holds another reservation.
    let path = crate::issue_monitor_prefs_path_for_repo_path(&project.root);
    crate::try_mutate_issue_monitor_prefs(&path, |prefs| {
        let roster = prefs.agent_roster.as_mut().unwrap();
        for assignment in roster.members.iter_mut().flat_map(|m| &mut m.assignment) {
            if assignment.reservation_id == "first" {
                assignment.reservation_id = "replacement".into();
            }
        }
        roster.revision += 1;
        Ok(())
    })
    .unwrap();
    let before = project.records();
    let refused = write("scope-pm", "first").unwrap_err();
    assert!(refused.contains("first"), "{refused}");
    assert_eq!(project.records(), before);
    write("scope-pm", "replacement").unwrap();
}
