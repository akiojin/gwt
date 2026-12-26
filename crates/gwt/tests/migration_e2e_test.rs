//! End-to-end tests for the SPEC-1934 US-6 migration orchestrator.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use gwt::migration::{execute_migration, keep_aside, undo_interrupted};
use gwt_core::config::BareProjectConfig;
use gwt_core::migration::backup::{is_own_entry, BACKUP_DIR_NAME};
use gwt_core::migration::journal::leftover;
use gwt_core::migration::{Leftover, MigrationOptions, MigrationPhase, RecoveryState};

fn run_git(dir: &Path, args: &[&str]) {
    let output = gwt_core::process::hidden_command("git")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn git_stdout(dir: &Path, args: &[&str]) -> String {
    let output = gwt_core::process::hidden_command("git")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn init_repo_with_commit(path: &Path) {
    run_git(path, &["init", "."]);
    // Configure a deterministic identity so commits succeed in CI sandboxes.
    run_git(path, &["config", "user.email", "test@example.com"]);
    run_git(path, &["config", "user.name", "Test"]);
    std::fs::write(path.join("README.md"), "# sample\n").unwrap();
    run_git(path, &["add", "README.md"]);
    run_git(path, &["commit", "-m", "init"]);
}

fn current_branch(path: &Path) -> String {
    let output = gwt_core::process::hidden_command("git")
        .args(["symbolic-ref", "--short", "HEAD"])
        .current_dir(path)
        .output()
        .expect("symbolic-ref");
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

#[test]
fn t100_e2e_normal_to_nested_bare_worktree_layout() {
    let project = tempfile::tempdir().unwrap();
    init_repo_with_commit(project.path());
    let branch = current_branch(project.path());
    let project_dir_name = project
        .path()
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("repo")
        .to_string();

    let outcome = execute_migration(
        project.path(),
        MigrationOptions::default(),
        |_phase, _pct| {},
    )
    .expect("execute_migration");

    let bare = project.path().join(format!("{project_dir_name}.git"));
    let worktree = project.path().join(&branch);

    assert!(bare.is_dir(), "bare repo must exist at {}", bare.display());
    assert!(
        worktree.is_dir(),
        "branch worktree must exist at {}",
        worktree.display()
    );
    assert!(
        worktree.join(".git").exists(),
        "worktree must carry a .git marker"
    );
    assert!(
        worktree.join("README.md").is_file(),
        "tracked content must land in the worktree"
    );

    // Old `.git` directory is gone, replaced by the bare repo.
    assert!(
        !project.path().join(".git").exists(),
        "old .git directory must be removed"
    );

    // .gwt/project.toml is written.
    let cfg = BareProjectConfig::load(project.path())
        .expect("load project.toml")
        .expect("project.toml exists");
    assert_eq!(cfg.bare_repo_name, format!("{project_dir_name}.git"));
    assert_eq!(cfg.migrated_from.as_deref(), Some("normal"));

    // Outcome reflects the layout.
    assert_eq!(outcome.bare_repo_path, bare);
    assert_eq!(outcome.branch_worktree_path, worktree);
}

#[test]
fn t143_e2e_remote_ahead_migration_preserves_local_head() {
    // A real copied Workbench smoke exposed that cloning origin during
    // migration can move the migrated worktree to a newer remote HEAD. The
    // migration must preserve the user's local branch HEAD and restore dirty
    // files on top of that exact commit.
    let sandbox = tempfile::tempdir().unwrap();
    let remote = sandbox.path().join("remote.git");
    let seed = sandbox.path().join("seed");
    let project = sandbox.path().join("project");

    std::fs::create_dir_all(&seed).unwrap();
    run_git(&seed, &["init", "-b", "develop", "."]);
    run_git(&seed, &["config", "user.email", "test@example.com"]);
    run_git(&seed, &["config", "user.name", "Test"]);
    std::fs::write(seed.join("README.md"), "v1\n").unwrap();
    run_git(&seed, &["add", "README.md"]);
    run_git(&seed, &["commit", "-m", "v1"]);
    run_git(
        sandbox.path(),
        &["init", "--bare", remote.to_str().unwrap()],
    );
    run_git(
        &seed,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    run_git(&seed, &["push", "-u", "origin", "develop"]);
    run_git(&remote, &["symbolic-ref", "HEAD", "refs/heads/develop"]);

    run_git(
        sandbox.path(),
        &["clone", remote.to_str().unwrap(), project.to_str().unwrap()],
    );
    run_git(&project, &["config", "user.email", "test@example.com"]);
    run_git(&project, &["config", "user.name", "Test"]);
    let local_head_before = git_stdout(&project, &["rev-parse", "HEAD"]);

    std::fs::write(seed.join("README.md"), "v2 from remote\n").unwrap();
    run_git(&seed, &["add", "README.md"]);
    run_git(&seed, &["commit", "-m", "v2"]);
    run_git(&seed, &["push", "origin", "develop"]);

    std::fs::write(project.join("README.md"), "local dirty\n").unwrap();

    execute_migration(&project, MigrationOptions::default(), |_phase, _pct| {})
        .expect("execute_migration");

    let worktree = project.join("develop");
    assert_eq!(
        git_stdout(&worktree, &["rev-parse", "HEAD"]),
        local_head_before,
        "migration must preserve the local branch HEAD, not advance to the remote HEAD"
    );
    assert_eq!(
        std::fs::read_to_string(worktree.join("README.md")).unwrap(),
        "local dirty\n",
        "dirty file content must be restored on top of the preserved local HEAD"
    );
}

/// A clone of `origin` knows nothing of what the person kept locally. All of
/// it has to reach the new repository, because the old one is deleted.
#[test]
fn cloned_origin_migration_keeps_stashes_config_excludes_and_lfs_objects() {
    let sandbox = tempfile::tempdir().unwrap();
    let remote = sandbox.path().join("remote.git");
    let project = sandbox.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    init_repo_with_commit(&project);
    let branch = current_branch(&project);
    run_git(
        sandbox.path(),
        &[
            "clone",
            "--bare",
            project.to_str().unwrap(),
            remote.to_str().unwrap(),
        ],
    );
    run_git(
        &project,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    run_git(
        &project,
        &["remote", "add", "backup", "https://example.invalid/b.git"],
    );
    for value in [
        "+refs/heads/a:refs/remotes/backup/a",
        "+refs/tags/*:refs/tags/*",
    ] {
        run_git(&project, &["config", "--add", "remote.backup.fetch", value]);
    }
    run_git(&project, &["config", "core.hooksPath", ".husky"]);
    std::fs::write(project.join(".git/info/exclude"), "private.txt\n").unwrap();
    std::fs::create_dir_all(project.join(".git/lfs/objects/aa")).unwrap();
    std::fs::write(project.join(".git/lfs/objects/aa/object"), "large").unwrap();
    for message in ["first", "second", "third"] {
        std::fs::write(project.join("README.md"), message).unwrap();
        run_git(&project, &["stash", "push", "-m", message]);
    }
    let stash_format = ["stash", "list", "--date=raw", "--format=%H %gd %gs"];
    let stashes = git_stdout(&project, &stash_format);
    assert_eq!(stashes.lines().count(), 3);
    let backup_config = git_stdout(&project, &["config", "--get-regexp", r"^remote\.backup\."]);

    let outcome = execute_migration(&project, MigrationOptions::default(), |_phase, _pct| {})
        .expect("execute_migration");

    let worktree = project.join(&branch);
    assert_eq!(git_stdout(&worktree, &stash_format), stashes);
    run_git(&worktree, &["stash", "apply", "stash@{2}"]);
    assert_eq!(
        std::fs::read_to_string(worktree.join("README.md")).unwrap(),
        "first"
    );
    assert_eq!(
        git_stdout(&worktree, &["config", "--get-regexp", r"^remote\.backup\."]),
        backup_config
    );
    assert_eq!(
        git_stdout(&worktree, &["config", "core.hooksPath"]).trim(),
        ".husky"
    );
    std::fs::write(worktree.join("private.txt"), "private").unwrap();
    assert!(!git_stdout(&worktree, &["status", "--porcelain"]).contains("private.txt"));
    assert_eq!(
        std::fs::read_to_string(outcome.bare_repo_path.join("lfs/objects/aa/object")).unwrap(),
        "large"
    );
    assert_eq!(
        git_stdout(&worktree, &["for-each-ref", "refs/gwt-migration"]),
        ""
    );
}

#[test]
fn t101_dirty_normal_repo_preserves_uncommitted_changes_after_migration() {
    // SPEC-1934 US-6.3: ファイルが modified / untracked の状態で migration し
    // ても、worktree の中身は同じファイル内容で残っている。
    let project = tempfile::tempdir().unwrap();
    init_repo_with_commit(project.path());
    let branch = current_branch(project.path());

    // Modify a tracked file and add an untracked one before the migration.
    std::fs::write(project.path().join("README.md"), "# sample (dirty)\n").unwrap();
    std::fs::write(project.path().join("scratch.txt"), "untracked").unwrap();

    execute_migration(
        project.path(),
        MigrationOptions::default(),
        |_phase, _pct| {},
    )
    .expect("execute_migration");

    let worktree = project.path().join(&branch);
    assert!(worktree.is_dir());
    assert_eq!(
        std::fs::read_to_string(worktree.join("README.md")).unwrap(),
        "# sample (dirty)\n",
        "modified content must survive the migration"
    );
    assert_eq!(
        std::fs::read_to_string(worktree.join("scratch.txt")).unwrap(),
        "untracked",
        "untracked file must be preserved"
    );
}

#[test]
fn t102_e2e_multi_worktree_migration_preserves_each_branch_worktree() {
    // SPEC-1934 US-6.4: a Normal Git repo with multiple linked worktrees must
    // migrate each worktree into the nested bare layout, not fold linked
    // worktree directories into the main branch worktree.
    let project = tempfile::tempdir().unwrap();
    init_repo_with_commit(project.path());
    let main_branch = current_branch(project.path());
    let project_dir_name = project
        .path()
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("repo")
        .to_string();

    let clean_path = project.path().join("feature").join("clean");
    run_git(
        project.path(),
        &[
            "worktree",
            "add",
            "-b",
            "feature/clean",
            clean_path.to_str().unwrap(),
        ],
    );
    std::fs::write(clean_path.join("feature.txt"), "clean branch\n").unwrap();
    run_git(&clean_path, &["add", "feature.txt"]);
    run_git(&clean_path, &["commit", "-m", "feature clean"]);

    let dirty_path = project.path().join("bugfix").join("dirty");
    run_git(
        project.path(),
        &[
            "worktree",
            "add",
            "-b",
            "bugfix/dirty",
            dirty_path.to_str().unwrap(),
        ],
    );
    std::fs::write(dirty_path.join("README.md"), "# sample dirty branch\n").unwrap();
    std::fs::write(dirty_path.join("scratch.txt"), "untracked dirty").unwrap();

    let outcome = execute_migration(
        project.path(),
        MigrationOptions::default(),
        |_phase, _pct| {},
    )
    .expect("execute_migration");

    let bare = project.path().join(format!("{project_dir_name}.git"));
    let main_target = project.path().join(&main_branch);
    let clean_target = project.path().join("feature").join("clean");
    let dirty_target = project.path().join("bugfix").join("dirty");

    assert!(bare.is_dir(), "bare repo must exist");
    assert!(main_target.join("README.md").is_file());
    assert_eq!(
        std::fs::read_to_string(clean_target.join("feature.txt")).unwrap(),
        "clean branch\n",
        "clean linked worktree content must stay with its branch"
    );
    assert_eq!(
        std::fs::read_to_string(dirty_target.join("README.md")).unwrap(),
        "# sample dirty branch\n",
        "dirty linked worktree modifications must survive"
    );
    assert_eq!(
        std::fs::read_to_string(dirty_target.join("scratch.txt")).unwrap(),
        "untracked dirty",
        "dirty linked worktree untracked files must survive"
    );
    assert!(
        !main_target.join("feature").exists(),
        "linked worktree directories must not be restored inside the main branch worktree"
    );

    let mut migrated = outcome.migrated_worktrees.clone();
    migrated.sort();
    let mut expected = vec![
        main_target.clone(),
        clean_target.clone(),
        dirty_target.clone(),
    ];
    expected.sort();
    assert_eq!(migrated, expected);

    for target in [&main_target, &clean_target, &dirty_target] {
        let output = gwt_core::process::hidden_command("git")
            .args(["status", "--short"])
            .current_dir(target)
            .output()
            .expect("git status");
        assert!(
            output.status.success(),
            "{} must be a valid migrated worktree: {}",
            target.display(),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn t103_e2e_locked_worktree_blocks_migration_with_no_changes() {
    // SPEC-1934 US-6.5: locked worktree が見つかったらマイグレーションを中止
    // し、リポジトリレイアウトは未変更で残らなければならない。
    let project = tempfile::tempdir().unwrap();
    init_repo_with_commit(project.path());

    let wt_path = project.path().join("locked-wt");
    run_git(
        project.path(),
        &[
            "worktree",
            "add",
            "-b",
            "feature/locked",
            wt_path.to_str().unwrap(),
        ],
    );
    run_git(
        project.path(),
        &["worktree", "lock", wt_path.to_str().unwrap()],
    );

    let result = execute_migration(
        project.path(),
        MigrationOptions::default(),
        |_phase, _pct| {},
    );

    let err = result.expect_err("locked worktree must abort migration");
    assert_eq!(err.phase, MigrationPhase::Validate);
    assert_eq!(err.recovery, RecoveryState::Untouched);

    // Project layout must be untouched: no bare repo, no .gwt config, .git
    // directory still present.
    assert!(
        project.path().join(".git").is_dir(),
        "original .git must remain"
    );
    assert!(
        !project.path().join(".gwt").exists(),
        ".gwt config must not be written when validation aborts"
    );
}

#[test]
fn t103_git_file_worktree_marker_aborts_before_backup() {
    let project = tempfile::tempdir().unwrap();
    std::fs::write(
        project.path().join(".git"),
        "gitdir: ../repo.git/worktrees/feature\n",
    )
    .unwrap();
    std::fs::write(project.path().join("README.md"), "# sample\n").unwrap();

    let result = execute_migration(
        project.path(),
        MigrationOptions::default(),
        |_phase, _pct| {},
    );

    let err = result.expect_err("linked worktree marker must not be migrated as Normal Git");
    assert_eq!(err.phase, MigrationPhase::Validate);
    assert_eq!(err.recovery, RecoveryState::Untouched);
    assert!(
        err.message
            .contains("not a normal Git repository with a .git directory"),
        "unexpected migration error: {err}"
    );
    assert!(
        !project
            .path()
            .join(gwt_core::migration::backup::BACKUP_DIR_NAME)
            .exists(),
        "validation must fail before creating .gwt-migration-backup"
    );
}

#[test]
fn t104_e2e_failure_injected_during_bareify_rolls_back_to_original_layout() {
    // SPEC-1934 US-6.6: when a phase after Backup fails, rollback must
    // restore the original Normal Git layout. We provoke the failure by
    // pre-creating the bare target directory so `bareify_local` refuses to
    // overwrite it; the executor then triggers `rollback_migration` which
    // re-applies the backup snapshot.
    let project = tempfile::tempdir().unwrap();
    init_repo_with_commit(project.path());

    // Capture pre-migration snapshot of the project tree we care about.
    let project_dir_name = project
        .path()
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap()
        .to_string();
    let bare_target = project.path().join(format!("{project_dir_name}.git"));

    // Pre-create the bare target so bareify_local fails on the
    // "target already exists" guard. clone_bare_from_normal would fail too
    // since there is no origin remote on this fixture.
    std::fs::create_dir_all(&bare_target).unwrap();
    // Drop a marker file so we can detect that the pre-existing dir was not
    // wiped by the rollback (it should be preserved as it pre-existed).
    std::fs::write(bare_target.join("preexisting.txt"), "marker").unwrap();

    let mut seen = Vec::new();
    let result = execute_migration(
        project.path(),
        MigrationOptions::default(),
        |phase, _pct| seen.push(phase),
    );

    let err = result.expect_err("migration must fail when bare target exists");
    assert_eq!(err.phase, MigrationPhase::Bareify, "{err:?}");
    assert!(
        err.message.contains(&format!(
            "bareify_local: target {} already exists",
            bare_target.display()
        )),
        "failure must come from the injected collision: {err:?}"
    );
    assert_eq!(
        seen,
        [
            MigrationPhase::Validate,
            MigrationPhase::Backup,
            MigrationPhase::Bareify,
        ],
        "validation and backup must finish before the injected failure"
    );
    // Recovery should reflect that rollback ran. Either RolledBack or
    // Partial is acceptable for this assertion; the important invariant is
    // that the original .git/ and tracked files are still in place.
    assert!(matches!(
        err.recovery,
        RecoveryState::RolledBack | RecoveryState::Partial
    ));

    // Original Normal Git layout must remain.
    assert!(
        project.path().join(".git").is_dir(),
        "original .git directory must survive rollback"
    );
    assert!(
        project.path().join("README.md").is_file(),
        "tracked file must survive rollback"
    );
    // The pre-existing bare-name directory we planted should still be there
    // (it was the trigger, not something we created).
    assert!(
        bare_target.join("preexisting.txt").is_file(),
        "pre-existing collision artifact must remain after rollback"
    );
    // No project.toml should have been written for a failed migration.
    assert!(
        !project.path().join(".gwt/project.toml").exists(),
        "no project.toml must be written when migration fails"
    );
}

#[test]
fn t104_bareify_rollback_passes_twenty_consecutive_runs() {
    // Issue #3889 AC-2: required CI must run all twenty attempts even when
    // the separate flake detector exhausts its repetition budget.
    for attempt in 1..=20 {
        t104_e2e_failure_injected_during_bareify_rolls_back_to_original_layout();
        eprintln!("t104 rollback attempt {attempt}/20 passed");
    }
}

#[test]
fn t108_e2e_worktree_failure_rolls_back_external_linked_worktree() {
    // SPEC-1934 US-6.6 / FR-028: rollback must restore linked worktrees that
    // live outside the project root. The branch name intentionally maps to the
    // same path as the new bare repository, forcing the worktree phase to fail
    // after the old external worktree has been evacuated and removed.
    let sandbox = tempfile::tempdir().unwrap();
    let project = sandbox.path().join("repo");
    let external_parent = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(&project).unwrap();
    init_repo_with_commit(&project);

    let project_dir_name = project
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap()
        .to_string();
    let conflicting_branch = format!("{project_dir_name}.git");
    let external_path = external_parent.path().join("external-worktree");

    run_git(
        &project,
        &[
            "worktree",
            "add",
            "-b",
            &conflicting_branch,
            external_path.to_str().unwrap(),
        ],
    );
    std::fs::write(
        external_path.join("README.md"),
        "# sample external dirty branch\n",
    )
    .unwrap();
    std::fs::write(external_path.join("scratch.txt"), "external untracked").unwrap();

    let result = execute_migration(&project, MigrationOptions::default(), |_phase, _pct| {});

    let err = result.expect_err("conflicting worktree target must fail migration");
    assert_eq!(err.phase, MigrationPhase::Worktrees);
    assert_eq!(err.recovery, RecoveryState::RolledBack);

    assert!(
        project.join(".git").is_dir(),
        "original project .git directory must be restored"
    );
    assert!(
        !project.join(".gwt/project.toml").exists(),
        "failed migration must not leave project.toml"
    );
    assert!(
        external_path.is_dir(),
        "external linked worktree must be restored after rollback"
    );
    assert!(
        external_path.join(".git").is_file(),
        "external linked worktree git marker must be restored"
    );
    assert_eq!(
        std::fs::read_to_string(external_path.join("README.md")).unwrap(),
        "# sample external dirty branch\n",
        "external tracked modifications must survive rollback"
    );
    assert_eq!(
        std::fs::read_to_string(external_path.join("scratch.txt")).unwrap(),
        "external untracked",
        "external untracked files must survive rollback"
    );

    let status = gwt_core::process::hidden_command("git")
        .args(["status", "--short"])
        .current_dir(&external_path)
        .output()
        .expect("git status");
    assert!(
        status.status.success(),
        "external worktree must remain a valid Git worktree: {}",
        String::from_utf8_lossy(&status.stderr)
    );
}

#[test]
fn t107_repo_hash_remains_stable_across_migration() {
    // SPEC-2021 / SC-019: project_scope_hash is computed from the origin URL
    // (or the path when no origin exists). Migration must not move the
    // project root, so the hash a downstream caller would compute remains
    // identical before and after.
    let project = tempfile::tempdir().unwrap();
    init_repo_with_commit(project.path());

    let before = gwt_core::paths::project_scope_hash(project.path());

    execute_migration(
        project.path(),
        MigrationOptions::default(),
        |_phase, _pct| {},
    )
    .expect("execute_migration");

    let after = gwt_core::paths::project_scope_hash(project.path());
    assert_eq!(
        before.as_str(),
        after.as_str(),
        "project_scope_hash must remain stable across migration"
    );
}

#[test]
fn t100_e2e_progress_callback_walks_phases() {
    let project = tempfile::tempdir().unwrap();
    init_repo_with_commit(project.path());

    let mut seen: Vec<MigrationPhase> = Vec::new();
    execute_migration(project.path(), MigrationOptions::default(), |phase, _| {
        seen.push(phase);
    })
    .expect("execute_migration");

    // The orchestrator must advertise at minimum these milestones.
    for required in [
        MigrationPhase::Validate,
        MigrationPhase::Backup,
        MigrationPhase::Bareify,
        MigrationPhase::Worktrees,
        MigrationPhase::Submodules,
        MigrationPhase::Tracking,
        MigrationPhase::Cleanup,
        MigrationPhase::Done,
    ] {
        assert!(
            seen.contains(&required),
            "progress callback missing phase {required:?}, saw {seen:?}"
        );
    }
}

/// A project with work that is in no commit, and a linked worktree elsewhere.
fn unsaved_work_fixture(sandbox: &Path) -> (PathBuf, PathBuf) {
    let project = sandbox.join("repo");
    std::fs::create_dir_all(project.join("src")).unwrap();
    init_repo_with_commit(&project);
    std::fs::write(project.join("src/lib.rs"), "pub fn saved() {}\n").unwrap();
    // A folder of the project itself may carry the name gwt once used inside
    // its backup.
    std::fs::create_dir_all(project.join("evacuation")).unwrap();
    std::fs::write(project.join("evacuation/plan.md"), "mine\n").unwrap();
    run_git(&project, &["add", "."]);
    run_git(&project, &["commit", "-m", "source"]);
    let linked = sandbox.join("linked");
    run_git(
        &project,
        &["worktree", "add", "-b", "side", linked.to_str().unwrap()],
    );
    std::fs::write(project.join("README.md"), "# not committed\n").unwrap();
    std::fs::write(project.join("src/new.rs"), "// untracked\n").unwrap();
    std::fs::write(linked.join("README.md"), "# linked, not committed\n").unwrap();
    std::fs::write(linked.join("scratch.txt"), "linked untracked\n").unwrap();
    (project, linked)
}

/// Every file outside `.git`, with its content.
fn files(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name();
            if name == ".git" || (folder == root && is_own_entry(&name)) {
                continue;
            }
            if entry.path().is_dir() {
                folders.push(entry.path());
            } else {
                let path = entry.path();
                let bytes = std::fs::read(&path).unwrap();
                found.insert(path.strip_prefix(root).unwrap().to_path_buf(), bytes);
            }
        }
    }
    found
}

/// Run the change, and stop at its `stop`-th step as gwt does when it is
/// killed: nothing after that point runs, the rollback included.
fn stop_at(project: &Path, stop: usize) -> Option<(MigrationPhase, u8)> {
    let mut step = 0;
    let mut reached = None;
    let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        execute_migration(project, MigrationOptions::default(), |phase, percent| {
            if step == stop {
                reached = Some((phase, percent));
                std::panic::resume_unwind(Box::new("gwt stopped"));
            }
            step += 1;
        })
        .expect("the change itself does not fail");
    }));
    assert_eq!(ended.is_err(), reached.is_some());
    reached
}

#[test]
fn a_change_that_stops_at_any_step_is_found_and_put_back() {
    let mut steps = Vec::new();
    for stop in 0.. {
        let sandbox = tempfile::tempdir().unwrap();
        let (project, linked) = unsaved_work_fixture(sandbox.path());
        let before = (files(&project), files(&linked));
        let status = |dir: &Path| git_stdout(dir, &["status", "--short"]);
        let status_before = (status(&project), status(&linked));

        let Some((phase, percent)) = stop_at(&project, stop) else {
            break;
        };
        steps.push((phase, percent));
        let at = format!("stopped at {phase} {percent}");

        let changing = !matches!(phase, MigrationPhase::Validate | MigrationPhase::Backup);
        match leftover(&project) {
            // Before the change the project is whole, and after it as well.
            Leftover::None => assert!(!changing || phase == MigrationPhase::Done, "{at}"),
            Leftover::Interrupted(_) => {
                assert!(changing, "{at}");
                // Something may have been written since.
                std::fs::write(project.join("later.txt"), "written later\n").unwrap();
                let aside = undo_interrupted(&project).expect(&at);
                assert_eq!(
                    std::fs::read_to_string(aside.join("later.txt")).unwrap(),
                    "written later\n",
                    "{at}"
                );
            }
            Leftover::ByHand(_) => panic!("{at}: gwt lost track of its own change"),
        }
        if phase == MigrationPhase::Done {
            continue;
        }
        assert_eq!(leftover(&project), Leftover::None, "{at}");
        assert_eq!((files(&project), files(&linked)), before, "{at}");
        assert_eq!((status(&project), status(&linked)), status_before, "{at}");

        // The next try starts afresh, and what was set aside stays where it is.
        let outcome = execute_migration(&project, MigrationOptions::default(), |_, _| {})
            .unwrap_or_else(|error| panic!("{at}: {error}"));
        assert_eq!(
            std::fs::read_to_string(outcome.branch_worktree_path.join("README.md")).unwrap(),
            "# not committed\n",
            "{at}"
        );
        assert!(!outcome.branch_worktree_path.join("later.txt").exists());
        assert_eq!(leftover(&project), Leftover::None, "{at}");
    }
    for phase in [
        MigrationPhase::Backup,
        MigrationPhase::Bareify,
        MigrationPhase::Worktrees,
        MigrationPhase::Submodules,
        MigrationPhase::Tracking,
        MigrationPhase::Cleanup,
        MigrationPhase::Done,
    ] {
        assert!(
            steps.iter().any(|step| step.0 == phase),
            "{phase} was not tried: {steps:?}"
        );
    }
    // With the files of a folder moved out, and with the old `.git` gone.
    assert!(
        steps.contains(&(MigrationPhase::Worktrees, 25)),
        "{steps:?}"
    );
    assert!(steps.contains(&(MigrationPhase::Cleanup, 50)), "{steps:?}");
}

#[test]
fn putting_back_that_stops_half_way_is_done_again() {
    let sandbox = tempfile::tempdir().unwrap();
    let (project, linked) = unsaved_work_fixture(sandbox.path());
    let before = (files(&project), files(&linked));
    while stop_at(&project, 4).is_none() {}
    // The first try got as far as moving things aside and part of the copy.
    let Leftover::Interrupted(snapshot) = leftover(&project) else {
        panic!("the change is not found");
    };
    gwt_core::migration::journal::record(
        &snapshot,
        gwt_core::migration::journal::JournalStage::Restoring,
    )
    .unwrap();
    for entry in std::fs::read_dir(&project).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() && !is_own_entry(path.file_name().unwrap()) {
            std::fs::remove_dir_all(path).unwrap();
        }
    }
    undo_interrupted(&project).expect("the second try");
    assert_eq!((files(&project), files(&linked)), before);
}

#[test]
fn leaving_the_folder_as_it_is_keeps_the_copy() {
    let sandbox = tempfile::tempdir().unwrap();
    let (project, _) = unsaved_work_fixture(sandbox.path());
    stop_at(&project, 4).expect("stopped");
    let aside = keep_aside(&project).expect("set aside");
    assert_eq!(leftover(&project), Leftover::None);
    assert_eq!(
        std::fs::read_to_string(aside.join("README.md")).unwrap(),
        "# not committed\n"
    );
}

#[test]
fn a_backup_from_before_the_journal_is_told_from_one_that_was_put_back() {
    let sandbox = tempfile::tempdir().unwrap();
    let project = sandbox.path().join("repo");
    std::fs::create_dir_all(&project).unwrap();
    init_repo_with_commit(&project);
    std::fs::write(project.join("README.md"), "# not committed\n").unwrap();
    let before = files(&project);
    stop_at(&project, 3).expect("stopped");
    let backup = project.join(BACKUP_DIR_NAME);
    std::fs::remove_dir_all(backup.join(".gwt-migration")).unwrap();
    assert!(matches!(leftover(&project), Leftover::Interrupted(_)));
    undo_interrupted(&project).expect("put back");
    assert_eq!(files(&project), before);

    // Earlier versions left the backup behind after they had put it back.
    std::fs::create_dir_all(backup.join(".git")).unwrap();
    assert_eq!(leftover(&project), Leftover::None);
    execute_migration(&project, MigrationOptions::default(), |_, _| {}).expect("a new try");
}

#[test]
fn a_change_does_not_start_over_the_only_good_copy() {
    let sandbox = tempfile::tempdir().unwrap();
    let (project, _) = unsaved_work_fixture(sandbox.path());
    stop_at(&project, 4).expect("stopped");
    let error = execute_migration(&project, MigrationOptions::default(), |_, _| {})
        .expect_err("the copy is still needed");
    assert_eq!(error.phase, MigrationPhase::Backup);
    assert!(matches!(leftover(&project), Leftover::Interrupted(_)));
}
