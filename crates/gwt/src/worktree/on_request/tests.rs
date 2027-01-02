use std::path::PathBuf;

use super::*;

const LOCAL_ONLY: BranchCleanupOptions = BranchCleanupOptions {
    delete_remote: false,
    force_filesystem_delete: false,
};

/// A repository with an `origin/develop` that already holds its only commit.
struct Fixture {
    tmp: tempfile::TempDir,
    _home: gwt_core::test_support::ScopedGwtHome,
    _codex_home: gwt_core::test_support::ScopedEnvOverride,
    repo: PathBuf,
}

fn git(cwd: &Path, args: &[&str]) -> String {
    let output = gwt_core::process::hidden_command("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("git");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let home = gwt_core::test_support::ScopedGwtHome::set(tmp.path().join("home"));
        let codex_home = tmp.path().join("codex");
        std::fs::create_dir_all(&codex_home).expect("codex home");
        let codex_home = gwt_core::test_support::ScopedEnvOverride::set("CODEX_HOME", &codex_home);
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        git(&repo, &["init", "-q", "-b", "develop"]);
        for (key, value) in [
            ("maintenance.auto", "false"),
            ("gc.auto", "0"),
            ("user.email", "t@example.com"),
            ("user.name", "t"),
            ("remote.origin.url", "https://github.com/owner/project.git"),
            // A launch fetches the remote. No test may wait for GitHub, so the
            // fetch ends at a closed port of this machine.
            ("http.proxy", "http://127.0.0.1:9"),
        ] {
            git(&repo, &["config", key, value]);
        }
        std::fs::write(repo.join(".gitignore"), "tasks/todo.md\n.env\n.gwt/*\n").expect("ignore");
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "init"]);
        git(
            &repo,
            &["update-ref", "refs/remotes/origin/develop", "HEAD"],
        );
        Self {
            tmp,
            _home: home,
            _codex_home: codex_home,
            repo,
        }
    }

    fn worktree(&self, name: &str) -> PathBuf {
        let path = self.tmp.path().join("work").join(name);
        git(
            &self.repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                &format!("work/{name}"),
                path.to_str().expect("utf8"),
            ],
        );
        path
    }

    fn remove(&self, branches: &[&str], active: &[&str]) -> Vec<BranchCleanupResultEntry> {
        let branches: Vec<String> = branches.iter().map(ToString::to_string).collect();
        let active = active.iter().map(ToString::to_string).collect();
        remove_branches(&self.repo, &branches, &active, LOCAL_ONLY, |_| {})
    }

    fn has_branch(&self, branch: &str) -> bool {
        !git(&self.repo, &["branch", "--list", branch])
            .trim()
            .is_empty()
    }
}

/// settings-and-profiles FR-045: a branch the settings protect stays, though
/// everything in it has landed.
#[test]
fn a_branch_protected_in_the_settings_stays() {
    let fixture = Fixture::new();
    let kept = fixture.worktree("issue-1");
    fixture.worktree("issue-2");
    let path = gwt_core::paths::gwt_config_path();
    std::fs::create_dir_all(path.parent().expect("config folder")).expect("config folder");
    std::fs::write(path, "protected_branches = [\"work/issue-1\"]\n").expect("settings");

    let results = fixture.remove(&["work/issue-1", "work/issue-2"], &[]);

    assert_eq!(results[0].status, BranchCleanupResultStatus::Failed);
    assert!(
        results[0].message.contains("protected in the gwt settings"),
        "{}",
        results[0].message
    );
    assert!(kept.is_dir() && fixture.has_branch("work/issue-1"));
    assert_eq!(results[1].status, BranchCleanupResultStatus::Success);
    assert!(!fixture.has_branch("work/issue-2"));
}

/// The requested merged worktree goes with its branch, and what its agent
/// wrote down is copied out first.
#[test]
fn removes_a_merged_worktree_and_keeps_a_copy_of_its_records() {
    let fixture = Fixture::new();
    let worktree = fixture.worktree("issue-1");
    let other = fixture.worktree("issue-2");
    std::fs::create_dir_all(worktree.join("tasks")).expect("tasks");
    std::fs::write(worktree.join("tasks/todo.md"), "- [x] done\n").expect("record");
    let mut phases = Vec::new();

    let results = remove_branches(
        &fixture.repo,
        &["work/issue-1".to_string()],
        &HashSet::new(),
        LOCAL_ONLY,
        |progress| phases.push(progress.phase),
    );

    assert_eq!(
        results[0].status,
        BranchCleanupResultStatus::Success,
        "{results:?}"
    );
    assert!(!worktree.exists() && !fixture.has_branch("work/issue-1"));
    assert!(other.is_dir() && fixture.has_branch("work/issue-2"));
    let archive = results[0]
        .message
        .rsplit_once("records are in ")
        .map(|(_, path)| PathBuf::from(path))
        .expect("the result names the copy");
    assert_eq!(
        std::fs::read_to_string(archive.join("tasks/todo.md")).expect("copy"),
        "- [x] done\n"
    );
    assert_eq!(
        phases,
        [
            BranchCleanupProgressPhase::Running,
            BranchCleanupProgressPhase::Done
        ]
    );
}

/// A row says "merged" from its pull request; commits added since, edits and
/// files only this worktree holds must survive the click.
#[test]
fn keeps_whatever_is_only_in_the_worktree() {
    let fixture = Fixture::new();
    let ahead = fixture.worktree("20261224-ahead");
    std::fs::write(ahead.join("after-merge.txt"), "new work").expect("write");
    git(&ahead, &["add", "."]);
    git(&ahead, &["commit", "-q", "-m", "after the merge"]);
    let dirty = fixture.worktree("dirty");
    std::fs::write(dirty.join(".gitignore"), "edited\n").expect("edit");
    let secret = fixture.worktree("secret");
    std::fs::write(secret.join(".env"), "KEY=value").expect("env");
    let running = fixture.worktree("running");
    let missing = fixture.worktree("missing");
    std::fs::rename(&missing, fixture.tmp.path().join("elsewhere")).expect("move");

    let results = fixture.remove(
        &[
            "work/20261224-ahead",
            "work/dirty",
            "work/secret",
            "work/running",
            "work/missing",
            "develop",
        ],
        &["work/running"],
    );

    for (result, reason) in results.iter().zip([
        "not merged into origin/develop",
        "uncommitted changes",
        ".env",
        "an agent is working on it",
        "its folder is missing",
        "not a gwt work/ branch",
    ]) {
        assert_eq!(
            result.status,
            BranchCleanupResultStatus::Failed,
            "{result:?}"
        );
        assert!(
            result.message.starts_with("Kept: ") && result.message.contains(reason),
            "{result:?}"
        );
        assert!(fixture.has_branch(&result.branch), "{result:?}");
    }
    assert!(ahead.join("after-merge.txt").is_file() && dirty.is_dir());
    assert!(secret.join(".env").is_file() && running.is_dir());
}

/// The worktree may be gone while the branch is still listed.
#[test]
fn removes_a_branch_without_a_worktree_only_when_it_is_merged() {
    let fixture = Fixture::new();
    git(&fixture.repo, &["branch", "work/issue-3"]);
    let ahead = fixture.worktree("issue-4");
    git(&ahead, &["commit", "-q", "--allow-empty", "-m", "ahead"]);
    git(
        &fixture.repo,
        &[
            "worktree",
            "remove",
            "--force",
            ahead.to_str().expect("utf8"),
        ],
    );

    let results = fixture.remove(&["work/issue-3", "work/issue-4", "work/issue-5"], &[]);

    assert_eq!(
        results[0].status,
        BranchCleanupResultStatus::Success,
        "{results:?}"
    );
    assert!(!fixture.has_branch("work/issue-3"));
    assert!(results[1].message.contains("not merged"), "{results:?}");
    assert!(fixture.has_branch("work/issue-4"));
    assert_eq!(results[2].message, "Branch not found");
}

/// What is judged is what goes: a name can lead Git to another branch.
#[test]
fn deletes_the_judged_branch_itself_and_not_one_of_a_similar_name() {
    let fixture = Fixture::new();
    let repo = &fixture.repo;
    git(
        repo,
        &[
            "symbolic-ref",
            "refs/heads/work/alias",
            "refs/heads/develop",
        ],
    );
    let ahead = fixture.worktree("issue-7");
    git(&ahead, &["commit", "-q", "--allow-empty", "-m", "ahead"]);
    git(repo, &["tag", "origin/develop", "work/issue-7"]);

    let results = fixture.remove(&["work/alias", "work/issue-7"], &[]);

    assert_eq!(
        results[0].status,
        BranchCleanupResultStatus::Success,
        "{results:?}"
    );
    assert!(!fixture.has_branch("work/alias") && fixture.has_branch("develop"));
    assert!(results[1].message.contains("not merged"), "{results:?}");
}

/// Issue #9053: Git outside gwt takes no gwt lock. A commit it makes in the
/// worktree after the check was never judged, so it must not go with the branch.
#[test]
fn a_commit_made_after_the_check_is_not_deleted() {
    let fixture = Fixture::new();
    let worktree = fixture.worktree("issue-9");
    let late = worktree.clone();
    removal::after_judging::once(move || {
        git(&late, &["commit", "-q", "--allow-empty", "-m", "late"]);
    });

    let results = fixture.remove(&["work/issue-9"], &[]);

    assert_eq!(
        results[0].status,
        BranchCleanupResultStatus::Failed,
        "{results:?}"
    );
    assert!(results[0].message.contains("moved from"), "{results:?}");
    assert_eq!(
        git(&fixture.repo, &["log", "-1", "--format=%s", "work/issue-9"]).trim(),
        "late"
    );
    assert!(worktree.is_dir());

    // The new commit is judged like any other.
    let results = fixture.remove(&["work/issue-9"], &[]);
    assert!(results[0].message.contains("not merged"), "{results:?}");
}

/// Issue #9053: a launch has chosen the worktree, and neither its process nor
/// its Session exists yet.
#[test]
fn keeps_the_worktree_a_launch_is_being_prepared_in() {
    use crate::project_runtime::launch::{
        prepare_agent_launch, AgentLaunchEvent, AgentLaunchInput,
    };
    use std::sync::{Arc, Mutex};

    let fixture = Fixture::new();
    let worktree = fixture.worktree("issue-10");
    let config = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::ClaudeCode)
        .branch("work/issue-10")
        .build();
    let during = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&during);
    let repo = fixture.repo.clone();

    // Whether this host can start the agent does not matter here.
    let launch = prepare_agent_launch(
        AgentLaunchInput {
            sessions_dir: gwt_core::paths::gwt_sessions_dir(),
            project_root: fixture.repo.display().to_string(),
            window_id: "window".to_string(),
            config,
            profile_config_path: gwt_core::paths::gwt_config_path(),
            agent_capability_issuer: None,
            prepared_manual_launch_claim: None,
            scheduler_trust_candidate: None,
            scheduler_launch: false,
            pm_restore_prior: None,
        },
        move |event| {
            if matches!(
                event,
                AgentLaunchEvent::Stage(crate::launch_stage::LaunchStage::Configuration)
            ) {
                seen.lock().expect("results").extend(remove_branches(
                    &repo,
                    &["work/issue-10".to_string()],
                    &HashSet::new(),
                    LOCAL_ONLY,
                    |_| {},
                ));
            }
        },
    );

    let during = during.lock().expect("results");
    assert_eq!(during.len(), 1, "the launch chose its worktree");
    assert!(
        during[0].message.contains("an agent is being started"),
        "{during:?}"
    );
    assert!(worktree.is_dir());

    // The hold ends with the launch, not with the gwt that made it.
    drop(launch);
    assert!(
        crate::launch_runtime::exclude_launches_from_worktree(&worktree)
            .expect("lock")
            .is_some()
    );
}

/// The other order: the cleanup had started when the launch chose the same
/// worktree. The launch waits, sees that it is gone and creates it anew.
#[test]
fn a_launch_that_chose_a_worktree_being_removed_creates_it_anew() {
    let fixture = Fixture::new();
    let worktree = fixture.worktree("issue-11");
    let removal = crate::launch_runtime::exclude_launches_from_worktree(&worktree)
        .expect("lock")
        .expect("no launch holds it");
    let repo = fixture.repo.clone();
    let gone = worktree.clone();
    crate::launch_runtime::before_worktree_hold::once(move || {
        git(
            &repo,
            &[
                "worktree",
                "remove",
                "--force",
                gone.to_str().expect("utf8"),
            ],
        );
        drop(removal);
    });
    let mut config = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::ClaudeCode)
        .branch("work/issue-11")
        .build();

    let hold = crate::launch_runtime::resolve_and_hold_launch_worktree(&fixture.repo, &mut config)
        .expect("resolved")
        .expect("held");

    let chosen = config.working_dir.expect("a worktree");
    assert_eq!(
        git(&chosen, &["branch", "--show-current"]).trim(),
        "work/issue-11"
    );
    assert!(
        crate::launch_runtime::exclude_launches_from_worktree(&chosen)
            .expect("lock")
            .is_none()
    );
    drop(hold);
}

/// Projects that ship from `main` have no `origin/develop`.
#[test]
fn compares_with_main_where_there_is_no_develop() {
    let fixture = Fixture::new();
    git(
        &fixture.repo,
        &["update-ref", "refs/remotes/origin/main", "HEAD"],
    );
    let ahead = fixture.worktree("issue-6");
    git(&ahead, &["commit", "-q", "--allow-empty", "-m", "ahead"]);
    // `main` alone holds it: with an `origin/develop` that is not enough.
    git(&ahead, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    let results = fixture.remove(&["work/issue-6"], &[]);
    assert!(results[0].message.contains("origin/develop"), "{results:?}");

    git(
        &fixture.repo,
        &["update-ref", "-d", "refs/remotes/origin/develop"],
    );
    let results = fixture.remove(&["work/issue-6"], &[]);
    assert_eq!(
        results[0].status,
        BranchCleanupResultStatus::Success,
        "{results:?}"
    );
    assert!(!ahead.exists());
}

/// "Also delete matching remote branches" means the branch of that name, and
/// only what is merged: the upstream may be the base branch itself, and the
/// remote branch may hold somebody's later push.
#[test]
fn deletes_only_the_merged_remote_branch_of_the_same_name() {
    let fixture = Fixture::new();
    let origin = fixture.tmp.path().join("origin.git");
    let origin_path = origin.to_str().expect("utf8");
    git(
        &fixture.repo,
        &["init", "-q", "--bare", "-b", "develop", origin_path],
    );
    git(&fixture.repo, &["config", "remote.origin.url", origin_path]);
    git(
        &fixture.repo,
        &[
            "push",
            "-q",
            "origin",
            "develop",
            "develop:work/issue-1",
            "develop:work/issue-2",
        ],
    );
    let tracks_base = fixture.worktree("issue-1");
    git(
        &fixture.repo,
        &["config", "branch.work/issue-1.remote", "origin"],
    );
    git(
        &fixture.repo,
        &["config", "branch.work/issue-1.merge", "refs/heads/develop"],
    );
    let ahead = fixture.worktree("issue-2");
    git(&ahead, &["commit", "-q", "--allow-empty", "-m", "later"]);
    git(&ahead, &["push", "-q", "origin", "HEAD:work/issue-2"]);
    git(&ahead, &["reset", "-q", "--hard", "HEAD~1"]);
    let never_pushed = fixture.worktree("issue-3");
    // pm-self-completion-operations FR-019: a person picks these by name.
    let record = gwt_core::pm_peer::project_dir(&fixture.repo)
        .join("project-state/retained-branches.json");
    std::fs::create_dir_all(record.parent().expect("record folder")).expect("record folder");
    std::fs::write(
        &record,
        r#"{"work/issue-1":"a","work/issue-2":"b","work/issue-3":"c"}"#,
    )
    .expect("record");

    let results = remove_branches(
        &fixture.repo,
        &["work/issue-1", "work/issue-2", "work/issue-3"].map(String::from),
        &HashSet::new(),
        BranchCleanupOptions {
            delete_remote: true,
            force_filesystem_delete: false,
        },
        |_| {},
    );

    assert!(!tracks_base.exists() && !ahead.exists() && !never_pushed.exists());
    let statuses: Vec<_> = results.iter().map(|result| result.status).collect();
    assert_eq!(
        statuses,
        [
            BranchCleanupResultStatus::Success,
            BranchCleanupResultStatus::Partial,
            BranchCleanupResultStatus::Success
        ],
        "{results:?}"
    );
    assert!(
        results[1].message.contains("not in origin/develop"),
        "{results:?}"
    );
    assert!(results[2].message.contains("already gone"), "{results:?}");
    let left = git(
        &origin,
        &["for-each-ref", "--format=%(refname:short)", "refs/heads"],
    );
    assert_eq!(
        left.lines().collect::<Vec<_>>(),
        ["develop", "work/issue-2"]
    );
    assert_eq!(
        gwt_core::retained_branch::load(&fixture.repo).expect("record"),
        [("work/issue-2".to_string(), "b".to_string())].into(),
        "only what is still on the remote stays on record"
    );

    std::fs::write(&record, "{").expect("broken record");
    fixture.worktree("issue-4");
    let results = remove_branches(
        &fixture.repo,
        &["work/issue-4".to_string()],
        &HashSet::new(),
        BranchCleanupOptions {
            delete_remote: true,
            force_filesystem_delete: false,
        },
        |_| {},
    );
    assert_eq!(results[0].status, BranchCleanupResultStatus::Partial);
    assert!(
        results[0].message.contains("may still be on record as kept"),
        "{results:?}"
    );
}

/// AC-011: the check before the confirmation tells what would stay and
/// touches nothing. What changed after it still keeps the worktree.
#[test]
fn a_check_says_what_stays_and_changes_nothing() {
    let fixture = Fixture::new();
    let ready = fixture.worktree("issue-1");
    std::fs::create_dir_all(ready.join("tasks")).expect("tasks");
    std::fs::write(ready.join("tasks/todo.md"), "- [x] done\n").expect("record");
    let dirty = fixture.worktree("issue-2");
    std::fs::write(dirty.join("notes.txt"), "not committed\n").expect("change");
    git(&fixture.repo, &["branch", "work/issue-3"]);
    let check = |branch: &str, active: &[&str]| {
        let active = active.iter().map(ToString::to_string).collect();
        check_branch(&fixture.repo, branch, &active)
    };

    assert_eq!(check("work/issue-1", &[]), Ok(()));
    assert_eq!(check("work/issue-3", &[]), Ok(()));
    assert_eq!(
        check("work/issue-2", &[]),
        Err("uncommitted changes: notes.txt".to_string())
    );
    assert_eq!(
        check("work/issue-1", &["work/issue-1"]),
        Err("an agent is working on it".to_string())
    );
    assert_eq!(
        check("develop", &[]),
        Err("not a gwt work/ branch".to_string())
    );
    assert!(ready.join("tasks/todo.md").is_file() && dirty.join("notes.txt").is_file());
    assert!(["work/issue-1", "work/issue-2", "work/issue-3"]
        .iter()
        .all(|branch| fixture.has_branch(branch)));
    let archive = gwt_core::paths::gwt_project_dir_for_repo_path(&fixture.repo)
        .join(removal::ARCHIVE_DIR_NAME);
    assert!(!archive.exists(), "a check copies no records");

    std::fs::write(ready.join("late.txt"), "written after the check\n").expect("change");
    let results = fixture.remove(&["work/issue-1"], &[]);
    assert_eq!(results[0].status, BranchCleanupResultStatus::Failed);
    assert_eq!(results[0].message, "Kept: uncommitted changes: late.txt");
    assert!(ready.is_dir());
}
