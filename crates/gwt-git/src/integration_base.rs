//! The branch new work starts from and is delivered to.
//!
//! workspace-initialization FR-060 and FR-070: the branch a person chose for
//! this repository, else `develop` when the remote has it, else the remote
//! default branch. Launch, delivery checks and cleanup must agree on this
//! answer, so they all read it here.

use std::path::{Path, PathBuf};

use gwt_core::{GwtError, Result};

/// Assumed only while neither `origin/develop` nor `origin/HEAD` is known.
const FALLBACK_BRANCH: &str = "develop";

/// In the repository's common Git directory, so every worktree reads the same
/// choice and no Git process is needed to read it.
const CHOICE_FILE: &str = "gwt-base-branch";

const DEVELOP_REF: &str = "refs/remotes/origin/develop";
const REMOTE_HEAD_REF: &str = "refs/remotes/origin/HEAD";
/// Read only when `origin/HEAD` was never recorded in this clone.
const CONVENTIONAL_DEFAULTS: [&str; 2] = ["refs/remotes/origin/main", "refs/remotes/origin/master"];

/// The `git` arguments whose output [`integration_base_from_refs`] reads, for a
/// caller that has to bound or observe the call itself.
pub const INTEGRATION_BASE_REFS: [&str; 6] = [
    "for-each-ref",
    "--format=%(refname) %(symref)",
    DEVELOP_REF,
    REMOTE_HEAD_REF,
    CONVENTIONAL_DEFAULTS[0],
    CONVENTIONAL_DEFAULTS[1],
];

/// [`integration_base_branch`] from the output of [`INTEGRATION_BASE_REFS`].
/// Ask [`chosen_base_branch`] first: the refs do not know what a person chose.
pub fn integration_base_from_refs(for_each_ref_stdout: &str) -> String {
    parse_integration_base(for_each_ref_stdout).unwrap_or_else(|| FALLBACK_BRANCH.to_string())
}

/// The integration branch name (without `origin/`), or `None` when the refs on
/// disk do not say. Reads local refs only; it never fetches.
///
/// `repo_path` may be a worktree, a repository, or a workspace home whose
/// repository is a child directory.
pub fn known_integration_base_branch(repo_path: &Path) -> Option<String> {
    chosen_base_branch(repo_path).or_else(|| automatic_base_branch(repo_path))
}

/// The branch chosen for this repository, also after it has gone from the
/// remote: work then stops with a reason instead of moving to another branch.
pub fn chosen_base_branch(repo_path: &Path) -> Option<String> {
    let choice = std::fs::read_to_string(choice_file(repo_path)?).ok()?;
    let choice = choice.trim();
    (!choice.is_empty()).then(|| choice.to_owned())
}

/// Start this repository's work from `branch`, which `origin` has to have.
/// `None`, and the branch gwt would take by itself, end an earlier choice.
pub fn choose_base_branch(repo_path: &Path, branch: Option<&str>) -> Result<()> {
    let file = choice_file(repo_path)
        .ok_or_else(|| GwtError::Other("This project has no Git repository.".into()))?;
    let chosen = match branch.map(str::trim) {
        Some(branch) => {
            // gwt deletes these once they are delivered.
            if !offered_as_base(branch) {
                return Err(GwtError::Other(format!(
                    "Work cannot start from {branch}. Choose another branch."
                )));
            }
            let root = crate::worktree::main_worktree_root(repo_path)?;
            crate::WorktreeManager::new(&root).fetch_base_branch(branch)?;
            (automatic_base_branch(repo_path).as_deref() != Some(branch)).then_some(branch)
        }
        None => None,
    };
    let saved = match chosen {
        Some(branch) => gwt_core::atomic_file::write_atomic(&file, branch.as_bytes()),
        None => match std::fs::remove_file(&file) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        },
    };
    saved.map_err(|error| GwtError::Other(format!("The branch could not be saved: {error}")))
}

/// Keep the choice of `from` (a common Git directory) when its repository gets
/// a new one.
pub(crate) fn carry_choice(from: &Path, to: &Path) -> std::io::Result<()> {
    match std::fs::copy(from.join(CHOICE_FILE), to.join(CHOICE_FILE)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

fn choice_file(repo_path: &Path) -> Option<PathBuf> {
    let root = crate::worktree::main_worktree_root(repo_path).ok()?;
    Some(gwt_core::repo_hash::repository_common_dir(&root)?.join(CHOICE_FILE))
}

/// The branches of `origin` work can start from, from the refs on disk. gwt's
/// own `work/*` branches are not among them.
pub fn base_branch_choices(repo_path: &Path) -> Vec<String> {
    let Ok(root) = crate::worktree::main_worktree_root(repo_path) else {
        return Vec::new();
    };
    let Ok(output) = gwt_core::process::run_git_logged(
        &[
            "for-each-ref",
            "--format=%(refname:lstrip=3)",
            "refs/remotes/origin/",
        ],
        Some(&root),
    ) else {
        return Vec::new();
    };
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|branch| offered_as_base(branch))
        .map(str::to_owned)
        .collect()
}

/// Whether a branch of the remote is one that work may start from.
pub fn offered_as_base(branch: &str) -> bool {
    !branch.is_empty()
        && branch != "HEAD"
        && !branch.starts_with("work/")
        && branch != "pm/resident"
}

/// What gwt takes by itself, without a choice.
pub fn automatic_base_branch(repo_path: &Path) -> Option<String> {
    let root = crate::worktree::main_worktree_root(repo_path).ok()?;
    if develop_ref_on_disk(&root) {
        return Some(FALLBACK_BRANCH.to_string());
    }
    let output = gwt_core::process::run_git_logged(&INTEGRATION_BASE_REFS, Some(&root)).ok()?;
    if !output.status.success() {
        return None;
    }
    parse_integration_base(&String::from_utf8_lossy(&output.stdout))
}

/// Whether Git's own files name `origin/develop`, which settles the answer. The
/// open windows ask all the time, and each question started a Git process.
/// Anything else, another ref storage included, is left to Git.
fn develop_ref_on_disk(root: &Path) -> bool {
    let Some(common) = gwt_core::repo_hash::repository_common_dir(root) else {
        return false;
    };
    let names_a_commit = |oid: &str| {
        matches!(oid.len(), 40 | 64)
            && oid.bytes().all(|b| b.is_ascii_hexdigit())
            && oid.bytes().any(|b| b != b'0')
    };
    match std::fs::read_to_string(common.join(DEVELOP_REF)) {
        Ok(oid) => names_a_commit(oid.trim_end()),
        // A loose ref that is broken or points elsewhere hides the packed one.
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => false,
        Err(_) => std::fs::read_to_string(common.join("packed-refs")).is_ok_and(|refs| {
            refs.lines().any(|line| {
                line.split_once(' ')
                    .is_some_and(|(oid, name)| name == DEVELOP_REF && names_a_commit(oid))
            })
        }),
    }
}

/// [`known_integration_base_branch`], keeping the historical `develop` for a
/// repository whose refs were never fetched.
pub fn integration_base_branch(repo_path: &Path) -> String {
    known_integration_base_branch(repo_path).unwrap_or_else(|| FALLBACK_BRANCH.to_string())
}

/// The remote-tracking name of [`integration_base_branch`], e.g. `origin/main`.
pub fn integration_base_ref(repo_path: &Path) -> String {
    format!("origin/{}", integration_base_branch(repo_path))
}

fn parse_integration_base(for_each_ref_stdout: &str) -> Option<String> {
    let refs: std::collections::HashMap<&str, &str> = for_each_ref_stdout
        .lines()
        .map(|line| line.split_once(' ').unwrap_or((line, "")))
        .collect();
    let branch = |tracking_ref: &str| {
        tracking_ref
            .trim()
            .strip_prefix("refs/remotes/origin/")
            .filter(|branch| !branch.is_empty())
            .map(str::to_string)
    };
    if refs.contains_key(DEVELOP_REF) {
        return branch(DEVELOP_REF);
    }
    refs.get(REMOTE_HEAD_REF)
        .and_then(|target| branch(target))
        .or_else(|| {
            CONVENTIONAL_DEFAULTS
                .into_iter()
                .find(|name| refs.contains_key(name))
                .and_then(branch)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn develop_wins_over_the_default_branch() {
        assert_eq!(
            parse_integration_base(
                "refs/remotes/origin/HEAD refs/remotes/origin/main\nrefs/remotes/origin/develop \n"
            )
            .as_deref(),
            Some("develop")
        );
    }

    #[test]
    fn default_branch_is_used_without_develop() {
        assert_eq!(
            parse_integration_base("refs/remotes/origin/HEAD refs/remotes/origin/release/next\n")
                .as_deref(),
            Some("release/next")
        );
    }

    #[test]
    fn recorded_default_precedes_conventional_names() {
        let refs = "refs/remotes/origin/HEAD refs/remotes/origin/trunk\nrefs/remotes/origin/main \nrefs/remotes/origin/master \n";
        assert_eq!(parse_integration_base(refs).as_deref(), Some("trunk"));
        let refs = "refs/remotes/origin/main \nrefs/remotes/origin/master \n";
        assert_eq!(parse_integration_base(refs).as_deref(), Some("main"));
    }

    #[test]
    fn unknown_refs_are_not_guessed() {
        assert_eq!(parse_integration_base(""), None);
        // A HEAD that is not symbolic names no branch.
        assert_eq!(parse_integration_base("refs/remotes/origin/HEAD \n"), None);
        let temp = tempfile::tempdir().unwrap();
        assert_eq!(known_integration_base_branch(temp.path()), None);
        assert_eq!(integration_base_ref(temp.path()), "origin/develop");
        assert_eq!(integration_base_from_refs(""), "develop");
    }

    /// The shortcut says the same as Git while the ref is loose, packed, both
    /// or gone.
    #[test]
    fn develop_is_read_from_the_files_of_git() {
        let temp = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let output = gwt_core::process::hidden_command("git")
                .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
                .args(args)
                .env("GIT_DEFAULT_REF_FORMAT", "files")
                .current_dir(temp.path())
                .output()
                .unwrap();
            assert!(output.status.success(), "git {args:?}");
        };
        let same_as_git = |known: bool| {
            assert_eq!(develop_ref_on_disk(temp.path()), known);
            let expected = known.then_some("develop");
            assert_eq!(automatic_base_branch(temp.path()).as_deref(), expected);
        };
        git(&["init", "-q"]);
        git(&["commit", "-q", "--allow-empty", "-m", "first"]);
        git(&["update-ref", "refs/remotes/origin/develop-2", "HEAD"]);
        same_as_git(false);
        git(&["update-ref", DEVELOP_REF, "HEAD"]);
        same_as_git(true);
        git(&["pack-refs", "--all"]);
        assert!(!temp.path().join(".git").join(DEVELOP_REF).exists());
        same_as_git(true);
        // A crash can leave a loose ref empty. It hides the packed one from Git.
        let loose = temp.path().join(".git").join(DEVELOP_REF);
        std::fs::create_dir_all(loose.parent().unwrap()).unwrap();
        for broken in ["", "junk\n", "0000000000000000000000000000000000000000\n"] {
            std::fs::write(&loose, broken).unwrap();
            same_as_git(false);
        }
        std::fs::remove_file(&loose).unwrap();
        git(&["commit", "-q", "--allow-empty", "-m", "second"]);
        git(&["update-ref", DEVELOP_REF, "HEAD"]);
        same_as_git(true);
        git(&["update-ref", "-d", DEVELOP_REF]);
        same_as_git(false);
    }

    // workspace-initialization FR-070 and AC-055.
    #[test]
    fn a_chosen_branch_is_the_base_until_the_choice_ends() {
        let temp = tempfile::tempdir().unwrap();
        let git = |dir: &Path, args: &[&str]| {
            let output = gwt_core::process::hidden_command("git")
                .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        let (remote, repo) = (temp.path().join("remote"), temp.path().join("repo"));
        std::fs::create_dir(&remote).unwrap();
        git(&remote, &["init", "-q", "-b", "main"]);
        git(&remote, &["commit", "-q", "--allow-empty", "-m", "first"]);
        for branch in ["develop", "release/next", "work/issue-1"] {
            git(&remote, &["branch", branch]);
        }
        git(
            temp.path(),
            &["clone", "-q", remote.to_str().unwrap(), "repo"],
        );
        let worktree = temp.path().join("side");
        git(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "side",
                worktree.to_str().unwrap(),
            ],
        );
        assert_eq!(integration_base_ref(&worktree), "origin/develop");
        assert_eq!(
            base_branch_choices(&repo),
            ["develop", "main", "release/next"]
        );

        choose_base_branch(&worktree, Some("release/next")).unwrap();
        for place in [&repo, &worktree] {
            assert_eq!(integration_base_ref(place), "origin/release/next");
        }
        let prepare = || crate::WorktreeManager::new(&repo).prepare_start_work_base();
        assert_eq!(prepare().unwrap(), "origin/release/next");

        // A name `origin` does not have changes nothing.
        for name in ["missing", "", "--upload-pack=x", "a..b", "work/issue-1"] {
            assert!(choose_base_branch(&repo, Some(name)).is_err(), "{name}");
        }
        assert_eq!(chosen_base_branch(&repo).as_deref(), Some("release/next"));

        // Gone from the remote: say so, and never move on to another branch.
        git(&remote, &["branch", "-D", "release/next"]);
        let refused = prepare().unwrap_err().to_string();
        assert!(refused.contains("release/next"), "{refused}");
        assert_eq!(integration_base_ref(&repo), "origin/release/next");

        // The branch gwt takes by itself is no choice of its own.
        choose_base_branch(&repo, Some("develop")).unwrap();
        assert_eq!(chosen_base_branch(&repo), None);
        choose_base_branch(&repo, Some("main")).unwrap();
        choose_base_branch(&repo, None).unwrap();
        assert_eq!(integration_base_ref(&repo), "origin/develop");
    }
}
