//! Removing one finished worktree without losing anything (Issue #5767).
//!
//! `worktree.remove_merged` and the removal that follows a completed task go
//! through [`remove`], so both keep a worktree for the same reasons. Whatever
//! cannot be proven to be disposable keeps the worktree. The agent's own
//! records (`tasks/`, `.gwt/`) are copied out before the worktree goes.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

use serde::Serialize;

use crate::cli::worktree_gc;

/// Records beyond this are not copied; the worktree is kept instead.
const ARCHIVE_MAX_BYTES: u64 = 20 * 1024 * 1024;
const ARCHIVE_MAX_FILES: usize = 5000;
/// Under the project data directory: one directory per removed worktree.
pub(crate) const ARCHIVE_DIR_NAME: &str = "worktree-archive";
const ARCHIVE_MANIFEST: &str = "worktree.json";

/// One `work/*` worktree judged for removal.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Target<'a> {
    pub project_root: &'a Path,
    pub git_root: &'a Path,
    /// Canonical path.
    pub root: &'a Path,
    /// The path `git worktree list` reports.
    pub listed_path: &'a Path,
    pub branch: &'a str,
    pub base: &'a str,
    /// Delete what Git leaves in the folder of a worktree that passed every
    /// condition. It never relaxes a condition.
    pub force_filesystem_delete: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// Gone; the copy of its local records, when it had any.
    Removed {
        archive: Option<PathBuf>,
    },
    Kept(String),
    Failed(String),
}

#[derive(Serialize)]
struct ArchiveManifest<'a> {
    worktree: &'a Path,
    branch: &'a str,
    head: &'a str,
    files: &'a BTreeSet<PathBuf>,
}

/// Why the settings or the content of `root` keep it, or the local records (relative paths)
/// a removal copies out first. Reads only.
pub(crate) fn judge_content(target: &Target<'_>) -> Result<BTreeSet<PathBuf>, String> {
    super::settings_let_go_of(target.branch)?;
    let root = target.root;
    let unknown = |error: String| format!("worktree state unknown: {error}");
    let worktrees = gwt_git::WorktreeManager::new(target.git_root)
        .list()
        .map_err(|error| unknown(error.to_string()))?;
    for info in &worktrees {
        let path = dunce::canonicalize(&info.path).unwrap_or_else(|_| info.path.clone());
        if path == root {
            if info.locked {
                return Err("locked by git worktree lock".to_string());
            }
        } else if path.starts_with(root) {
            return Err(format!("contains another worktree: {}", path.display()));
        }
    }
    if std::env::current_dir().is_ok_and(|cwd| cwd.starts_with(root)) {
        return Err("current directory of this process".to_string());
    }
    if root.join(".gitmodules").exists() {
        let submodules =
            worktree_gc::git_stdout(root, &["submodule", "status"]).map_err(unknown)?;
        if submodules
            .lines()
            .any(|line| !line.is_empty() && !line.starts_with('-'))
        {
            return Err("initialized submodule: its own commits are not checked".to_string());
        }
    }
    // Lower case: assume-unchanged, `S`: skip-worktree. `git status` hides
    // edits to both.
    let hidden = worktree_gc::git_stdout(root, &["ls-files", "-v"]).map_err(unknown)?;
    if let Some(path) = hidden.lines().find_map(|line| {
        let (tag, path) = line.split_once(' ')?;
        let hidden = tag.starts_with(|c: char| c.is_ascii_lowercase())
            || (tag == "S" && root.join(path).exists());
        hidden.then_some(path)
    }) {
        return Err(format!("git ignores changes to a tracked file: {path}"));
    }
    if let Some(session_id) = saved_window_session(target.project_root, root)? {
        return Err(format!("a window is still open for it: {session_id}"));
    }
    let records = judge_local_files(root)?;
    if let Some(reason) = undelivered_work_history(target)? {
        return Err(reason);
    }
    let reviewed = crate::managed_assets::reviewed_codex_hooks_in_worktree(root)
        .map_err(|error| format!("Codex hook reviews unknown: {error}"))?;
    if !reviewed.is_empty() {
        return Err(format!(
            "holds a Codex hook review: {}",
            summarize(&reviewed)
        ));
    }
    Ok(records)
}

/// The Work events only this worktree holds. The history is derived from the
/// stores that exist, so the next full rebuild would lose them; a copy in the
/// archive is not read. The event `pr.create` leaves uncommitted is the one
/// exception, as it is for the settlement of the task itself.
fn undelivered_work_history(target: &Target<'_>) -> Result<Option<String>, String> {
    use crate::cli::verification_record;

    let mut only_here: Vec<String> = verification_record::work_event_dirty_paths(target.root)
        .map_err(|()| "Work history state unknown".to_string())?
        .into_iter()
        .map(|dirty| dirty.path)
        .collect();
    // HEAD is merged, but the base may have dropped or rewritten events since.
    let dropped = worktree_gc::git_stdout(
        target.root,
        &[
            "diff",
            "--numstat",
            "--no-renames",
            "HEAD",
            &format!("refs/remotes/origin/{}", target.base),
            "--",
            verification_record::WORK_EVENT_LOG_RELATIVE,
            verification_record::WORK_EVENT_STORE_RELATIVE,
        ],
    )
    .map_err(|error| format!("Work history state unknown: {error}"))?;
    only_here.extend(dropped.lines().filter_map(|line| {
        let mut fields = line.splitn(3, '\t').skip(1);
        let (deleted, path) = (fields.next()?, fields.next()?);
        (deleted != "0").then(|| path.to_string())
    }));
    Ok((!only_here.is_empty())
        .then(|| format!("Work history only here: {}", summarize(&only_here))))
}

/// The Session of a saved window that works in `root`. The window may have no
/// process at the moment: a restarted gwt restores its windows one by one.
fn saved_window_session(project_root: &Path, root: &Path) -> Result<Option<String>, String> {
    let mut found = None;
    look_at_saved_windows(project_root, |worktree, session_id| {
        let here = worktree == root;
        if here {
            found = Some(session_id);
        }
        !here
    })?;
    Ok(found)
}

/// Every worktree a saved window of the project works in.
pub(crate) fn saved_window_worktrees(project_root: &Path) -> Result<BTreeSet<PathBuf>, String> {
    let mut worktrees = BTreeSet::new();
    look_at_saved_windows(project_root, |worktree, _| {
        worktrees.insert(worktree);
        true
    })?;
    Ok(worktrees)
}

/// Hands `look` the worktree and the Session of each saved window until it
/// answers `false`.
fn look_at_saved_windows(
    project_root: &Path,
    mut look: impl FnMut(PathBuf, String) -> bool,
) -> Result<(), String> {
    let saved = crate::load_workspace_state(&crate::workspace_state_path(project_root))
        .map_err(|error| format!("open windows unknown: {error}"))?;
    let sessions_dir = gwt_core::paths::gwt_sessions_dir();
    for session_id in saved.windows.into_iter().filter_map(|row| row.session_id) {
        let path = sessions_dir.join(format!("{session_id}.toml"));
        if !path.exists() {
            continue;
        }
        let session = gwt_agent::Session::load_and_migrate(&path)
            .map_err(|error| format!("open windows unknown: {session_id}: {error}"))?;
        let worktree = dunce::canonicalize(&session.worktree_path)
            .unwrap_or_else(|_| session.worktree_path.clone());
        if !look(worktree, session_id) {
            break;
        }
    }
    Ok(())
}

/// The changed and new files of `root` that were never committed. What git
/// ignores, and what gwt writes itself, is none.
pub(super) fn undelivered_files(root: &Path) -> Result<Option<String>, String> {
    let status = worktree_gc::git_stdout(
        root,
        &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
    )?;
    let mut found = Vec::new();
    let mut fields = status.split('\0').filter(|field| !field.is_empty());
    while let Some(field) = fields.next() {
        let (Some(code), Some(path)) = (field.get(..2), field.get(3..)) else {
            return Err("unreadable git status".to_string());
        };
        if code.starts_with(['R', 'C']) {
            // The next field is the path the entry was renamed from.
            fields.next();
        }
        if code == "??" {
            classify(
                root,
                Path::new(path),
                false,
                &mut BTreeSet::new(),
                &mut found,
            )?;
        } else {
            found.push(path.to_string());
        }
    }
    Ok((!found.is_empty()).then(|| format!("uncommitted changes: {}", summarize(&found))))
}

fn judge_local_files(root: &Path) -> Result<BTreeSet<PathBuf>, String> {
    let status = worktree_gc::git_stdout(
        root,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--ignored=matching",
            "--untracked-files=all",
        ],
    )
    .map_err(|error| format!("worktree state unknown: {error}"))?;
    let mut changed = Vec::new();
    let mut unrecognized = Vec::new();
    let mut records = BTreeSet::new();
    let mut fields = status.split('\0').filter(|field| !field.is_empty());
    while let Some(field) = fields.next() {
        let (Some(code), Some(path)) = (field.get(..2), field.get(3..)) else {
            return Err("worktree state unknown: unreadable git status".to_string());
        };
        if code.starts_with(['R', 'C']) {
            // The next field is the path the entry was renamed from.
            fields.next();
        }
        let ignored = code == "!!";
        if !ignored && code != "??" {
            changed.push(path.to_string());
            continue;
        }
        classify(
            root,
            Path::new(path),
            ignored,
            &mut records,
            if ignored {
                &mut unrecognized
            } else {
                &mut changed
            },
        )?;
    }
    if !changed.is_empty() {
        return Err(format!("uncommitted changes: {}", summarize(&changed)));
    }
    if !unrecognized.is_empty() {
        return Err(format!(
            "unrecognized local files: {}",
            summarize(&unrecognized)
        ));
    }
    archive_fits(root, &records).map_err(|error| format!("local records not copied: {error}"))?;
    Ok(records)
}

/// Sort one untracked or ignored entry: disposable entries are dropped, local
/// records are added to `records`, everything else to `keeps`.
fn classify(
    root: &Path,
    path: &Path,
    ignored: bool,
    records: &mut BTreeSet<PathBuf>,
    keeps: &mut Vec<String>,
) -> Result<(), String> {
    let Some(parts) = path
        .components()
        .map(|part| match part {
            Component::Normal(name) => name.to_str(),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()
        .filter(|parts| !parts.is_empty())
    else {
        keeps.push(path.display().to_string());
        return Ok(());
    };
    let name = parts[parts.len() - 1];
    let full = root.join(path);
    let metadata = std::fs::symlink_metadata(&full)
        .map_err(|error| format!("worktree state unknown: {}: {error}", path.display()))?;
    let relative = parts.join("/");
    // Rebuilt from what is committed, or written by the OS or by gwt itself.
    let regenerated = ignored
        && (matches!(name, ".DS_Store" | "Thumbs.db")
            || name.ends_with(".pyc")
            || (metadata.is_dir()
                && (matches!(name, "node_modules" | "__pycache__") || is_cargo_target(&full))));
    let managed = gwt_skills::is_gwt_managed_skill_or_command_path(Path::new(&relative))
        || crate::managed_assets::managed_hook_config_is_disposable(root, &relative)
        || (parts[0] == ".gwt"
            && parts
                .get(1)
                .is_some_and(|dir| *dir == "index" || dir.starts_with("index.crashed-")))
        || (ignored && gwt_skills::git_hooks::is_generated_git_hook_file(root, &full));
    if regenerated || managed {
        return Ok(());
    }
    if metadata.is_dir() {
        // Git reports a wholly ignored directory as one entry. Look inside
        // the ones gwt or its agents write to; any other is somebody's data.
        if !matches!(
            parts[0],
            ".gwt" | "tasks" | ".claude" | ".codex" | ".gemini"
        ) || full.join(".git").exists()
        {
            keeps.push(format!("{relative}/"));
            return Ok(());
        }
        let entries = std::fs::read_dir(&full)
            .and_then(|entries| entries.collect::<std::io::Result<Vec<_>>>())
            .map_err(|error| format!("worktree state unknown: {relative}: {error}"))?;
        for entry in entries {
            classify(root, &path.join(entry.file_name()), ignored, records, keeps)?;
        }
        return Ok(());
    }
    let record = metadata.is_file()
        && match parts[0] {
            // Untracked but not ignored: meant to be committed.
            "tasks" => ignored,
            // The homes of agents that keep their own state are not records.
            ".gwt" => !matches!(
                parts.get(1).copied(),
                Some("hermes" | "openclaw" | "opencode" | "mobile")
            ),
            _ => false,
        };
    if record {
        records.insert(PathBuf::from(relative));
    } else {
        keeps.push(relative);
    }
    Ok(())
}

/// What Cargo puts at the top of its build directory.
pub(crate) const CARGO_MARKS: [&str; 2] = ["CACHEDIR.TAG", ".rustc_info.json"];

/// A Cargo build directory: named by convention and marked by Cargo.
pub(crate) fn is_cargo_target(dir: &Path) -> bool {
    dir.file_name().is_some_and(|name| name == "target")
        && CARGO_MARKS.iter().any(|mark| dir.join(mark).is_file())
}

fn summarize(names: &[String]) -> String {
    const SHOWN: usize = 3;
    let shown = names
        .iter()
        .take(SHOWN)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    match names.len().saturating_sub(SHOWN) {
        0 => shown,
        more => format!("{shown} (+{more} more)"),
    }
}

/// A worktree that passed every condition.
struct Judged {
    /// The commit that was found in the base.
    tip: String,
    /// The local records a removal copies out first.
    records: BTreeSet<PathBuf>,
}

/// Why `target` stays, or the local records its removal would copy. Reads
/// only: a caller that removes goes through [`remove`].
pub(crate) fn check(
    target: &Target<'_>,
    still_completed: &dyn Fn() -> Result<(), String>,
) -> Result<BTreeSet<PathBuf>, String> {
    judge(target, still_completed).map(|judged| judged.records)
}

fn judge(
    target: &Target<'_>,
    still_completed: &dyn Fn() -> Result<(), String>,
) -> Result<Judged, String> {
    still_completed()?;
    if let Some(reason) = worktree_gc::live_use(target.root)? {
        return Err(reason);
    }
    let tip = worktree_gc::git_stdout(target.root, &["rev-parse", "--verify", "HEAD"])
        .map_err(|error| format!("merge state unknown: {error}"))?
        .trim()
        .to_string();
    match worktree_gc::commit_is_merged_into(target.git_root, &tip, target.base) {
        Ok(true) => judge_content(target).map(|records| Judged { tip, records }),
        Ok(false) => Err(format!("not merged into origin/{}", target.base)),
        Err(error) => Err(format!("merge state unknown: {error}")),
    }
}

/// Remove `target` and its merged local branch, or say why it stays.
///
/// Everything is judged again here, under the lock a launch takes to pick or
/// create the worktree of this branch: whatever the caller saw earlier cannot
/// authorize the removal. `still_completed` is the caller's own condition.
pub(crate) fn remove(
    target: &Target<'_>,
    still_completed: &dyn Fn() -> Result<(), String>,
) -> Outcome {
    let main_root = gwt_git::worktree::main_worktree_root(target.git_root)
        .unwrap_or_else(|_| target.git_root.to_path_buf());
    crate::launch_runtime::with_launch_worktree_materialization_lock(
        &main_root,
        target.branch,
        || Ok(remove_locked(target, still_completed)),
    )
    .unwrap_or_else(Outcome::Kept)
}

fn remove_locked(target: &Target<'_>, still_completed: &dyn Fn() -> Result<(), String>) -> Outcome {
    let build_artifacts = target.root.join(worktree_gc::BUILD_ARTIFACT_DIR);
    let _artifacts_guard = if build_artifacts.is_dir() {
        match worktree_gc::try_lock_gc_build_artifacts(&build_artifacts) {
            Ok(worktree_gc::GcArtifactAccess::Available(guard)) => Some(guard),
            Ok(worktree_gc::GcArtifactAccess::Busy(reason)) => return Outcome::Kept(reason),
            Err(error) => {
                return Outcome::Kept(format!("build artifact coordination unavailable: {error}"))
            }
        }
    } else {
        None
    };
    // Held until the worktree is gone. A launch that waits for it then sees
    // that, and creates its worktree anew.
    let _launches_excluded =
        match crate::launch_runtime::exclude_launches_from_worktree(target.root) {
            Ok(Some(guard)) => guard,
            Ok(None) => return Outcome::Kept("an agent is being started in it".to_string()),
            Err(error) => return Outcome::Kept(format!("launch state unknown: {error}")),
        };
    let Judged { tip, records } = match judge(target, still_completed) {
        Ok(judged) => judged,
        Err(reason) => return Outcome::Kept(reason),
    };
    #[cfg(test)]
    after_judging::run();
    let archive = match archive_records(target, &tip, &records) {
        Ok(archive) => archive,
        Err(error) => return Outcome::Kept(format!("local records not copied: {error}")),
    };

    // The Work ingest folded this worktree's events. Record that the removal
    // is ours, or the vanished group costs a full rebuild of the history.
    let intake_state = gwt_core::paths::gwt_workspace_work_events_intake_state_path_for_repo_path(
        target.project_root,
    );
    let row = gwt_core::work_events_intake::RetiredWorktreeSource::whole_worktree(target.root);
    if let Err(error) = gwt_core::work_events_intake::retire_worktree_source(&intake_state, &row) {
        discard_archive(archive.as_deref());
        return Outcome::Kept(format!("Work history not told of the removal: {error}"));
    }
    let manager = gwt_git::WorktreeManager::new(target.git_root);
    let removed = crate::managed_assets::cleanup_worktree_with_codex_project_trust(
        target.listed_path,
        || {
            manager
                .cleanup_branch_at_path_with_force_filesystem_delete(
                    target.branch,
                    Some(&tip),
                    target.listed_path,
                    target.force_filesystem_delete,
                )
                .map_err(|error| std::io::Error::other(error.to_string()))
        },
    );
    match removed {
        Ok(_) => Outcome::Removed { archive },
        Err(error) => {
            // A removal that failed half way keeps the copy and, once the
            // directory is gone, the row.
            if target.root.exists() {
                let _ = gwt_core::work_events_intake::forget_retired_worktree_sources(
                    &intake_state,
                    &std::collections::HashSet::from([row]),
                );
            }
            Outcome::Failed(error.to_string())
        }
    }
}

fn discard_archive(archive: Option<&Path>) {
    if let Some(archive) = archive {
        let _ = std::fs::remove_dir_all(archive);
    }
}

/// Whether a removal can copy `records` out. Judged before it is offered, so
/// that nobody approves a removal that cannot happen.
fn archive_fits(root: &Path, records: &BTreeSet<PathBuf>) -> std::io::Result<()> {
    if records.len() > ARCHIVE_MAX_FILES {
        return Err(std::io::Error::other(format!("{} files", records.len())));
    }
    let mut bytes = 0;
    for record in records {
        bytes += std::fs::symlink_metadata(root.join(record))?.len();
    }
    if bytes > ARCHIVE_MAX_BYTES {
        return Err(std::io::Error::other(format!("{bytes} bytes")));
    }
    Ok(())
}

/// Copy `records` under the project data directory and read every copy back.
fn archive_records(
    target: &Target<'_>,
    tip: &str,
    records: &BTreeSet<PathBuf>,
) -> std::io::Result<Option<PathBuf>> {
    if records.is_empty() {
        return Ok(None);
    }
    archive_fits(target.root, records)?;
    let parent =
        gwt_core::paths::gwt_project_dir_for_repo_path(target.project_root).join(ARCHIVE_DIR_NAME);
    std::fs::create_dir_all(&parent)?;
    let archive = tempfile::Builder::new()
        .prefix(&format!("{}-", target.branch.replace(['/', '\\'], "-")))
        .tempdir_in(&parent)?;
    for record in records {
        let copy = archive.path().join(record);
        if let Some(dir) = copy.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let original = std::fs::read(target.root.join(record))?;
        // Windows only flushes a file through a handle that may write to it.
        let mut file = std::fs::File::create(&copy)?;
        std::io::Write::write_all(&mut file, &original)?;
        file.sync_all()?;
        drop(file);
        if std::fs::read(&copy)? != original {
            return Err(std::io::Error::other(format!(
                "copy differs: {}",
                record.display()
            )));
        }
    }
    let manifest = ArchiveManifest {
        worktree: target.root,
        branch: target.branch,
        head: tip,
        files: records,
    };
    std::fs::write(
        archive.path().join(ARCHIVE_MANIFEST),
        serde_json::to_vec_pretty(&manifest).map_err(std::io::Error::other)?,
    )?;
    Ok(Some(archive.keep()))
}

/// Causal test boundary: what another program does in the worktree after it
/// was judged and before it goes.
#[cfg(test)]
pub(crate) mod after_judging {
    use std::cell::RefCell;

    type Action = Box<dyn FnOnce()>;
    thread_local! {
        static ACTION: RefCell<Option<Action>> = const { RefCell::new(None) };
    }

    pub(crate) fn once(action: impl FnOnce() + 'static) {
        ACTION.with(|slot| *slot.borrow_mut() = Some(Box::new(action)));
    }

    pub(super) fn run() {
        if let Some(action) = ACTION.with(|slot| slot.borrow_mut().take()) {
            action();
        }
    }
}
