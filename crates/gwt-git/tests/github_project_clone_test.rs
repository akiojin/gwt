use std::path::{Path, PathBuf};

use gwt_core::config::BareProjectConfig;
use gwt_git::{clone_project_as_nested_bare, detect_repo_type, RepoType};
use tempfile::TempDir;

fn git(args: &[&str], cwd: &Path) {
    let output = gwt_core::process::hidden_command("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .unwrap_or_else(|error| panic!("git {args:?}: {error}"));
    assert!(
        output.status.success(),
        "git {args:?} failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
}

fn git_output(args: &[&str], cwd: &Path) -> String {
    let output = gwt_core::process::hidden_command("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .unwrap_or_else(|error| panic!("git {args:?}: {error}"));
    assert!(
        output.status.success(),
        "git {args:?} failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn install_reject_develop_hook(remote: &Path) {
    let hook = remote.join("hooks").join("pre-receive");
    std::fs::write(
        &hook,
        "#!/bin/sh\nwhile read _old _new ref; do\n  if [ \"$ref\" = \"refs/heads/develop\" ]; then\n    echo 'develop rejected by test hook' >&2\n    exit 1\n  fi\ndone\nexit 0\n",
    )
    .expect("write pre-receive hook");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755))
            .expect("chmod pre-receive hook");
    }
}

fn remote_repo(default_branch: &str, include_develop: bool) -> (TempDir, PathBuf) {
    let temp = tempfile::tempdir().expect("remote tempdir");
    let source = temp.path().join("source");
    let bare = temp.path().join("sample.git");
    std::fs::create_dir_all(&source).expect("source dir");
    git(&["init", "-b", default_branch], &source);
    git(&["config", "user.email", "gwt@example.com"], &source);
    git(&["config", "user.name", "GWT Test"], &source);
    std::fs::write(source.join("README.md"), "# Sample\n").expect("readme");
    git(&["add", "README.md"], &source);
    git(&["commit", "-m", "initial"], &source);
    if include_develop {
        git(&["checkout", "-b", "develop"], &source);
        std::fs::write(source.join("develop.txt"), "develop\n").expect("develop");
        git(&["add", "develop.txt"], &source);
        git(&["commit", "-m", "develop"], &source);
        git(&["checkout", default_branch], &source);
    }
    git(
        &[
            "clone",
            "--bare",
            source.to_str().unwrap(),
            bare.to_str().unwrap(),
        ],
        temp.path(),
    );
    (temp, bare)
}

#[test]
fn clone_project_as_nested_bare_creates_workspace_home_without_default_worktree() {
    let (_remote_temp, remote) = remote_repo("main", true);
    let parent = tempfile::tempdir().expect("parent tempdir");

    let outcome = clone_project_as_nested_bare(remote.to_str().unwrap(), parent.path())
        .expect("clone project");

    assert_eq!(outcome.workspace_home, parent.path().join("sample"));
    assert_eq!(
        outcome.bare_repo_path,
        outcome.workspace_home.join("sample.git")
    );
    assert!(outcome.bare_repo_path.join("HEAD").is_file());
    assert!(
        !outcome.workspace_home.join("develop").exists(),
        "Clone Project must not create a local develop worktree"
    );
    assert!(
        !outcome.workspace_home.join("main").exists(),
        "Clone Project must not create a local main worktree"
    );
    assert!(matches!(
        detect_repo_type(&outcome.workspace_home),
        RepoType::Bare {
            develop_worktree: None
        }
    ));
    assert_eq!(
        git_output(
            &["config", "--get", "remote.origin.fetch"],
            &outcome.bare_repo_path
        ),
        "+refs/heads/*:refs/remotes/origin/*"
    );
    assert_eq!(
        git_output(
            &["show-ref", "--verify", "refs/remotes/origin/develop"],
            &outcome.bare_repo_path
        )
        .split_whitespace()
        .last(),
        Some("refs/remotes/origin/develop")
    );

    let config = BareProjectConfig::load(&outcome.workspace_home)
        .expect("load project config")
        .expect("project config exists");
    assert_eq!(config.bare_repo_name, "sample.git");
    assert_eq!(config.remote_url, Some(remote.display().to_string()));
    assert_eq!(config.migrated_from, None);
}

/// A new computer has no folder for projects yet.
#[test]
fn clone_project_as_nested_bare_makes_the_folder_for_projects() {
    let (_remote_temp, remote) = remote_repo("main", true);
    let home = tempfile::tempdir().expect("home tempdir");
    let parent = home.path().join("Workspace");

    let outcome = clone_project_as_nested_bare(remote.to_str().unwrap(), &parent).expect("clone");

    assert_eq!(outcome.workspace_home, parent.join("sample"));
}

#[test]
fn clone_project_as_nested_bare_uses_default_branch_without_creating_develop() {
    // workspace-initialization FR-060 / FR-061 (AC-043). The hook proves that
    // gwt does not even try to push `develop`.
    let (_remote_temp, remote) = remote_repo("trunk", false);
    install_reject_develop_hook(&remote);
    let parent = tempfile::tempdir().expect("parent tempdir");
    let refs_before = git_output(&["for-each-ref"], &remote);

    let outcome = clone_project_as_nested_bare(remote.to_str().unwrap(), parent.path())
        .expect("clone project");

    assert_eq!(
        git_output(&["for-each-ref"], &remote),
        refs_before,
        "Clone Project must not write any ref to the remote"
    );
    for local in ["trunk", "develop"] {
        assert!(
            !outcome.workspace_home.join(local).exists(),
            "Clone Project must not create a local {local} worktree"
        );
    }
    assert_eq!(
        git_output(
            &["symbolic-ref", "refs/remotes/origin/HEAD"],
            &outcome.bare_repo_path
        ),
        "refs/remotes/origin/trunk"
    );
    assert_eq!(
        gwt_git::integration_base_branch(&outcome.workspace_home),
        "trunk"
    );
}

#[test]
fn clone_project_as_nested_bare_cleans_up_when_default_branch_is_unknown() {
    // workspace-initialization FR-062 (AC-046): an empty remote has neither
    // `develop` nor a default branch, so gwt must not guess a name.
    let remote_temp = tempfile::tempdir().expect("remote tempdir");
    let remote = remote_temp.path().join("sample.git");
    git(
        &["init", "--bare", "-b", "main", remote.to_str().unwrap()],
        remote_temp.path(),
    );
    let parent = tempfile::tempdir().expect("parent tempdir");

    let error = clone_project_as_nested_bare(remote.to_str().unwrap(), parent.path())
        .expect_err("a remote without any branch has no base to start from");

    assert!(
        error.to_string().contains("default branch"),
        "error should name what could not be found: {error}"
    );
    assert_eq!(
        names_in(parent.path()),
        Vec::<String>::new(),
        "a failed clone leaves nothing behind"
    );
}

/// workspace-initialization FR-068 (AC-053). The host does not exist, so a
/// regression fails by itself and reaches nobody.
#[test]
fn an_address_with_a_sign_in_is_refused_before_anything_is_made() {
    let token = format!("ghp_{}", "a1".repeat(18));
    for user in ["name:not-a-real-one", &token, &format!("{token}:")] {
        let parent = tempfile::tempdir().expect("parent tempdir");
        let url = format!("https://{user}@host.invalid/owner/sample.git");
        let error = clone_project_as_nested_bare(&url, parent.path())
            .expect_err("an address with a sign-in must be refused")
            .to_string();
        assert!(error.contains("password or a token"), "{error}");
        assert!(!error.contains(user), "{error}");
        assert_eq!(names_in(parent.path()), Vec::<String>::new());
    }
    // What hosts give as their ordinary addresses goes on to git.
    for url in [
        "https://name@host.invalid/owner/sample.git",
        "ssh://git@host.invalid/owner/sample.git",
        "https://host.invalid/@owner:team/sample.git",
    ] {
        let parent = tempfile::tempdir().expect("parent tempdir");
        let file = parent.path().join("file");
        std::fs::write(&file, "").expect("file in the way of the folder");
        let error = clone_project_as_nested_bare(url, &file)
            .expect_err("the parent is a file")
            .to_string();
        assert!(error.contains("could not be made"), "{url}: {error}");
    }
}

#[test]
fn clone_project_as_nested_bare_refuses_existing_target_directory() {
    let (_remote_temp, remote) = remote_repo("main", true);
    let parent = tempfile::tempdir().expect("parent tempdir");
    std::fs::create_dir_all(parent.path().join("sample")).expect("existing target");

    let error = clone_project_as_nested_bare(remote.to_str().unwrap(), parent.path())
        .expect_err("existing target must fail");

    assert!(
        error.to_string().contains("already exists"),
        "unexpected error: {error}"
    );
    assert!(
        !parent.path().join("sample").join("sample.git").exists(),
        "clone must not write into an existing target"
    );
}

fn names_in(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .expect("read folder")
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// workspace-initialization FR-066 (AC-051): gwt ended while it cloned. Only
/// its own folder is left, and the next clone works and takes that away.
#[test]
fn a_clone_that_gwt_did_not_live_to_finish_is_not_in_the_way_of_the_next_one() {
    let (_remote_temp, remote) = remote_repo("main", true);
    let parent = tempfile::tempdir().expect("parent tempdir");
    let staging = |name: &str, lock: bool| {
        let dir = parent.path().join(name);
        std::fs::create_dir_all(dir.join("sample/sample.git/objects")).unwrap();
        std::fs::write(dir.join("sample/sample.git/objects/part"), "half").unwrap();
        if lock {
            std::fs::write(dir.join("gwt-clone.lock"), "").unwrap();
        }
        dir
    };
    staging(".gwt-clone-sample-1", true);
    let running = staging(".gwt-clone-sample-2", true);
    let held = std::fs::File::open(running.join("gwt-clone.lock")).unwrap();
    held.try_lock().expect("another gwt is cloning");
    // Without gwt's lock file, the folder is not known to be gwt's.
    staging(".gwt-clone-notes", false);

    let outcome = clone_project_as_nested_bare(remote.to_str().unwrap(), parent.path())
        .expect("the next clone works");

    assert_eq!(outcome.workspace_home, parent.path().join("sample"));
    assert!(outcome.bare_repo_path.join("HEAD").is_file());
    assert_eq!(names_in(&outcome.workspace_home), [".gwt", "sample.git"]);
    assert_eq!(
        names_in(parent.path()),
        [".gwt-clone-notes", ".gwt-clone-sample-2", "sample"],
        "only the stopped clone goes away"
    );
}
