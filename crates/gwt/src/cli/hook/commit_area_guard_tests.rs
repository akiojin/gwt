use super::*;
use gwt_core::test_support::{ScopedEnvOverride, ScopedGwtHome};
use serde_json::json;

const ISSUE: u64 = 42;

/// Two members implement one Issue in one worktree: the first leads the
/// screens, the second the command line.
struct Shared {
    _temp: tempfile::TempDir,
    _home: ScopedGwtHome,
    root: PathBuf,
    sessions: PathBuf,
    first: String,
    second: String,
}

impl Shared {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let home = ScopedGwtHome::set(temp.path().join("home"));
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let mut shared = Self {
            _temp: temp,
            _home: home,
            root,
            sessions,
            first: String::new(),
            second: String::new(),
        };
        shared.git(&["init", "-q"]);
        for file in ["web/app.js", "web/cli/help.js", "src/cli.rs", "Cargo.lock"] {
            shared.write(file, "base");
        }
        shared.git(&["add", "-A"]);
        shared.git(&["commit", "-q", "-m", "base"]);
        crate::agent_names::mutate_project_roster(
            &shared.root,
            &shared.sessions,
            crate::agent_names::AgentRosterAction::Resize { size: 4 },
            None,
        )
        .unwrap();
        shared.first = shared.assign("first", &shared.root.clone());
        shared.second = shared.assign("second", &shared.root.clone());
        shared.lead("first", &["web"], &[]);
        shared.lead("second", &["src", "web/cli"], &["Cargo.lock"]);
        shared
    }

    fn git(&self, args: &[&str]) {
        let output = gwt_core::process::hidden_command("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .current_dir(&self.root)
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
    }

    fn write(&self, file: &str, text: &str) {
        let path = self.root.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn assign(&self, reservation: &str, worktree: &Path) -> String {
        let prefs = crate::issue_monitor_prefs_path_for_repo_path(&self.root);
        let tool = crate::load_issue_monitor_prefs(&prefs)
            .unwrap()
            .agent_roster
            .unwrap()
            .members[0]
            .agent_id
            .clone()
            .unwrap();
        let member = crate::agent_names::reserve_project_member_for_agent(
            &self.root,
            &self.sessions,
            reservation,
            Some(ISSUE),
            None,
            None,
            None,
            &tool,
            None,
        )
        .unwrap()
        .agent_member_id;
        let session = gwt_agent::Session::new(worktree, "work/issue-42", gwt_agent::AgentId::Codex);
        session.save(&self.sessions).unwrap();
        crate::agent_names::bind_project_member_session(
            &self.root,
            &member,
            reservation,
            &session.id,
        )
        .unwrap();
        session.id
    }

    fn lead(&self, reservation: &str, paths: &[&str], locks: &[&str]) {
        use crate::assignment_scope::*;
        mutate_assignment_scope(
            &self.root,
            &self.sessions,
            AssignmentScopeAction::Set {
                reservation_id: reservation.into(),
                scope: AssignmentScope {
                    areas: Vec::new(),
                    paths: paths.iter().map(|path| path.to_string()).collect(),
                    shared: locks
                        .iter()
                        .map(|path| SharedItem {
                            kind: SharedItemKind::DependencyLock,
                            path: path.to_string(),
                        })
                        .collect(),
                },
                keep_paths: false,
            },
        )
        .unwrap();
    }

    fn run_in(&self, cwd: &Path, session: &str, command: &str) -> HookOutput {
        let event = HookEvent::read_from_str(
            &json!({"tool_name": "Bash", "tool_input": {"command": command}, "cwd": cwd})
                .to_string(),
        )
        .unwrap()
        .unwrap();
        evaluate(&event, &self.root, &self.sessions, session)
    }

    /// The files the first member's command is refused for.
    fn refused(&self, command: &str) -> Vec<String> {
        refused_files(&self.run_in(&self.root, &self.first, command))
    }
}

fn refused_files(output: &HookOutput) -> Vec<String> {
    let HookOutput::PreToolUsePermission { detail, .. } = output else {
        assert_eq!(*output, HookOutput::Silent);
        return Vec::new();
    };
    detail
        .lines()
        .filter_map(|line| line.strip_prefix("- `")?.split_once('`'))
        .map(|(file, _)| file.to_string())
        .collect()
}

/// AC-007: the other member's staged file stops the commit and is named; the
/// caller's own files go through.
#[test]
fn a_commit_that_mixes_in_another_members_file_is_stopped_and_names_it() {
    let shared = Shared::new();
    shared.write("web/app.js", "mine");
    shared.write("src/cli.rs", "theirs");
    shared.git(&["add", "web/app.js"]);
    assert!(shared.refused("git commit -m 'mine'").is_empty());

    shared.git(&["add", "src/cli.rs"]);
    let output = shared.run_in(&shared.root, &shared.first, "git commit -m mine");
    assert_eq!(refused_files(&output), ["src/cli.rs"]);
    let HookOutput::PreToolUsePermission {
        summary, detail, ..
    } = &output
    else {
        panic!("{output:?}");
    };
    assert_eq!(summary, COMMIT_AREA_SUMMARY);
    assert!(detail.contains("is led by"), "{detail}");

    // Naming one's own files is the way out it offers, and it works.
    assert!(shared
        .refused("git commit -m mine -- web/app.js")
        .is_empty());
    // The same staging area reads the other way round for the other member.
    assert_eq!(
        refused_files(&shared.run_in(&shared.root, &shared.second, "git commit -m x")),
        ["web/app.js"]
    );
}

#[test]
fn the_closest_recorded_path_decides_and_an_unled_file_stops_nobody() {
    let shared = Shared::new();
    shared.write("web/cli/help.js", "theirs");
    shared.write("Cargo.lock", "theirs");
    shared.write("README.md", "nobody leads this");
    shared.write("web-tools/run.js", "nor this");
    assert_eq!(
        shared.refused("git add -A && git commit -m all"),
        ["Cargo.lock", "web/cli/help.js"]
    );
    assert!(shared
        .refused("git add README.md web-tools && git commit -m docs")
        .is_empty());
}

#[test]
fn what_the_same_command_stages_counts() {
    let shared = Shared::new();
    shared.write("web/app.js", "mine");
    shared.write("src/cli.rs", "theirs");
    shared.write("src/new.rs", "theirs, untracked");
    for (command, files) in [
        ("git commit -am all", vec!["src/cli.rs"]),
        ("git commit --all --message=all", vec!["src/cli.rs"]),
        ("git add -u && git commit -m x", vec!["src/cli.rs"]),
        (
            "git add . && git commit -m x",
            vec!["src/cli.rs", "src/new.rs"],
        ),
        (
            "cd src && git add . && git commit -m x",
            vec!["src/cli.rs", "src/new.rs"],
        ),
        ("git -C src add new.rs; git commit -m x", vec!["src/new.rs"]),
        (
            "git rm -q src/cli.rs && git commit -m x",
            vec!["src/cli.rs"],
        ),
        ("git commit -m x -- .", vec!["src/cli.rs"]),
        (
            "bash -c 'git add src/new.rs && git commit -m x'",
            vec!["src/new.rs"],
        ),
        (
            "git add src/new.rs && git commit -m x -- src/new.rs",
            vec!["src/new.rs"],
        ),
        ("git add web && git commit -m x", vec![]),
        (
            "git add src && git add web && git commit -m x -- web",
            vec![],
        ),
        ("git add -n src && git commit -m x", vec![]),
        ("git add src && git commit --dry-run", vec![]),
        ("git status && echo git commit src", vec![]),
        ("git commit -m 'git add src/cli.rs' web/app.js", vec![]),
        // A name the shell fills in cannot be known here.
        ("git commit -m x -- $FILES", vec![]),
    ] {
        assert_eq!(shared.refused(command), files, "{command}");
    }
}

#[test]
fn unstaging_in_the_same_command_is_a_way_out() {
    let shared = Shared::new();
    shared.write("web/app.js", "mine");
    shared.write("src/cli.rs", "theirs");
    shared.write("src/new.rs", "theirs, untracked");
    shared.git(&["add", "-A"]);
    assert_eq!(
        shared.refused("git commit -m x"),
        ["src/cli.rs", "src/new.rs"]
    );
    for command in [
        "git restore --staged src && git commit -m x",
        "git reset -q HEAD -- src && git commit -m x",
        "git reset -q && git add web && git commit -m x",
    ] {
        assert!(shared.refused(command).is_empty(), "{command}");
    }
    assert_eq!(
        shared.refused("git restore --staged src/cli.rs && git commit -m x"),
        ["src/new.rs"]
    );
}

#[test]
fn a_path_named_on_purpose_goes_through_and_only_that_path() {
    let shared = Shared::new();
    shared.write("src/cli.rs", "agreed");
    shared.write("src/new.rs", "not agreed");
    shared.git(&["add", "-A"]);
    assert_eq!(
        shared.refused("git -c gwt.includePath=src/cli.rs commit -m x"),
        ["src/new.rs"]
    );
    assert!(shared
        .refused("git -c gwt.includePath=src/cli.rs -c gwt.includepath=./src/new.rs commit -m x")
        .is_empty());
    assert!(shared
        .refused("git -c gwt.includePath=src commit -m x")
        .is_empty());
}

/// The third question of the triage: legitimate work is not hit.
#[test]
fn a_merge_a_private_index_and_another_repository_are_left_alone() {
    let shared = Shared::new();
    shared.write("src/cli.rs", "theirs");
    shared.git(&["add", "-A"]);
    for command in [
        "GIT_INDEX_FILE=/tmp/mine git commit -m x",
        "git merge --no-commit origin/develop; git commit --no-edit",
    ] {
        assert!(shared.refused(command).is_empty(), "{command}");
    }
    let other = shared.root.join("nested");
    std::fs::create_dir_all(other.join(".git")).unwrap();
    assert_eq!(
        shared.run_in(&other, &shared.first, "git commit -m x"),
        HookOutput::Silent
    );
    std::fs::write(shared.root.join(".git/MERGE_HEAD"), "").unwrap();
    assert!(shared.refused("git commit --no-edit").is_empty());
}

/// Open item 5: a member without an area is stopped by the areas of others
/// only, and a record without paths stops nobody.
#[test]
fn only_a_recorded_path_of_someone_here_stops_a_commit() {
    let shared = Shared::new();
    shared.write("src/cli.rs", "changed");
    shared.git(&["add", "-A"]);
    let third = shared.assign("third", &shared.root.clone());
    let commit =
        |session: &str| refused_files(&shared.run_in(&shared.root, session, "git commit -m x"));
    assert_eq!(commit(&third), ["src/cli.rs"]);
    assert_eq!(commit("not-in-the-roster"), ["src/cli.rs"]);

    shared.lead("second", &[], &[]);
    assert!(commit(&third).is_empty());

    // The same paths in another worktree are another copy of the files.
    let elsewhere = shared.root.parent().unwrap().join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    shared.assign("fourth", &elsewhere);
    shared.lead("fourth", &["src"], &[]);
    assert!(commit(&shared.first).is_empty());
}

/// The policy every agent's tool call passes through asks this check.
#[test]
fn the_tool_policy_asks_it_for_the_calling_session() {
    let shared = Shared::new();
    shared.write("src/cli.rs", "theirs");
    shared.git(&["add", "-A"]);
    let input = json!({
        "tool_name": "Bash",
        "tool_input": {"command": "git commit -m x"},
        "cwd": shared.root,
    })
    .to_string();
    let event = HookEvent::read_from_str(&input).unwrap().unwrap();
    let policy = |session: &str| {
        let _caller = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, session);
        super::super::workflow_policy::evaluate_input(&event, &input, &shared.root).unwrap()
    };
    let refused = policy(&shared.first);
    assert!(
        matches!(&refused, HookOutput::PreToolUsePermission { summary, .. } if summary == COMMIT_AREA_SUMMARY),
        "{refused:?}"
    );
    assert_eq!(policy(&shared.second), HookOutput::Silent);
}
