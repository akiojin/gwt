use gwt_core::workspace_projection::{WorkEvent, WorkEventKind};

use super::*;

/// A repository with an `origin/develop`, and a closed Issue per worktree.
pub(crate) struct Fixture {
    tmp: tempfile::TempDir,
    _home: gwt_core::test_support::ScopedGwtHome,
    _codex_home: gwt_core::test_support::ScopedEnvOverride,
    pub(crate) repo: PathBuf,
}

pub(crate) fn git(cwd: &Path, args: &[&str]) -> String {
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
    pub(crate) fn new() -> Self {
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
        ] {
            git(&repo, &["config", key, value]);
        }
        std::fs::write(
            repo.join(".gitignore"),
            "/target/\ntasks/todo.md\n.env\n.gwt/*\n",
        )
        .expect("ignore");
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

    pub(crate) fn worktree(&self, issue: u64) -> PathBuf {
        let path = self.tmp.path().join("work").join(format!("issue-{issue}"));
        git(
            &self.repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                &format!("work/issue-{issue}"),
                path.to_str().expect("utf8"),
            ],
        );
        // Git and gwt report the long name of a short Windows temp path.
        dunce::canonicalize(path).expect("worktree path")
    }

    pub(crate) fn write(root: &Path, relative: &str, content: &str) {
        let path = root.join(relative);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
        std::fs::write(path, content).expect("write");
    }

    pub(crate) fn save_closures(&self, records: Vec<IssueClosureRecord>) {
        let prefs = crate::scheduler::SchedulerPrefs {
            closure_records: records.into(),
            ..Default::default()
        };
        crate::save_scheduler_prefs(
            &crate::scheduler_prefs_path_for_repo_path(&self.repo),
            &prefs,
        )
        .expect("prefs");
    }

    fn clean(&self, mode: WorktreeCleanupMode, issue: u64) -> CleanupEntry {
        assert!(clean_issue(&self.repo, mode, issue, true).expect("cleanup ran"));
        let entry = recent_entries(&self.repo).pop().expect("an entry");
        assert_eq!(entry.issue, issue);
        entry
    }
}

/// Write `event` the way gwt does; its path inside the worktree.
fn work_event(root: &Path, event: &WorkEvent) -> PathBuf {
    let path = gwt_core::paths::gwt_repo_local_work_event_shard_path(root, &event.id);
    let bytes = gwt_core::workspace_projection::canonical_workspace_work_event_bytes(event, root)
        .expect("event bytes");
    std::fs::create_dir_all(path.parent().expect("bucket")).expect("bucket");
    std::fs::write(&path, bytes).expect("shard");
    path.strip_prefix(root).expect("inside").to_path_buf()
}

/// Issue #5767: events the base dropped after the merge survive only here.
#[test]
fn keeps_a_worktree_whose_landed_history_left_the_base() {
    let fixture = Fixture::new();
    fixture.save_closures(vec![record(1, CLOSED)]);
    let worktree = fixture.worktree(1);
    let event = WorkEvent::new(
        WorkEventKind::Update,
        "work-1",
        gwt_core::timestamp::UtcTimestamp::now(),
    );
    let shard = work_event(&worktree, &event);
    let shard = shard.to_str().expect("utf8");
    git(&worktree, &["add", "-f", shard]);
    git(&worktree, &["commit", "-q", "-m", "history"]);
    git(&fixture.repo, &["merge", "-q", "work/issue-1"]);
    let land = || {
        git(
            &fixture.repo,
            &["update-ref", "refs/remotes/origin/develop", "HEAD"],
        )
    };
    land();
    let landed = fixture.clean(WorktreeCleanupMode::Propose, 1);
    assert_eq!(landed.outcome, CleanupOutcome::Proposed, "{landed:?}");

    git(&fixture.repo, &["rm", "-q", shard]);
    git(&fixture.repo, &["commit", "-q", "-m", "drop"]);
    land();
    let kept = fixture.clean(WorktreeCleanupMode::Auto, 1);
    assert_eq!(kept.outcome, CleanupOutcome::Kept, "{kept:?}");
    assert!(
        kept.reason
            .as_deref()
            .expect("reason")
            // Git writes `/` on every platform.
            .contains(&shard.replace(std::path::MAIN_SEPARATOR, "/")),
        "names the event: {kept:?}"
    );
}

pub(crate) fn record(issue: u64, state: IssueClosureState) -> IssueClosureRecord {
    IssueClosureRecord {
        issue_number: issue,
        generation: 1,
        state,
        evidence: IssueClosureEvidence::ExplicitRevision,
        issue_updated_at: None,
        reopened_after_close: false,
    }
}

pub(crate) const CLOSED: IssueClosureState = IssueClosureState::Closed;
pub(crate) const REOPENED: IssueClosureState = IssueClosureState::Reopened;

/// What was complete before the switch is left alone; a task that completes
/// afterwards becomes due after the first wait, and one that completes while
/// the cleanup is off never does.
#[test]
fn only_tasks_completed_while_switched_on_become_due() {
    let fixture = Fixture::new();
    let start = Instant::now();
    let due = |mode, records: &[IssueClosureRecord], after: Duration| {
        due_issues(&fixture.repo, mode, records.iter(), start + after)
    };
    let auto = WorktreeCleanupMode::Auto;
    let wait = ATTEMPT_AFTER[0];

    let mut records = vec![record(1, CLOSED)];
    assert!(due(auto, &records, Duration::ZERO).is_empty());
    assert!(due(auto, &records, wait).is_empty());

    records.push(record(2, CLOSED));
    assert!(due(auto, &records, wait).is_empty(), "the first wait");
    assert_eq!(due(auto, &records, wait * 2), [2]);

    // Reopened and completed again: the old task counts as a new one.
    records[0] = record(1, REOPENED);
    assert_eq!(due(auto, &records, wait * 2), [2]);
    records[0] = record(1, CLOSED);
    assert_eq!(due(auto, &records, wait * 2), [2]);
    assert_eq!(due(auto, &records, wait * 3), [1, 2]);

    records.push(record(3, CLOSED));
    assert!(due(WorktreeCleanupMode::Off, &records, wait * 3).is_empty());
    assert!(due(auto, &records, wait * 4).is_empty());
    assert!(due(auto, &records, wait * 9).is_empty());
}

/// Issue #5767 AC-1 / AC-5: the merged worktree goes with its branch; the
/// agent's ignored records are copied first and the Work ingest is told.
#[test]
fn removes_the_worktree_of_a_completed_task_and_keeps_its_records() {
    let fixture = Fixture::new();
    fixture.save_closures(vec![record(1, CLOSED), record(2, CLOSED)]);
    let worktree = fixture.worktree(1);
    let other = fixture.worktree(2);
    Fixture::write(&worktree, "tasks/todo.md", "- [ ] still open\n");
    Fixture::write(&worktree, ".gwt/discussion.md", "notes");
    Fixture::write(&worktree, "target/CACHEDIR.TAG", "cache");
    // The one event gwt leaves uncommitted, when it creates the PR.
    let created = WorkEvent::new(
        WorkEventKind::Pr,
        "work-1",
        gwt_core::timestamp::UtcTimestamp::now(),
    );
    let shard = work_event(&worktree, &created);
    crate::cli::verification_record::certify_pr_delivery_event(&worktree, &created)
        .expect("certificate");
    let canonical = dunce::canonicalize(&worktree).expect("canonical");

    let proposed = fixture.clean(WorktreeCleanupMode::Propose, 1);
    assert_eq!(proposed.outcome, CleanupOutcome::Proposed, "{proposed:?}");
    assert!(worktree.is_dir(), "propose must not delete");

    let removed = fixture.clean(WorktreeCleanupMode::Auto, 1);
    assert_eq!(removed.outcome, CleanupOutcome::Removed, "{removed:?}");
    assert!(!worktree.exists());
    assert!(other.is_dir(), "another task's worktree is not touched");
    let archive = removed.archive.expect("archive");
    assert_eq!(
        std::fs::read_to_string(archive.join("tasks/todo.md")).expect("copy"),
        "- [ ] still open\n"
    );
    assert_eq!(
        std::fs::read_to_string(archive.join(".gwt/discussion.md")).expect("copy"),
        "notes"
    );
    assert!(archive.join(shard).is_file());
    assert!(!archive.join("target").exists());
    assert!(git(&fixture.repo, &["branch", "--list", "work/issue-1"]).is_empty());
    assert!(gwt_core::work_events_intake::read_retired_worktree_sources(
        &gwt_core::paths::gwt_workspace_work_events_intake_state_path_for_repo_path(&fixture.repo)
    )
    .contains(&gwt_core::work_events_intake::RetiredWorktreeSource::whole_worktree(&canonical)));
}

/// settings-and-profiles FR-045: the settings keep a completed task's branch,
/// and an unreadable file, which may name any branch, keeps them all.
#[test]
fn the_settings_keep_the_worktree_of_a_completed_task() {
    let fixture = Fixture::new();
    fixture.save_closures(vec![record(1, CLOSED), record(2, CLOSED)]);
    let kept = fixture.worktree(1);
    let other = fixture.worktree(2);
    let settings = gwt_core::paths::gwt_config_path();
    std::fs::create_dir_all(settings.parent().expect("config folder")).expect("config folder");

    for (content, expected) in [
        (
            "protected_branches = [\"work/issue-1\"]\nbroken = [\n",
            "the gwt settings could not be read",
        ),
        (
            "protected_branches = [\"work/issue-1\"]\n",
            "protected in the gwt settings",
        ),
    ] {
        std::fs::write(&settings, content).expect("settings");
        for mode in [WorktreeCleanupMode::Propose, WorktreeCleanupMode::Auto] {
            let entry = fixture.clean(mode, 1);
            assert_eq!(entry.outcome, CleanupOutcome::Kept, "{entry:?}");
            let reason = entry.reason.expect("reason");
            assert!(reason.contains(expected), "{reason}");
        }
        assert!(kept.is_dir());
    }

    let removed = fixture.clean(WorktreeCleanupMode::Auto, 2);
    assert_eq!(removed.outcome, CleanupOutcome::Removed, "{removed:?}");
    assert!(!other.exists());
}

/// Issue #5767 AC-4: whatever cannot be proven disposable keeps the worktree.
#[test]
fn keeps_a_worktree_that_holds_anything_else() {
    let fixture = Fixture::new();
    let codex_config = fixture.tmp.path().join("codex/config.toml");
    type Prepare<'a> = Box<dyn Fn(&Path) + 'a>;
    let cases: Vec<(&str, Prepare<'_>)> = vec![
        (
            "not merged",
            Box::new(|root| {
                Fixture::write(root, "feature.txt", "y");
                git(root, &["add", "."]);
                git(root, &["commit", "-q", "-m", "feature"]);
            }),
        ),
        (
            "uncommitted changes: notes.txt",
            Box::new(|root| Fixture::write(root, "notes.txt", "unsaved")),
        ),
        (
            "uncommitted changes: .gitignore",
            Box::new(|root| Fixture::write(root, ".gitignore", "edited")),
        ),
        (
            "unrecognized local files: .env",
            Box::new(|root| Fixture::write(root, ".env", "SECRET=1")),
        ),
        (
            "unrecognized local files: .gwt/hermes/state.db",
            Box::new(|root| Fixture::write(root, ".gwt/hermes/state.db", "x")),
        ),
        (
            "unrecognized local files: target/",
            Box::new(|root| Fixture::write(root, "target/results.csv", "1,2")),
        ),
        (
            "git ignores changes to a tracked file: .gitignore",
            Box::new(|root| {
                git(root, &["update-index", "--assume-unchanged", ".gitignore"]);
            }),
        ),
        (
            "locked",
            Box::new(|root| {
                git(root, &["worktree", "lock", "."]);
            }),
        ),
        (
            "contains another worktree",
            Box::new(|root| {
                git(root, &["worktree", "add", "-q", "--detach", "target/inner"]);
            }),
        ),
        (
            "a window is still open for it",
            Box::new(|root| {
                let session =
                    gwt_agent::Session::new(root, "work/issue-x", gwt_agent::AgentId::ClaudeCode);
                session
                    .save(&gwt_core::paths::gwt_sessions_dir())
                    .expect("session");
                let mut saved = crate::persistence::default_workspace_state();
                saved.windows[0].session_id = Some(session.id);
                saved.windows[0].status = crate::WindowState::Stopped;
                crate::save_workspace_state(&crate::workspace_state_path(&fixture.repo), &saved)
                    .expect("saved windows");
            }),
        ),
        (
            "Work history only here",
            Box::new(|root| {
                work_event(
                    root,
                    &WorkEvent::new(
                        WorkEventKind::Update,
                        "work-x",
                        gwt_core::timestamp::UtcTimestamp::now(),
                    ),
                );
            }),
        ),
        (
            "holds a Codex hook review",
            Box::new(|root| {
                let config = dunce::canonicalize(root)
                    .expect("canonical")
                    .join(".codex")
                    .join("config.toml");
                let state = toml::toml! { trusted_hash = "sha256:0" };
                let key = format!("{}:pre_tool_use:0:0", config.display());
                let document = toml::Table::from_iter([(
                    "hooks".to_string(),
                    toml::Value::Table(toml::Table::from_iter([(
                        "state".to_string(),
                        toml::Value::Table(toml::Table::from_iter([(
                            key,
                            toml::Value::Table(state),
                        )])),
                    )])),
                )]);
                std::fs::write(&codex_config, document.to_string()).expect("codex config");
            }),
        ),
    ];
    let issues = 10..10 + cases.len() as u64;
    fixture.save_closures(issues.clone().map(|issue| record(issue, CLOSED)).collect());
    for (issue, (reason, prepare)) in issues.zip(&cases) {
        let worktree = fixture.worktree(issue);
        prepare(&worktree);
        let entry = fixture.clean(WorktreeCleanupMode::Auto, issue);
        assert_eq!(entry.outcome, CleanupOutcome::Kept, "{reason}: {entry:?}");
        let kept = entry.reason.expect("reason");
        assert!(kept.contains(reason), "{reason}: {kept}");
        assert!(worktree.is_dir(), "{reason}");
    }
}

/// The hooks gwt generates in the directory `core.hooksPath` names do not keep
/// a worktree; a hook beside them that gwt did not write does.
#[test]
fn only_the_generated_git_hooks_are_disposable() {
    let fixture = Fixture::new();
    Fixture::write(&fixture.repo, ".husky/pre-commit", "exit 0\n");
    git(&fixture.repo, &["add", "."]);
    git(&fixture.repo, &["commit", "-q", "-m", "hooks"]);
    git(
        &fixture.repo,
        &["update-ref", "refs/remotes/origin/develop", "HEAD"],
    );
    git(&fixture.repo, &["config", "core.hooksPath", ".husky/_"]);
    fixture.save_closures(vec![record(1, CLOSED)]);
    let worktree = fixture.worktree(1);
    gwt_skills::materialize_managed_git_hooks(&worktree).expect("generated hooks");
    let foreign = ".husky/_/pre-push";
    Fixture::write(&worktree, foreign, "#!/usr/bin/env sh\nexit 0\n");

    let kept = fixture.clean(WorktreeCleanupMode::Auto, 1);
    assert_eq!(kept.outcome, CleanupOutcome::Kept, "{kept:?}");
    let reason = kept.reason.expect("reason");
    assert!(
        reason.ends_with(&format!("unrecognized local files: {foreign}")),
        "names the foreign hook only: {reason}"
    );
    assert!(worktree.join(foreign).is_file());

    std::fs::remove_file(worktree.join(foreign)).expect("foreign hook gone");
    let removed = fixture.clean(WorktreeCleanupMode::Auto, 1);
    assert_eq!(removed.outcome, CleanupOutcome::Removed, "{removed:?}");
    assert!(!worktree.exists());
}

/// The scan's view can be minutes old: the project's own store decides.
#[test]
fn keeps_the_worktree_of_a_reopened_or_unconfirmed_task() {
    let fixture = Fixture::new();
    let mut unconfirmed = record(2, CLOSED);
    unconfirmed.evidence = IssueClosureEvidence::CompleteLiveAbsence;
    fixture.save_closures(vec![record(1, REOPENED), unconfirmed]);
    for (issue, reason) in [(1, "reopened"), (2, "not confirmed"), (3, "no record")] {
        let worktree = fixture.worktree(issue);
        let entry = fixture.clean(WorktreeCleanupMode::Auto, issue);
        assert_eq!(entry.outcome, CleanupOutcome::Kept, "{entry:?}");
        assert!(
            entry
                .reason
                .as_deref()
                .is_some_and(|kept| kept.contains(reason)),
            "{entry:?}"
        );
        assert!(worktree.is_dir());
    }
}

/// A kept worktree is tried again until the last attempt records it.
#[test]
fn a_kept_worktree_is_recorded_at_the_last_attempt_only() {
    let fixture = Fixture::new();
    fixture.save_closures(vec![record(1, CLOSED)]);
    let worktree = fixture.worktree(1);
    Fixture::write(&worktree, "notes.txt", "unsaved");
    let auto = WorktreeCleanupMode::Auto;
    assert!(!clean_issue(&fixture.repo, auto, 1, false).expect("first attempt"));
    assert!(recent_entries(&fixture.repo).is_empty());

    std::fs::remove_file(worktree.join("notes.txt")).expect("cleaned up");
    assert!(clean_issue(&fixture.repo, auto, 1, false).expect("next attempt"));
    assert!(!worktree.exists());
}

#[test]
fn branches_belong_to_their_own_issue_only() {
    assert!(is_branch_of("work/issue-12", 12));
    assert!(is_branch_of("work/issue-12-pr2", 12));
    assert!(!is_branch_of("work/issue-123", 12));
    assert!(!is_branch_of("feature/issue-12", 12));
}
