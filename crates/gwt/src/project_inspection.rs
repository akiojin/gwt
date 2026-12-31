//! What a project is like before it is opened
//! (first-run-setup FR-026 to FR-031).
//!
//! The inspection only reads: no branch, folder or setting changes. Whatever
//! it could not read stays `None`, so the screen never presents a guess as a
//! fact. In particular an unread permission is not a missing one.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::Arc,
};

use serde::Serialize;
use serde_json::Value;

use crate::setup_checks::{GithubAnswer, Probe};

/// Instruction files the agents read, in the order they are shown.
const INSTRUCTION_FILES: [&str; 4] = ["AGENTS.md", "CLAUDE.md", "GEMINI.md", "QWEN.md"];
/// Issues read for the summary: one page of the GitHub API.
const ISSUE_PAGE: usize = 100;
/// Authors whose permission is looked up. Past this the rest stays unread.
const AUTHOR_LIMIT: usize = 20;

/// Where the project to inspect is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectSource {
    /// `owner/name` on GitHub, not on this machine yet.
    Github(String),
    /// A folder on this machine.
    Folder(std::path::PathBuf),
}

impl ProjectSource {
    /// What a screen asked for: exactly one of a repository (`owner/name` or
    /// its GitHub address) and a folder.
    pub fn from_request(repository: Option<String>, path: Option<String>) -> Result<Self, String> {
        match (repository, path) {
            (Some(repository), None) => {
                let repository = repository.trim();
                if !repository.contains(':') {
                    return Ok(Self::Github(repository.to_owned()));
                }
                crate::scheduler_worker::parse_github_remote_url(repository)
                    .map(|(owner, name)| Self::Github(format!("{owner}/{name}")))
                    .ok_or_else(|| {
                        "Enter the address of a GitHub repository, such as https://github.com/owner/name."
                            .to_owned()
                    })
            }
            (None, Some(path)) => Ok(Self::Folder(crate::home_path::read(&path))),
            _ => Err("Choose a GitHub repository or a folder.".into()),
        }
    }
}

/// What an inspection is reading now, in this order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InspectionStep {
    /// The folder, or the repository on GitHub.
    Source,
    /// The branch to start from and the checks it requires.
    Branches,
    /// Tasks and instructions for agents.
    Tasks,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ProjectInspection {
    /// `owner/name` on GitHub, when the project has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    /// Whether this sign-in can write to the repository.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub can_write: Option<bool>,
    /// The branch work starts from (workspace-initialization FR-060).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_branch: Option<String>,
    /// Branches work could start from instead (workspace-initialization FR-070).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub branches: Vec<String>,
    /// Checks GitHub requires before a change is merged into that branch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub required_checks: Option<usize>,
    /// GitHub refuses force pushes to that branch. Read only where checks are
    /// required: without them no task starts by itself anyway.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub force_push_refused: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issues: Option<IssueSummary>,
    /// Instruction files for agents at the top of the project.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instructions: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder: Option<FolderReport>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct IssueSummary {
    pub open: usize,
    /// There are more than the ones counted.
    pub more: bool,
    /// Issues from people who cannot write to the repository. They wait for
    /// an answer before anyone starts them (FR-028).
    pub outside: usize,
    /// Issues whose author's permission could not be read. They wait too.
    pub unconfirmed: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FolderShape {
    /// Already laid out as a gwt workspace.
    Workspace,
    /// An ordinary Git checkout: opening it changes its layout first.
    Checkout,
    /// Not under Git.
    NoGit,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FolderReport {
    pub shape: FolderShape,
    /// Changes not committed yet. They are kept through a layout change.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uncommitted: Option<usize>,
    /// Space the layout change needs, and what is free. Only for a checkout.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub space: Option<SpaceReport>,
    /// Work folders of this repository that Git has locked. The layout cannot
    /// change while there is one. Only for a checkout.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub locked: Vec<String>,
    /// What putting it under Git would record. Only for a folder without Git.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_record: Option<crate::first_record::FirstRecord>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct SpaceReport {
    pub needed_bytes: u64,
    pub free_bytes: u64,
}

impl SpaceReport {
    pub fn is_enough(self) -> bool {
        self.free_bytes >= self.needed_bytes
    }
}

/// Inspect `source`. An error is only what leaves nothing to show: a
/// repository that does not exist or that this sign-in cannot see, or a `base`
/// that it does not have. `at` hears what is being read.
pub fn inspect(
    source: &ProjectSource,
    base: Option<&str>,
    probe: &Arc<Probe>,
    at: &(dyn Fn(InspectionStep) + Sync),
) -> Result<ProjectInspection, String> {
    at(InspectionStep::Source);
    match source {
        ProjectSource::Github(repository) => inspect_github(repository, base, probe, at),
        ProjectSource::Folder(path) => inspect_folder(path, base, probe, at),
    }
}

fn inspect_folder(
    path: &Path,
    base: Option<&str>,
    probe: &Arc<Probe>,
    at: &(dyn Fn(InspectionStep) + Sync),
) -> Result<ProjectInspection, String> {
    if !path.is_dir() {
        return Err("This folder no longer exists. Choose another one.".into());
    }
    let shape = match gwt_git::detect_repo_type(path) {
        gwt_git::RepoType::Normal { .. } => FolderShape::Checkout,
        gwt_git::RepoType::Bare { .. } => FolderShape::Workspace,
        gwt_git::RepoType::NonRepo => FolderShape::NoGit,
    };
    let mut report = ProjectInspection {
        instructions: Some(instruction_files(|name| path.join(name).is_file())),
        folder: Some(FolderReport {
            shape,
            uncommitted: None,
            space: None,
            locked: Vec::new(),
            first_record: (shape == FolderShape::NoGit)
                .then(|| crate::first_record::look(path, probe.as_ref())),
        }),
        ..Default::default()
    };
    if shape == FolderShape::NoGit {
        return Ok(report);
    }
    let folder = path.to_string_lossy();
    let git = |args: &[&str]| {
        let mut line = vec!["-C", folder.as_ref()];
        line.extend_from_slice(args);
        probe("git", &line)
            .ok()
            .filter(|output| output.success())
            .map(|output| output.stdout)
    };
    if shape == FolderShape::Checkout {
        report.folder = Some(FolderReport {
            shape,
            uncommitted: git(&["status", "--porcelain=v1", "-z", "--no-renames"]).map(|changes| {
                changes
                    .split('\0')
                    .filter(|entry| !entry.is_empty())
                    .count()
            }),
            space: gwt_core::migration::validator::required_disk_space(path)
                .ok()
                .zip(fs2::available_space(path).ok())
                .map(|(needed_bytes, free_bytes)| SpaceReport {
                    needed_bytes,
                    free_bytes,
                }),
            locked: git(&["worktree", "list", "--porcelain"])
                .map(|list| locked_worktrees(&list))
                .unwrap_or_default(),
            first_record: None,
        });
    }
    let root = gwt_git::worktree::main_worktree_root(path).unwrap_or_else(|_| path.to_path_buf());
    let chosen = base
        .map(str::to_owned)
        .or_else(|| gwt_git::chosen_base_branch(&root));
    report.base_branch = chosen
        .clone()
        .or_else(|| gwt_git::automatic_base_branch(&root));
    report.branches = gwt_git::base_branch_choices(&root);
    let repository = git(&["remote", "get-url", "origin"])
        .and_then(|url| crate::scheduler_worker::parse_github_remote_url(url.trim()));
    // Kept only on this computer: the branch that is there is the one.
    if git(&["remote"]).is_some_and(|remotes| remotes.trim().is_empty()) {
        report.base_branch = report.base_branch.or_else(|| {
            git(&["symbolic-ref", "--short", "HEAD"]).map(|branch| branch.trim().to_owned())
        });
    }
    let Some((owner, name)) = repository else {
        return match base {
            Some(base) if !report.branches.iter().any(|branch| branch == base) => {
                Err(no_branch(base))
            }
            _ => Ok(report),
        };
    };
    let repository = format!("{owner}/{name}");
    // Offline, or without access: the folder itself still opens.
    Ok(
        match inspect_github(&repository, chosen.as_deref(), probe, at) {
            Ok(remote) => ProjectInspection {
                base_branch: remote.base_branch.or(report.base_branch),
                branches: if remote.branches.is_empty() {
                    report.branches
                } else {
                    remote.branches
                },
                instructions: report.instructions,
                folder: report.folder,
                ..remote
            },
            Err(error) if base.is_some() => return Err(error),
            Err(_) => ProjectInspection {
                repository: Some(repository),
                ..report
            },
        },
    )
}

/// The folders `git worktree list --porcelain` marks as locked.
pub fn locked_worktrees(list: &str) -> Vec<String> {
    list.split("\n\n")
        .filter(|entry| {
            entry
                .lines()
                .any(|line| line == "locked" || line.starts_with("locked "))
        })
        .filter_map(|entry| entry.lines().next()?.strip_prefix("worktree "))
        .map(str::to_owned)
        .collect()
}

fn no_branch(name: &str) -> String {
    format!("This repository has no branch named {name}.")
}

fn inspect_github(
    repository: &str,
    base: Option<&str>,
    probe: &Arc<Probe>,
    at: &(dyn Fn(InspectionStep) + Sync),
) -> Result<ProjectInspection, String> {
    let well_formed = repository.split('/').count() == 2
        && repository.split('/').all(|part| {
            !part.is_empty()
                && !matches!(part, "." | "..")
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        });
    if !well_formed {
        return Err("Enter a GitHub repository as owner/name.".into());
    }
    let read = |path: &str| github(probe, &format!("repos/{repository}{path}"));
    let answer = read("").ok_or("Could not reach GitHub. Check the connection, then try again.")?;
    match answer.status {
        200 => {}
        401 => return Err("Sign in to GitHub again, then try again.".into()),
        403 | 404 => {
            return Err(format!(
                "{repository} was not found, or this GitHub sign-in cannot open it."
            ))
        }
        status => {
            return Err(format!(
                "GitHub answered with an error ({status}). Try again."
            ))
        }
    }
    at(InspectionStep::Branches);
    let can_write = answer.body["permissions"]["push"].as_bool();
    let branch = base.unwrap_or("develop");
    let base_branch = match read(&format!("/branches/{}", encoded(branch))).map(|a| a.status) {
        Some(200) => Some(branch.to_owned()),
        Some(404) if base.is_some() => return Err(no_branch(branch)),
        Some(404) => answer.body["default_branch"].as_str().map(str::to_owned),
        // Not knowing whether the branch exists is not its absence.
        _ => None,
    };
    at(InspectionStep::Tasks);
    let ((required_checks, force_push_refused), branches, (issues, instructions)) =
        std::thread::scope(|scope| {
            let checks = scope.spawn(|| {
                base_branch
                    .as_deref()
                    .map(|branch| merge_conditions(&read, branch))
            });
            let branches = scope.spawn(|| branch_names(&read));
            let issues = scope.spawn(|| issue_summary(&read, can_write));
            let instructions = base_branch
                .as_deref()
                .and_then(|branch| read(&format!("/contents?ref={}", encoded(branch))))
                .and_then(|answer| github_instructions(&answer));
            (
                checks.join().ok().flatten().unwrap_or_default(),
                branches.join().unwrap_or_default(),
                (issues.join().ok().flatten(), instructions),
            )
        });
    Ok(ProjectInspection {
        repository: Some(repository.to_owned()),
        can_write,
        base_branch,
        branches,
        required_checks,
        force_push_refused,
        issues,
        instructions,
        folder: None,
    })
}

fn github(probe: &Arc<Probe>, path: &str) -> Option<GithubAnswer> {
    let output = probe("gh", &["api", "--hostname", "github.com", "-i", path]).ok()?;
    GithubAnswer::parse(&output.stdout)
}

/// The branches to offer: one page of the GitHub API. The project settings know
/// all of them once the project is here.
fn branch_names(read: &impl Fn(&str) -> Option<GithubAnswer>) -> Vec<String> {
    read("/branches?per_page=100")
        .filter(|answer| answer.status == 200)
        .map(|answer| {
            array(&answer.body)
                .iter()
                .filter_map(|branch| branch["name"].as_str())
                .filter(|name| gwt_git::offered_as_base(name))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// A branch name as one part of a GitHub API path or query.
fn encoded(branch: &str) -> String {
    let mut encoded = String::with_capacity(branch.len());
    for byte in branch.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// What has to hold before a task starts by itself (the scheduler judges it
/// again with `gwt_git::branch_protection`): how many checks GitHub requires,
/// and whether it refuses force pushes. `None` is what could not be read.
fn merge_conditions(
    read: &(impl Fn(&str) -> Option<GithubAnswer> + Sync),
    branch: &str,
) -> (Option<usize>, Option<bool>) {
    let branch = encoded(branch);
    let Some((checks, refused_by_rule)) = required_checks(read, &branch) else {
        return (None, None);
    };
    let refused = match (checks, refused_by_rule) {
        (0, _) => None,
        (_, true) => Some(true),
        // Only an administrator is told what the protection of a branch allows.
        _ => {
            read(&format!("/branches/{branch}/protection")).and_then(|answer| match answer.status {
                200 => Some(answer.body["allow_force_pushes"]["enabled"] == false),
                404 if answer.body["message"] == "Branch not protected" => Some(false),
                _ => None,
            })
        }
    };
    (Some(checks), refused)
}

/// Checks from branch protection and from rulesets, each counted once, and
/// whether a ruleset refuses force pushes. Both places have to be read.
fn required_checks(
    read: &(impl Fn(&str) -> Option<GithubAnswer> + Sync),
    branch: &str,
) -> Option<(usize, bool)> {
    let protection = read(&format!("/branches/{branch}")).filter(|answer| answer.status == 200)?;
    let rules =
        read(&format!("/rules/branches/{branch}?per_page=100")).filter(|a| a.status == 200)?;
    let mut names = BTreeSet::new();
    let protected = &protection.body["protection"]["required_status_checks"];
    for context in array(&protected["contexts"]) {
        names.extend(context.as_str());
    }
    for check in array(&protected["checks"]) {
        names.extend(check["context"].as_str());
    }
    for rule in array(&rules.body) {
        if rule["type"] == "required_status_checks" {
            for check in array(&rule["parameters"]["required_status_checks"]) {
                names.extend(check["context"].as_str());
            }
        }
    }
    let refused = array(&rules.body)
        .iter()
        .any(|rule| rule["type"] == "non_fast_forward");
    Some((names.len(), refused))
}

fn issue_summary(
    read: &(impl Fn(&str) -> Option<GithubAnswer> + Sync),
    can_write: Option<bool>,
) -> Option<IssueSummary> {
    let page = read(&format!("/issues?state=open&per_page={ISSUE_PAGE}"))
        // 410: the repository has Issues turned off.
        .filter(|answer| matches!(answer.status, 200 | 410))?;
    let rows = array(&page.body);
    let mut by_author: BTreeMap<&str, usize> = BTreeMap::new();
    let mut summary = IssueSummary {
        more: rows.len() >= ISSUE_PAGE,
        ..Default::default()
    };
    for issue in rows.iter().filter(|row| row.get("pull_request").is_none()) {
        summary.open += 1;
        match issue["user"]["login"].as_str() {
            Some(author) => *by_author.entry(author).or_default() += 1,
            None => summary.unconfirmed += 1,
        }
    }
    // Only someone who can write may read another person's permission.
    let look_up = if can_write == Some(true) {
        AUTHOR_LIMIT
    } else {
        0
    };
    for (index, (author, count)) in by_author.into_iter().enumerate() {
        let trusted = (index < look_up)
            .then(|| read(&format!("/collaborators/{}/permission", encoded(author))))
            .flatten()
            .and_then(|answer| author_can_write(&answer));
        match trusted {
            Some(true) => {}
            Some(false) => summary.outside += count,
            None => summary.unconfirmed += count,
        }
    }
    Some(summary)
}

/// Whether the person of a `collaborators/{login}/permission` answer can
/// write to the repository; `None` when the answer does not tell.
fn author_can_write(answer: &GithubAnswer) -> Option<bool> {
    match answer.status {
        200 => Some(matches!(
            answer.body["permission"].as_str()?,
            "admin" | "write"
        )),
        // Not a user GitHub can look up, for instance an app.
        404 => Some(false),
        _ => None,
    }
}

fn github_instructions(answer: &GithubAnswer) -> Option<Vec<String>> {
    if answer.status != 200 {
        return None;
    }
    let names: BTreeSet<&str> = array(&answer.body)
        .iter()
        .filter(|entry| entry["type"] == "file")
        .filter_map(|entry| entry["name"].as_str())
        .collect();
    Some(instruction_files(|name| names.contains(name)))
}

fn instruction_files(exists: impl Fn(&str) -> bool) -> Vec<String> {
    INSTRUCTION_FILES
        .iter()
        .filter(|name| exists(name))
        .map(|name| (*name).to_owned())
        .collect()
}

fn array(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

#[cfg(test)]
#[path = "project_inspection/tests.rs"]
mod tests;
