//! The branch new work starts from and is delivered to.
//!
//! workspace-initialization FR-060: `develop` when the remote has it, else the
//! remote default branch. Launch, delivery checks and cleanup must agree on
//! this answer, so they all read it here.

use std::path::Path;

/// Assumed only while neither `origin/develop` nor `origin/HEAD` is known.
const FALLBACK_BRANCH: &str = "develop";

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
pub fn integration_base_from_refs(for_each_ref_stdout: &str) -> String {
    parse_integration_base(for_each_ref_stdout).unwrap_or_else(|| FALLBACK_BRANCH.to_string())
}

/// The integration branch name (without `origin/`), or `None` when the refs on
/// disk do not say. Reads local refs only; it never fetches.
///
/// `repo_path` may be a worktree, a repository, or a workspace home whose
/// repository is a child directory.
pub fn known_integration_base_branch(repo_path: &Path) -> Option<String> {
    let root = crate::worktree::main_worktree_root(repo_path).ok()?;
    let output = gwt_core::process::run_git_logged(&INTEGRATION_BASE_REFS, Some(&root)).ok()?;
    if !output.status.success() {
        return None;
    }
    parse_integration_base(&String::from_utf8_lossy(&output.stdout))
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
}
