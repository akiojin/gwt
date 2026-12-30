//! Where the work of somebody else and the work on this computer meet
//! (team-work-on-github FR-046, FR-047).
//!
//! The claims on the Issues say who works on what. The branch behind a claim
//! is on `origin`, which the agents here fetch anyway, so comparing what both
//! change asks nothing of GitHub and nobody has to send a list of files.

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

use gwt_core::workspace_projection::{load_workspace_projection, WorkspaceStatusCategory};
use serde::Serialize;

use super::team::TeamWork;
use crate::{
    cli::{
        delivery_paths::{classify_path, DeliveryPath},
        verify_derivation::{changed_source_paths_since, integration_merge_base},
    },
    repository_screen::issue_of_branch,
};

/// How many agents are looked at, those that did something last first.
const MAX_AGENTS: usize = 12;
/// How many files one meeting names.
const SHOWN_FILES: usize = 10;
/// Tools write these in nearly every change, so they say nothing.
const WRITTEN_BY_TOOLS: [&str; 7] = [
    "Cargo.lock",
    "package-lock.json",
    "pnpm-lock.yaml",
    "yarn.lock",
    "bun.lock",
    "go.sum",
    "CHANGELOG.md",
];

/// The same Issue, or the same files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Overlap {
    /// What the other side works on.
    pub issue: u64,
    pub title: String,
    pub person: Option<String>,
    pub machine: String,
    pub branch: Option<String>,
    /// The branch here that meets it, and its Issue where the name says one.
    pub branch_here: String,
    pub issue_here: Option<u64>,
    pub same_issue: bool,
    /// Files that both change, at most ten.
    pub files: Vec<String>,
    /// How many more there are.
    pub more_files: usize,
}

struct Here {
    branch: String,
    issue: Option<u64>,
    files: BTreeSet<String>,
}

/// Compare the work of others in `work` with that of the agents here.
pub(crate) fn find(project_root: &Path, work: &[TeamWork]) -> Vec<Overlap> {
    let others: Vec<&TeamWork> = work.iter().filter(|work| !work.this_machine).collect();
    if others.is_empty() {
        return Vec::new();
    }
    let here = here(project_root);
    if here.is_empty() {
        return Vec::new();
    }
    let mut found = Vec::new();
    for other in others {
        let branch = branch_of(project_root, other);
        let files = branch
            .as_deref()
            .map(|branch| files_on_origin(project_root, branch))
            .unwrap_or_default();
        for own in &here {
            if branch.as_deref() == Some(own.branch.as_str()) && own.issue != Some(other.issue) {
                continue;
            }
            let mut both: Vec<String> = own.files.intersection(&files).cloned().collect();
            let same_issue = own.issue == Some(other.issue);
            if both.is_empty() && !same_issue {
                continue;
            }
            let more_files = both.len().saturating_sub(SHOWN_FILES);
            both.truncate(SHOWN_FILES);
            found.push(Overlap {
                issue: other.issue,
                title: other.title.clone(),
                person: other.person.clone(),
                machine: other.machine.clone(),
                branch: branch.clone(),
                branch_here: own.branch.clone(),
                issue_here: own.issue,
                same_issue,
                files: both,
                more_files,
            });
        }
    }
    found
}

/// What the agents of this project change in their own worktrees, committed or
/// not.
fn here(project_root: &Path) -> Vec<Here> {
    let agents = match load_workspace_projection(project_root) {
        Ok(Some(projection)) => projection.agents,
        Ok(None) => return Vec::new(),
        Err(error) => {
            tracing::warn!(%error, "whether work meets that of others is not known");
            return Vec::new();
        }
    };
    let mut agents = agents;
    agents.sort_by_key(|agent| std::cmp::Reverse(agent.updated_at));
    let worktrees: BTreeSet<(String, PathBuf)> = agents
        .into_iter()
        .filter(|agent| {
            !agent.is_shell_work() && agent.status_category != WorkspaceStatusCategory::Done
        })
        .filter_map(|agent| Some((agent.branch?, agent.worktree_path?)))
        .filter(|(_, worktree)| worktree.is_dir())
        .take(MAX_AGENTS)
        .collect();
    worktrees
        .into_iter()
        .filter_map(|(branch, worktree)| {
            let issue = issue_of_branch(&branch);
            let files = integration_merge_base(&worktree)
                .and_then(|base| changed_source_paths_since(&worktree, &base).ok())
                .unwrap_or_default();
            let files: BTreeSet<String> = files.into_iter().filter(|file| tells(file)).collect();
            (issue.is_some() || !files.is_empty()).then_some(Here {
                branch,
                issue,
                files,
            })
        })
        .collect()
}

/// The branch the claim names, or the one gwt names after the Issue.
fn branch_of(project_root: &Path, work: &TeamWork) -> Option<String> {
    let named = work.work.as_ref().and_then(|work| work.branch.clone());
    named.or_else(|| {
        let prefix = "refs/remotes/origin/";
        let pattern = format!("{prefix}work/issue-{}*", work.issue);
        let listed = lines(
            project_root,
            &[
                "for-each-ref",
                "--sort=-committerdate",
                "--format=%(refname)",
                &pattern,
            ],
        );
        listed
            .iter()
            .filter_map(|name| name.strip_prefix(prefix))
            .find(|branch| issue_of_branch(branch) == Some(work.issue))
            .map(str::to_string)
    })
}

fn files_on_origin(project_root: &Path, branch: &str) -> BTreeSet<String> {
    let Some(base) = gwt_git::known_integration_base_branch(project_root) else {
        return BTreeSet::new();
    };
    // The full name, so nothing in it is read as an option of git.
    let span = format!("refs/remotes/origin/{base}...refs/remotes/origin/{branch}");
    let args = ["diff", "--no-renames", "--name-only", "-z", &span, "--"];
    let Some(output) = git(project_root, &args) else {
        return BTreeSet::new();
    };
    output
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty() && classify_path(path) == DeliveryPath::Product)
        .filter_map(|path| std::str::from_utf8(path).ok())
        .filter(|file| tells(file))
        .map(str::to_string)
        .collect()
}

fn tells(file: &str) -> bool {
    let name = file.rsplit('/').next().unwrap_or(file);
    !WRITTEN_BY_TOOLS.contains(&name)
}

fn lines(root: &Path, args: &[&str]) -> Vec<String> {
    git(root, args)
        .map(|output| {
            String::from_utf8_lossy(&output)
                .lines()
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// `None` also when the branch was never fetched.
fn git(root: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let output = gwt_core::process::run_git_logged(args, Some(root)).ok()?;
    output.status.success().then_some(output.stdout)
}

#[cfg(test)]
#[path = "overlap_tests.rs"]
mod tests;
