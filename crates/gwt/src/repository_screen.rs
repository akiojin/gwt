//! The Branches screen of a project: its local branches, its worktrees and a
//! read-only look into their files (SPEC repository-browser-window
//! FR-077 to FR-097, SPEC #7007), and the screen of what can be cleared
//! (FR-100 to FR-109).
//!
//! Everything here reads, except the choice of the automatic cleanup, the
//! check for new branches on GitHub, which fetches, and moving records of
//! unused projects aside. Cleaning up goes through `worktree::on_request`,
//! which judges each worktree again when it runs, and saved changes go through
//! `worktree::saved_work`.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::branch_cleanup::is_gwt_workspace_branch;
use crate::branch_list::{self, RemoteStartWorkEligibility};
use crate::cli::worktree_gc;
use crate::project_store_maintenance::{self, UnusedProjects};
use crate::worktree::cleanup::{self, AutoCleanup};
use crate::worktree::saved_work::{allowed, Cleared, Clearing};

use build_caches::{BuildCaches, FolderSize};

pub mod build_caches;

/// The owner id the cleanup of this screen reports under. The screen is not a
/// backend window, so it has no window id.
pub const REPOSITORY_SCREEN_ID: &str = "repository-screen";

/// How many of the changes set aside before a cleanup are listed.
const SAVED_WORK_SHOWN: usize = 20;
/// The same on the screen of what can be cleared.
const SAVED_WORK_JUDGED: usize = 200;
const TEXT_MAX_BYTES: u64 = 5 * 1024 * 1024;
const DIRECTORY_MAX_ENTRIES: usize = 2000;
/// A person waits for the answer of a check, so it does not wait for ever.
const GITHUB_CHECK_LIMIT: Duration = Duration::from_secs(60);

/// Folders at the top of a worktree that are never listed or read
/// (SPEC file-tree-browser FR-005).
const DENIED_TOP_LEVEL: [&str; 12] = [
    ".git",
    ".claude",
    ".codex",
    ".gemini",
    ".gwt",
    "tasks",
    "target",
    "node_modules",
    "dist",
    "build",
    ".next",
    ".nuxt",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum RepositoryRequest {
    Load,
    /// Fetch from `origin` once, then read everything again.
    CheckGithub,
    /// Judge what a cleanup of these branches would keep, without changing
    /// anything.
    CheckCleanup {
        branches: Vec<String>,
    },
    ListFiles {
        worktree: String,
        /// Relative to the worktree, with `/`. Empty for the worktree itself.
        directory: String,
    },
    ReadFile {
        worktree: String,
        path: String,
    },
    /// What happens to the worktrees of completed tasks in this project.
    AutoCleanup,
    /// Choose what happens to the worktrees of completed tasks in this
    /// project. No mode: what the computer is set to.
    SetAutoCleanup {
        mode: Option<gwt_config::WorktreeCleanupMode>,
    },
    /// The size of one worktree with everything in it.
    MeasureFolder {
        worktree: String,
    },
    /// The worktrees with a build cache, as far as one listing tells.
    BuildCaches,
    /// Whether the build cache of one worktree can go, and what that frees.
    CheckBuildCache {
        worktree: String,
        /// Leave its size out: the folder was measured already.
        #[serde(default)]
        measured: bool,
    },
    /// The screen was left: what this client asked to be measured is not
    /// waited for anymore.
    StopMeasuring,
    /// Delete the build cache of one worktree. It is judged again.
    ClearBuildCache {
        worktree: String,
    },
    /// The changes set aside before a cleanup, more of them than a view has.
    SavedWork,
    /// Judge whether one of them holds anything the base branch does not.
    CheckSavedWork {
        commit: String,
    },
    /// What gwt keeps about projects nobody used for a long time.
    UnusedProjects,
    /// Whether the list of what can be cleared may clear anything.
    Clearing,
    /// Change that. What is not given stays as it is.
    SetClearing {
        #[serde(default)]
        allowed: Option<bool>,
        #[serde(default)]
        saved_work_days: Option<u32>,
    },
    /// Let go of changes set aside before a cleanup. Each is judged again.
    ClearSavedWork {
        commits: Vec<String>,
    },
    /// Move records of unused projects aside: those named, or all of them.
    SetProjectsAside {
        /// Of the listing the person looked at.
        manifest: String,
        projects: Vec<String>,
        all: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reply", rename_all = "snake_case")]
pub enum RepositoryReply {
    View {
        view: RepositoryView,
    },
    /// One judged branch. `kept` is the reason it would stay.
    CleanupCheck {
        branch: String,
        kept: Option<String>,
        index: usize,
        total: usize,
    },
    Files {
        entries: Vec<FileEntry>,
        truncated: bool,
    },
    File {
        content: FileContent,
    },
    AutoCleanup {
        auto_cleanup: AutoCleanup,
    },
    FolderSize {
        size: FolderSize,
    },
    BuildCaches {
        build_caches: BuildCaches,
    },
    /// `kept` is the reason the build cache would stay.
    BuildCacheCheck {
        kept: Option<String>,
        bytes: Option<u64>,
    },
    BuildCacheCleared {
        /// Why it stayed, or why a part of it did.
        kept: Option<String>,
        /// What went.
        bytes: u64,
        free_bytes: Option<u64>,
    },
    SavedWork {
        saved_work: SavedCopies,
    },
    /// `kept` is the reason the copy would stay.
    SavedWorkCheck {
        kept: Option<String>,
    },
    UnusedProjects {
        unused_projects: UnusedProjects,
    },
    Clearing {
        clearing: Clearing,
    },
    SavedWorkCleared {
        cleared: Cleared,
    },
    ProjectsSetAside {
        moved: usize,
        /// Where they are now, as a person writes it.
        folder: Option<String>,
    },
    Refused {
        message: String,
    },
}

/// An agent window that works on a branch right now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchAgent {
    pub window_id: String,
    pub name: String,
}

/// A running agent with the place it works in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningAgent {
    pub branch: String,
    pub worktree: PathBuf,
    pub agent: BranchAgent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepositoryView {
    /// The folder the places are relative to.
    pub path: String,
    /// The branch on `origin` a cleanup compares with.
    pub base: Option<String>,
    pub branches: Vec<RepositoryBranch>,
    /// What `origin` has and this computer does not, newest first.
    pub github: Vec<GithubBranch>,
    /// When this computer last fetched. `None` when nothing tells.
    pub github_checked_at: Option<String>,
    pub worktrees: Vec<RepositoryWorktree>,
    /// `None` when Git could not tell.
    #[serde(default)]
    pub saved_work: Option<SavedCopies>,
    pub auto_cleanup: AutoCleanup,
}

/// Uncommitted changes gwt set aside before it removed a worktree
/// (worktree-cleanup FR-024).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedCopies {
    pub total: usize,
    /// The newest ones.
    pub copies: Vec<gwt_git::saved_work::SavedWork>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepositoryBranch {
    pub name: String,
    /// `main`, `master` or `develop`: new work starts from it.
    pub shared: bool,
    /// The PM's own branch. No task is worked on there.
    #[serde(default)]
    pub pm: bool,
    pub upstream: Option<String>,
    pub upstream_gone: bool,
    pub ahead: u32,
    pub behind: u32,
    /// When its latest commit was made, as Git writes it.
    pub updated: Option<String>,
    pub issue: Option<u64>,
    /// The path of its worktree, when it has one that can be read.
    pub worktree: Option<String>,
    pub agents: Vec<BranchAgent>,
    /// Why a cleanup of the branch alone would keep it. A branch with a
    /// worktree goes with that worktree.
    pub kept: Option<String>,
}

/// A branch that is on `origin` only, as of the last fetch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubBranch {
    /// Without `origin/`.
    pub name: String,
    /// Who wrote its latest commit, and when.
    pub author: Option<String>,
    pub updated: Option<String>,
    pub issue: Option<u64>,
    /// Everything in it is in the base branch.
    pub merged: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepositoryWorktree {
    pub path: String,
    /// `path` as shown: relative inside the project folder.
    pub place: String,
    pub branch: Option<String>,
    /// The PM's own folder.
    #[serde(default)]
    pub pm: bool,
    pub agents: Vec<BranchAgent>,
    /// Why a cleanup would keep it, as far as one listing tells. `None` is
    /// not a promise: its content has not been looked at.
    pub kept: Option<String>,
    pub readable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    pub name: String,
    /// Relative to the worktree, with `/`.
    pub path: String,
    pub directory: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum FileContent {
    Text { text: String },
    Denied,
    Binary,
    TooLarge { bytes: u64 },
    NotAFile,
    Missing,
}

fn is_pm_branch(name: &str) -> bool {
    name == crate::pm_registry::PM_WORKTREE_BRANCH
}

/// The branches and worktrees of the project, read with a fixed number of Git
/// calls whatever their count.
pub fn load(project_root: &Path, running: &[RunningAgent]) -> Result<RepositoryView, String> {
    let repo_path = canonical(project_root);
    let git_root = worktree_gc::git_root_for(&repo_path);
    let base = gwt_git::known_integration_base_branch(&git_root);
    let base = base.as_deref();
    let merged = base
        .map(|base| merged_branches(&git_root, base))
        .transpose()?
        .unwrap_or_default();
    let missing = gwt_git::missing_upstreams(&git_root).map_err(|error| error.to_string())?;
    let listed = gwt_git::WorktreeManager::new(&git_root)
        .list()
        .map_err(|error| error.to_string())?;
    let roots: Vec<PathBuf> = listed.iter().map(|info| canonical(&info.path)).collect();
    // The first entry is the repository itself: its main folder, or a bare
    // repository, which holds no files of its own.
    let main = roots.first().unwrap_or(&git_root);
    let bare = is_bare(main);
    let folder = if bare {
        main.parent().unwrap_or(main).to_path_buf()
    } else {
        main.clone()
    };
    let guards = worktree_gc::protected_roots(&repo_path, &roots);

    let mut worktrees = Vec::new();
    // The readable path of each branch a worktree holds.
    let mut held_by_branch: HashMap<String, Option<String>> = HashMap::new();
    for (index, (info, root)) in listed.iter().zip(&roots).enumerate() {
        if index == 0 && bare {
            continue;
        }
        let agents = agents_in(running, info.branch.as_deref(), root);
        let kept = if info.prunable {
            Some("Its folder is missing".to_string())
        } else if index == 0 {
            Some("The repository's main folder".to_string())
        } else if info.branch.as_deref().is_some_and(is_pm_branch) {
            Some("The PM works from this folder".to_string())
        } else if guards.iter().any(|guard| guard.root == *root) {
            Some("gwt works from this folder".to_string())
        } else if !agents.is_empty() {
            let names: Vec<&str> = agents.iter().map(|agent| agent.name.as_str()).collect();
            Some(format!("In use by {}", names.join(", ")))
        } else if info.locked {
            Some("Locked with git worktree lock".to_string())
        } else {
            keep_reason_of_branch(info.branch.as_deref(), base, &merged)
        };
        let path = info.path.display().to_string();
        if let Some(branch) = &info.branch {
            held_by_branch.insert(branch.clone(), (!info.prunable).then(|| path.clone()));
        }
        worktrees.push(RepositoryWorktree {
            place: place(&folder, root, &info.path),
            path,
            pm: info.branch.as_deref().is_some_and(is_pm_branch),
            branch: info.branch.clone(),
            agents,
            kept,
            readable: !info.prunable,
        });
    }

    // One reading tells the branches of this computer and those of `origin`.
    let known = gwt_git::branch::list_branches(&git_root).map_err(|error| error.to_string())?;
    let mut authors: HashMap<String, String> = known
        .iter()
        .filter_map(|branch| Some((branch.name.clone(), branch.last_commit_author.clone()?)))
        .collect();
    let entries = branch_list::adapt_branch_inventory(known);
    let github = github_only(&entries, running, &mut authors, &merged);
    let branches = entries
        .into_iter()
        .filter(|entry| entry.scope == crate::BranchScope::Local)
        .map(|entry| {
            let agents: Vec<BranchAgent> = running
                .iter()
                .filter(|running| running.branch == entry.name)
                .map(|running| running.agent.clone())
                .collect();
            let held = held_by_branch.get(&entry.name);
            RepositoryBranch {
                shared: gwt_git::is_protected_branch(&entry.name),
                pm: is_pm_branch(&entry.name),
                upstream_gone: missing.gone.contains(&entry.name),
                // Named, but not on GitHub yet: "No upstream (not pushed yet)".
                upstream: entry
                    .upstream
                    .filter(|_| !missing.unpublished.contains(&entry.name)),
                ahead: entry.ahead,
                behind: entry.behind,
                updated: entry.last_commit_date,
                issue: issue_of_branch(&entry.name),
                worktree: held.cloned().flatten(),
                kept: if is_pm_branch(&entry.name) {
                    Some("The PM's own branch".to_string())
                } else if held.is_some() {
                    Some("A worktree holds it".to_string())
                } else if !agents.is_empty() {
                    Some("An agent is working on it".to_string())
                } else {
                    keep_reason_of_branch(Some(&entry.name), base, &merged)
                },
                agents,
                name: entry.name,
            }
        })
        .collect();

    let saved_work = gwt_git::saved_work::list_saved_work(&git_root, None, SAVED_WORK_SHOWN)
        .map(|(copies, total)| SavedCopies { total, copies })
        .map_err(|error| tracing::warn!(%error, "the saved changes could not be listed"))
        .ok();

    Ok(RepositoryView {
        path: crate::home_path::shown(&folder),
        base: base.map(ToString::to_string),
        branches,
        github,
        github_checked_at: last_fetch(&git_root),
        worktrees,
        saved_work,
        auto_cleanup: cleanup::auto_cleanup(project_root),
    })
}

/// Ask `origin` for its branches, then read everything as `load` does.
pub fn check_github(
    project_root: &Path,
    running: &[RunningAgent],
) -> Result<RepositoryView, String> {
    // From the repository itself, so its own record of the fetch is written.
    let git_root =
        gwt_git::worktree::main_worktree_root(project_root).map_err(|error| error.to_string())?;
    let fetched = {
        let _limit = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
            gwt_core::operation_deadline::now() + GITHUB_CHECK_LIMIT,
        );
        gwt_git::WorktreeManager::new(&git_root).fetch_origin()
    };
    if let Err(error) = fetched {
        tracing::warn!(%error, "GitHub could not be checked for branches");
        return Err(
            "GitHub could not be reached. Check the connection and the GitHub sign-in, then try again."
                .to_string(),
        );
    }
    load(project_root, running)
}

/// What a person reads when a branch they chose is not there anymore.
pub fn branch_is_gone(branch: &str) -> String {
    format!("{branch} is no longer on GitHub or on this computer. Refresh the Branches screen and choose another branch.")
}

/// Whether Git knows neither a local branch of this name nor one of `origin`.
/// The list on the screen can be older than the last fetch.
pub fn is_gone(project_root: &Path, branch: &str) -> bool {
    let local = format!("refs/heads/{branch}");
    let github = format!("refs/remotes/origin/{branch}");
    gwt_git::list_existing_refs(
        &worktree_gc::git_root_for(&canonical(project_root)),
        &[&local, &github],
    )
    .is_ok_and(|known| known.is_empty())
}

/// The branches of `origin` that no local branch holds or tracks. `entries`
/// are in order already.
fn github_only(
    entries: &[crate::BranchListEntry],
    running: &[RunningAgent],
    authors: &mut HashMap<String, String>,
    merged: &HashSet<String>,
) -> Vec<GithubBranch> {
    let active = running
        .iter()
        .map(|running| running.branch.clone())
        .collect();
    let startable: HashSet<String> = branch_list::remote_start_work_eligibility(entries, &active)
        .into_iter()
        .filter(|(_, eligibility)| *eligibility == RemoteStartWorkEligibility::StartWork)
        .map(|(name, _)| name)
        .collect();
    let tracked: HashSet<&str> = entries
        .iter()
        .filter_map(|entry| entry.upstream.as_deref())
        .collect();
    entries
        .iter()
        .filter(|entry| startable.contains(&entry.name) && !tracked.contains(entry.name.as_str()))
        .filter_map(|entry| {
            let name = entry
                .name
                .strip_prefix("origin/")
                .filter(|name| !is_pm_branch(name))?;
            Some(GithubBranch {
                name: name.to_string(),
                author: authors.remove(&entry.name),
                updated: entry.last_commit_date.clone(),
                issue: issue_of_branch(name),
                merged: merged.contains(&entry.name),
            })
        })
        .collect()
}

/// When Git last fetched into this repository. Git empties the file when a
/// fetch begins, so an empty one is a fetch that failed and tells no time.
fn last_fetch(git_root: &Path) -> Option<String> {
    let record = gwt_core::repo_hash::resolve_repository_common_dir(git_root)?.join("FETCH_HEAD");
    let metadata = std::fs::metadata(record).ok()?;
    let at = metadata.modified().ok().filter(|_| metadata.len() > 0)?;
    Some(gwt_core::timestamp::UtcTimestamp::from(at).to_rfc3339())
}

fn keep_reason_of_branch(
    branch: Option<&str>,
    base: Option<&str>,
    merged: &HashSet<String>,
) -> Option<String> {
    let Some(branch) = branch else {
        return Some("No branch is checked out".to_string());
    };
    if !is_gwt_workspace_branch(branch) {
        return Some("Not a gwt work/ branch".to_string());
    }
    let Some(base) = base else {
        return Some("No base branch on origin to compare with".to_string());
    };
    (!merged.contains(branch)).then(|| format!("Not merged into origin/{base}"))
}

fn agents_in(running: &[RunningAgent], branch: Option<&str>, root: &Path) -> Vec<BranchAgent> {
    running
        .iter()
        .filter(|running| {
            branch == Some(running.branch.as_str()) || canonical(&running.worktree) == root
        })
        .map(|running| running.agent.clone())
        .collect()
}

/// Local branches by name, those of `origin` with `origin/` before it.
fn merged_branches(git_root: &Path, base: &str) -> Result<HashSet<String>, String> {
    let merged = worktree_gc::git_stdout(
        git_root,
        &[
            "for-each-ref",
            "--format=%(refname)",
            &format!("--merged=refs/remotes/origin/{base}"),
            "refs/heads/",
            "refs/remotes/origin/",
        ],
    )?;
    Ok(merged
        .lines()
        .filter_map(|line| {
            line.strip_prefix("refs/heads/")
                .or_else(|| line.strip_prefix("refs/remotes/"))
        })
        .map(ToString::to_string)
        .collect())
}

/// `work/issue-<number>` or `work/issue-<number>-…`, as the cleanup of
/// completed tasks reads it. Nothing else is guessed.
pub(crate) fn issue_of_branch(branch: &str) -> Option<u64> {
    let rest = branch.strip_prefix("work/issue-")?;
    let digits = rest.split('-').next()?;
    if !digits.chars().all(|digit| digit.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().filter(|number| *number > 0)
}

fn place(folder: &Path, root: &Path, listed: &Path) -> String {
    match root.strip_prefix(folder) {
        Ok(relative) if !relative.as_os_str().is_empty() => slashed(relative),
        _ => crate::home_path::shown(listed),
    }
}

pub fn auto_cleanup(project_root: &Path) -> AutoCleanup {
    cleanup::auto_cleanup(project_root)
}

/// Save the choice and answer with what applies now.
pub fn set_auto_cleanup(
    project_root: &Path,
    mode: Option<gwt_config::WorktreeCleanupMode>,
) -> Result<AutoCleanup, String> {
    cleanup::set_project_mode(project_root, mode)?;
    Ok(cleanup::auto_cleanup(project_root))
}

/// How much one worktree of this project takes. Reads every folder in it.
/// Ends without an answer once `wanted` says nobody waits for it.
pub fn measure_folder(
    project_root: &Path,
    worktree: &str,
    wanted: &dyn Fn() -> bool,
) -> Result<FolderSize, String> {
    build_caches::size_of_folder(&worktree_root(project_root, worktree)?, wanted)
        .ok_or_else(|| "The screen was left before it was measured.".to_string())
}

/// The changes set aside before a cleanup, the newest ones.
pub fn saved_work(project_root: &Path) -> Result<SavedCopies, String> {
    let git_root = worktree_gc::git_root_for(&canonical(project_root));
    gwt_git::saved_work::list_saved_work(&git_root, None, SAVED_WORK_JUDGED)
        .map(|(copies, total)| SavedCopies { total, copies })
        .map_err(|error| error.to_string())
}

/// Why the copy `commit` would stay (worktree-cleanup FR-026). Reads only.
pub fn check_saved_work(project_root: &Path, commit: &str) -> Result<Option<String>, String> {
    let git_root = worktree_gc::git_root_for(&canonical(project_root));
    let Some(base) = gwt_git::known_integration_base_branch(&git_root) else {
        return Ok(Some("No base branch on origin to compare with".to_string()));
    };
    gwt_git::saved_work::why_copy_stays(&git_root, commit, &format!("refs/remotes/origin/{base}"))
        .map_err(|error| error.to_string())
}

/// What gwt keeps about projects nobody used for 180 days
/// (project-data-directory FR-023).
pub fn unused_projects(project_root: &Path) -> Result<UnusedProjects, String> {
    project_store_maintenance::unused_projects(project_root)
        .map_err(|error| format!("The records of projects could not be read: {error}"))
}

/// Move records of unused projects aside once clearing is allowed. How many
/// moved, and where they are.
pub fn set_projects_aside(
    project_root: &Path,
    manifest: &str,
    projects: &[String],
    all: bool,
) -> Result<(usize, Option<String>), String> {
    allowed()?;
    project_store_maintenance::set_aside(project_root, manifest, projects, all)
        .map(|(moved, folder)| (moved, folder.map(|folder| crate::home_path::shown(&folder))))
        .map_err(|error| {
            tracing::warn!(%error, "the records of unused projects were not moved");
            "The records changed since they were listed, or some of them could not be moved. Nothing was deleted: what was moved is in ~/.gwt/project-quarantine. The list was read again.".to_string()
        })
}

/// One level of a worktree. Folders come first, then files, by name.
pub fn list_files(
    project_root: &Path,
    worktree: &str,
    directory: &str,
) -> Result<(Vec<FileEntry>, bool), String> {
    let root = worktree_root(project_root, worktree)?;
    let hidden = || "This folder is not shown.".to_string();
    let relative = relative_path(directory).ok_or_else(hidden)?;
    let directory = resolve(&root, &relative).map_err(|refusal| match refusal {
        FileContent::Denied => hidden(),
        _ => "This folder is no longer there.".to_string(),
    })?;
    if !directory.is_dir() {
        return Err("This is not a folder.".to_string());
    }
    if !relative.as_os_str().is_empty() && !ignored(&root, &[slashed(&relative)])?.is_empty() {
        return Err(hidden());
    }
    let read = std::fs::read_dir(&directory)
        .map_err(|error| format!("The folder could not be read: {error}"))?;
    let mut entries = Vec::new();
    for entry in read {
        // One unreadable entry does not hide its siblings.
        let Ok(entry) = entry else { continue };
        let path = relative.join(entry.file_name());
        let Ok(target) = resolve(&root, &path) else {
            continue;
        };
        entries.push(FileEntry {
            name: entry.file_name().to_string_lossy().into_owned(),
            path: slashed(&path),
            directory: target.is_dir(),
        });
    }
    let paths: Vec<String> = entries.iter().map(|entry| entry.path.clone()).collect();
    let ignored = ignored(&root, &paths)?;
    entries.retain(|entry| !ignored.contains(&entry.path));
    entries.sort_by(|left, right| {
        right
            .directory
            .cmp(&left.directory)
            .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
            .then_with(|| left.name.cmp(&right.name))
    });
    let truncated = entries.len() > DIRECTORY_MAX_ENTRIES;
    entries.truncate(DIRECTORY_MAX_ENTRIES);
    Ok((entries, truncated))
}

/// The text of one file, or why it is not shown.
pub fn read_file(project_root: &Path, worktree: &str, path: &str) -> Result<FileContent, String> {
    let root = worktree_root(project_root, worktree)?;
    let Some(relative) = relative_path(path).filter(|relative| !relative.as_os_str().is_empty())
    else {
        return Ok(FileContent::Denied);
    };
    let file = match resolve(&root, &relative) {
        Ok(file) => file,
        Err(refusal) => return Ok(refusal),
    };
    // The path as asked for, and the file a symbolic link leads to.
    let mut names = vec![slashed(&relative)];
    if let Ok(target) = file.strip_prefix(&root) {
        names.push(slashed(target));
    }
    if !ignored(&root, &names)?.is_empty() {
        return Ok(FileContent::Denied);
    }
    let Ok(metadata) = std::fs::metadata(&file) else {
        return Ok(FileContent::Missing);
    };
    if !metadata.is_file() {
        return Ok(FileContent::NotAFile);
    }
    if metadata.len() > TEXT_MAX_BYTES {
        return Ok(FileContent::TooLarge {
            bytes: metadata.len(),
        });
    }
    let bytes = match std::fs::read(&file) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(FileContent::Missing)
        }
        Err(error) => return Err(format!("The file could not be read: {error}")),
    };
    Ok(decode(&bytes).map_or(FileContent::Binary, |text| FileContent::Text { text }))
}

/// UTF-8, or UTF-16 with its mark. Anything else is not shown as wrong text.
fn decode(bytes: &[u8]) -> Option<String> {
    let utf16 = |bytes: &[u8], unit: fn([u8; 2]) -> u16| {
        if !bytes.len().is_multiple_of(2) {
            return None;
        }
        let units = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| unit(*pair))
            .collect::<Vec<_>>();
        String::from_utf16(&units).ok()
    };
    let text = if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        utf16(rest, u16::from_le_bytes)
    } else if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        utf16(rest, u16::from_be_bytes)
    } else {
        let rest = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
        std::str::from_utf8(rest).ok().map(ToString::to_string)
    }?;
    (!text.contains('\0')).then_some(text)
}

/// The registered worktree of this project at `requested`. The page names a
/// path, so it is looked up again for every request.
fn worktree_root(project_root: &Path, requested: &str) -> Result<PathBuf, String> {
    let git_root = worktree_gc::git_root_for(&canonical(project_root));
    let listed = gwt_git::WorktreeManager::new(&git_root)
        .list()
        .map_err(|error| error.to_string())?;
    let info = listed
        .iter()
        .enumerate()
        .find(|(index, info)| {
            info.path.display().to_string() == requested
                && !info.prunable
                && !(*index == 0 && is_bare(&info.path))
        })
        .map(|(_, info)| info)
        .ok_or_else(|| "This worktree is no longer part of the project.".to_string())?;
    dunce::canonicalize(&info.path).map_err(|_| "The folder of this worktree is missing.".into())
}

/// `path` as plain names below the worktree: no `..`, no absolute path.
fn relative_path(path: &str) -> Option<PathBuf> {
    let mut relative = PathBuf::new();
    for component in Path::new(path).components() {
        match component {
            Component::Normal(name) => relative.push(name),
            _ => return None,
        }
    }
    (!is_denied(&relative)).then_some(relative)
}

/// The real place of `relative`, only when it is inside `root` and shown.
fn resolve(root: &Path, relative: &Path) -> Result<PathBuf, FileContent> {
    if is_denied(relative) {
        return Err(FileContent::Denied);
    }
    let real = dunce::canonicalize(root.join(relative)).map_err(|_| FileContent::Missing)?;
    match real.strip_prefix(root) {
        Ok(inside) if !is_denied(inside) => Ok(real),
        _ => Err(FileContent::Denied),
    }
}

fn is_denied(relative: &Path) -> bool {
    // File systems of macOS and Windows open `.GIT` as `.git`.
    let names: Vec<String> = relative
        .components()
        .map(|part| part.as_os_str().to_string_lossy().to_lowercase())
        .collect();
    let environment = |name: &str| {
        (name == ".env" || name.starts_with(".env."))
            && !matches!(name, ".env.example" | ".env.sample" | ".env.template")
    };
    names
        .first()
        .is_some_and(|first| DENIED_TOP_LEVEL.contains(&first.as_str()))
        || names
            .iter()
            .any(|name| name == ".git" || name == "node_modules" || environment(name))
}

/// Which of `paths` Git ignores. A tracked file is never ignored.
fn ignored(root: &Path, paths: &[String]) -> Result<HashSet<String>, String> {
    if paths.is_empty() {
        return Ok(HashSet::new());
    }
    // `./` keeps a name that starts with `:` from being read as a pattern.
    let asked: String = paths.iter().map(|path| format!("./{path}\0")).collect();
    let output = gwt_core::process::run_git_logged_with_stdin(
        &["check-ignore", "-z", "--stdin"],
        Some(root),
        asked.as_bytes(),
    )
    .map_err(|error| format!("Git could not tell what it ignores: {error}"))?;
    // 0: some are ignored, 1: none is.
    if !matches!(output.status.code(), Some(0 | 1)) {
        return Err(format!(
            "Git could not tell what it ignores: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .split('\0')
        .filter_map(|path| path.strip_prefix("./"))
        .map(ToString::to_string)
        .collect())
}

fn is_bare(path: &Path) -> bool {
    gwt_git::Repository::open(path).is_ok_and(|repo| repo.is_bare())
}

fn canonical(path: &Path) -> PathBuf {
    dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn slashed(path: &Path) -> String {
    path.components()
        .map(|part| part.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests;
