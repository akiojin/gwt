//! Pure Git operations used by the SPEC-1934 US-6 migration: bare-ifying a
//! Normal Git repository, adding worktrees (clean / dirty), evacuating
//! uncommitted files for the dirty path, and restoring upstream + submodule
//! state after the move.
//!
//! Each function is intentionally narrow so tests in
//! `crates/gwt-git/tests/migration_test.rs` can target them in isolation.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use gwt_core::{migration::WorktreeMigration, process::hidden_command, GwtError, Result};

/// Build a `git` command for migration steps that write objects or refs into
/// the bare repository being assembled.
///
/// Auto maintenance is disabled because commands such as `git fetch` would
/// otherwise start `git maintenance run --auto --detach` in the background.
/// Its worktree-prune task deletes `worktrees/<id>` entries that have no
/// `gitdir` file, which is the state `git worktree add` leaves between
/// creating the entry and writing `locked`. Migration adds worktrees right
/// after these fetches, so the background prune raced it (Issue #7860).
/// `gc.auto=0` covers older Git that runs `git gc --auto` directly.
pub fn migration_git_command() -> std::process::Command {
    let mut command = hidden_command("git");
    command.args(["-c", "maintenance.auto=false", "-c", "gc.auto=0"]);
    command
}

/// Clone a Normal repository's `origin` URL into `<target>` as a bare repo
/// (FR-021). The full history is preserved so subsequent worktree adds resolve
/// every branch the original repository knew.
pub fn clone_bare_from_normal(origin_url: &str, target: &Path) -> Result<PathBuf> {
    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(GwtError::Io)?;
        }
    }
    let target_str = target
        .to_str()
        .ok_or_else(|| GwtError::Git(format!("invalid bare target path: {}", target.display())))?;

    let output = hidden_command("git")
        .args(["clone", "--bare", origin_url, target_str])
        .output()
        .map_err(|e| GwtError::Git(format!("git clone --bare: {e}")))?;

    if output.status.success() {
        Ok(target.to_path_buf())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        Err(GwtError::Git(format!("git clone --bare failed: {stderr}")))
    }
}

/// Bare-ify a project's local `.git/` directory in place when no usable
/// `origin` URL is available. The contents of `.git/` are copied into
/// `<target>` and `core.bare` is flipped to true (FR-021 fallback path).
pub fn bareify_local(project_root: &Path, target: &Path) -> Result<PathBuf> {
    let dot_git = project_root.join(".git");
    if !dot_git.is_dir() {
        return Err(GwtError::Git(format!(
            "bareify_local: {} is not a normal Git repository (no .git/ directory)",
            project_root.display()
        )));
    }

    if target.exists() {
        return Err(GwtError::Git(format!(
            "bareify_local: target {} already exists",
            target.display()
        )));
    }

    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(GwtError::Io)?;
        }
    }

    copy_dir_recursive(&dot_git, target).map_err(GwtError::Io)?;

    let target_str = target.to_str().ok_or_else(|| {
        GwtError::Git(format!(
            "bareify_local: invalid target path: {}",
            target.display()
        ))
    })?;

    let output = hidden_command("git")
        .args(["config", "--bool", "core.bare", "true"])
        .current_dir(target_str)
        .output()
        .map_err(|e| GwtError::Git(format!("git config core.bare: {e}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        return Err(GwtError::Git(format!(
            "bareify_local: git config core.bare failed: {stderr}"
        )));
    }

    Ok(target.to_path_buf())
}

/// Copy the contents of `<source_dot_git>/hooks/` into `<bare>/hooks/`,
/// preserving file mode on Unix. `git clone --bare` does not bring user hooks
/// across, so the migration must do it explicitly (FR-022).
pub fn copy_hooks_to_bare(source_dot_git: &Path, bare: &Path) -> Result<()> {
    let src_hooks = source_dot_git.join("hooks");
    if !src_hooks.is_dir() {
        return Ok(());
    }
    let dst_hooks = bare.join("hooks");
    fs::create_dir_all(&dst_hooks).map_err(GwtError::Io)?;

    for entry in fs::read_dir(&src_hooks).map_err(GwtError::Io)? {
        let entry = entry.map_err(GwtError::Io)?;
        let from = entry.path();
        let to = dst_hooks.join(entry.file_name());
        let metadata = fs::symlink_metadata(&from).map_err(GwtError::Io)?;
        let file_type = metadata.file_type();
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_file() {
            fs::copy(&from, &to).map_err(GwtError::Io)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = metadata.permissions().mode();
                let perms = std::fs::Permissions::from_mode(mode);
                fs::set_permissions(&to, perms).map_err(GwtError::Io)?;
            }
        }
    }
    Ok(())
}

const STASH_CARRY_REF_PREFIX: &str = "refs/gwt-migration/stash/";

/// Bring everything that exists only in the old `.git/` into the bare clone:
/// refs, stashes, local config, exclude and attribute rules, and LFS objects.
/// A clone of `origin` knows none of it, and the old directory is deleted once
/// the migration succeeds.
///
/// Both repositories are written. The caller restores the old one from its
/// backup when a later step fails.
pub fn carry_local_state_to_bare(dot_git: &Path, bare: &Path) -> Result<()> {
    let stashes = list_stashes(dot_git)?;
    // Only the newest stash is a ref; the others live in its reflog, which a
    // fetch does not transfer. Name them all for the duration of the fetch.
    for (index, stash) in stashes.iter().enumerate() {
        run_git_dir(
            dot_git,
            &[
                "update-ref",
                &format!("{STASH_CARRY_REF_PREFIX}{index}"),
                &stash.commit,
            ],
        )?;
    }
    let source = path_str(dot_git)?;
    run_git_dir(bare, &["fetch", source, "+refs/*:refs/*"])?;
    crate::integration_base::carry_choice(dot_git, bare)
        .map_err(|error| GwtError::Git(format!("carry the chosen base branch: {error}")))?;
    if !stashes.is_empty() {
        // Rebuild the stash list oldest first, as `git stash` itself grew it.
        run_git_dir(bare, &["update-ref", "-d", "refs/stash"])?;
        for stash in stashes.iter().rev() {
            let output = migration_git_command()
                .arg("--git-dir")
                .arg(bare)
                .args(["update-ref", "--create-reflog", "-m", &stash.message])
                .args(["refs/stash", &stash.commit])
                .env("GIT_COMMITTER_NAME", &stash.committer_name)
                .env("GIT_COMMITTER_EMAIL", &stash.committer_email)
                .env("GIT_COMMITTER_DATE", &stash.committer_date)
                .output()
                .map_err(|e| GwtError::Git(format!("git update-ref refs/stash: {e}")))?;
            require_success("git update-ref refs/stash", &output)?;
        }
        for index in 0..stashes.len() {
            run_git_dir(
                bare,
                &[
                    "update-ref",
                    "-d",
                    &format!("{STASH_CARRY_REF_PREFIX}{index}"),
                ],
            )?;
        }
    }
    carry_local_config(dot_git, bare)?;
    for name in ["exclude", "attributes"] {
        let from = dot_git.join("info").join(name);
        if from.is_file() {
            fs::create_dir_all(bare.join("info")).map_err(GwtError::Io)?;
            fs::copy(&from, bare.join("info").join(name)).map_err(GwtError::Io)?;
        }
    }
    let lfs = dot_git.join("lfs");
    if lfs.is_dir() {
        copy_dir_recursive(&lfs, &bare.join("lfs")).map_err(GwtError::Io)?;
    }
    Ok(())
}

struct StashEntry {
    commit: String,
    message: String,
    committer_name: String,
    committer_email: String,
    committer_date: String,
}

/// Every stash, newest first.
fn list_stashes(dot_git: &Path) -> Result<Vec<StashEntry>> {
    let exists = migration_git_command()
        .arg("--git-dir")
        .arg(dot_git)
        .args(["show-ref", "--verify", "--quiet", "refs/stash"])
        .output()
        .map_err(|e| GwtError::Git(format!("git show-ref refs/stash: {e}")))?;
    if !exists.status.success() {
        return Ok(Vec::new());
    }
    let listed = run_git_dir(
        dot_git,
        &[
            "log",
            "-g",
            "-z",
            "--format=%H%x1f%gs%x1f%cn%x1f%ce%x1f%cd",
            "--date=raw",
            "refs/stash",
            "--",
        ],
    )?;
    listed
        .split('\0')
        .filter(|record| !record.trim().is_empty())
        .map(|record| {
            let mut fields = record.trim_start().split('\u{1f}').map(str::to_string);
            let mut next = || {
                fields
                    .next()
                    .ok_or_else(|| GwtError::Git(format!("unreadable stash entry: {record:?}")))
            };
            Ok(StashEntry {
                commit: next()?,
                message: next()?,
                committer_name: next()?,
                committer_email: next()?,
                committer_date: next()?,
            })
        })
        .collect()
}

/// Settings that describe the repository's own shape, or that the clone and
/// the refspec normalization already set for the new one.
fn config_key_stays_with_repository(key: &str) -> bool {
    key.starts_with("extensions.")
        || matches!(
            key,
            "core.repositoryformatversion"
                | "core.bare"
                | "core.worktree"
                | "core.sparsecheckout"
                | "core.sparsecheckoutcone"
                | "index.sparse"
                | "remote.origin.url"
                | "remote.origin.fetch"
        )
}

fn carry_local_config(dot_git: &Path, bare: &Path) -> Result<()> {
    let source = dot_git.join("config");
    if !source.is_file() {
        return Ok(());
    }
    let listed = run_git_dir(
        dot_git,
        &["config", "--file", path_str(&source)?, "--list", "-z"],
    )?;
    let target = bare.join("config");
    let target = path_str(&target)?;
    let _config_write = crate::repository::lock_repository_config_write(bare)?;
    let mut replaced = std::collections::HashSet::new();
    for entry in listed.split('\0').filter(|entry| !entry.is_empty()) {
        // A key without `=` is a boolean that is on.
        let (key, value) = entry.split_once('\n').unwrap_or((entry, "true"));
        if config_key_stays_with_repository(key) {
            continue;
        }
        // The first value replaces what the clone wrote, the rest join it.
        let mode = if replaced.insert(key.to_string()) {
            "--replace-all"
        } else {
            "--add"
        };
        run_git_dir(bare, &["config", "--file", target, mode, key, value])?;
    }
    Ok(())
}

fn path_str(path: &Path) -> Result<&str> {
    path.to_str()
        .ok_or_else(|| GwtError::Git(format!("invalid repository path: {}", path.display())))
}

fn run_git_dir(git_dir: &Path, args: &[&str]) -> Result<String> {
    let output = migration_git_command()
        .arg("--git-dir")
        .arg(git_dir)
        .args(args)
        .output()
        .map_err(|e| GwtError::Git(format!("git {}: {e}", args[0])))?;
    require_success(&format!("git {}", args[0]), &output)?;
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn require_success(command: &str, output: &std::process::Output) -> Result<()> {
    if output.status.success() {
        return Ok(());
    }
    Err(GwtError::Git(format!(
        "{command} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    )))
}

/// Parse `git worktree list --porcelain` output into migration worktree
/// records. Detached worktrees are ignored because the migration layout is
/// branch-addressed.
pub fn parse_worktree_list_porcelain(stdout: &str, project_root: &Path) -> Vec<WorktreeMigration> {
    #[derive(Default)]
    struct Entry {
        path: Option<PathBuf>,
        branch: Option<String>,
        is_locked: bool,
    }

    fn flush(
        entries: &mut Vec<WorktreeMigration>,
        current: &mut Entry,
        project_root: &Path,
        canonical_project_root: Option<&Path>,
    ) {
        let Some(path) = current.path.take() else {
            *current = Entry::default();
            return;
        };
        let Some(branch) = current.branch.take() else {
            *current = Entry::default();
            return;
        };
        let canonical_path = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        let is_main_repo = canonical_project_root
            .map(|root| canonical_path == root)
            .unwrap_or_else(|| path == project_root);
        entries.push(WorktreeMigration {
            path,
            branch,
            is_main_repo,
            is_dirty: false,
            is_locked: current.is_locked,
        });
        *current = Entry::default();
    }

    let canonical_project_root = std::fs::canonicalize(project_root).ok();
    let mut entries = Vec::new();
    let mut current = Entry::default();

    for line in stdout.lines() {
        if let Some(rest) = line.strip_prefix("worktree ") {
            flush(
                &mut entries,
                &mut current,
                project_root,
                canonical_project_root.as_deref(),
            );
            current.path = Some(PathBuf::from(rest.trim()));
        } else if let Some(rest) = line.strip_prefix("branch ") {
            let branch = rest
                .trim()
                .strip_prefix("refs/heads/")
                .unwrap_or_else(|| rest.trim())
                .to_string();
            if !branch.is_empty() {
                current.branch = Some(branch);
            }
        } else if line.starts_with("locked") {
            current.is_locked = true;
        } else if line.is_empty() {
            flush(
                &mut entries,
                &mut current,
                project_root,
                canonical_project_root.as_deref(),
            );
        }
    }
    flush(
        &mut entries,
        &mut current,
        project_root,
        canonical_project_root.as_deref(),
    );

    entries
}

/// List branch-backed worktrees for a Normal repository and mark their current
/// dirty state.
pub fn list_worktrees(project_root: &Path) -> Result<Vec<WorktreeMigration>> {
    let output = hidden_command("git")
        .args(["worktree", "list", "--porcelain"])
        .current_dir(project_root)
        .output()
        .map_err(|e| GwtError::Git(format!("git worktree list: {e}")))?;
    if !output.status.success() {
        return Err(GwtError::Git(format!(
            "git worktree list failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut worktrees = parse_worktree_list_porcelain(&stdout, project_root);
    for worktree in &mut worktrees {
        worktree.is_dirty = worktree_dirty(&worktree.path).unwrap_or(false);
    }
    Ok(worktrees)
}

fn worktree_dirty(path: &Path) -> Result<bool> {
    let output = hidden_command("git")
        .args(["status", "--porcelain"])
        .current_dir(path)
        .output()
        .map_err(|e| GwtError::Git(format!("git status --porcelain: {e}")))?;
    if !output.status.success() {
        return Err(GwtError::Git(format!(
            "git status --porcelain failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    Ok(!String::from_utf8_lossy(&output.stdout).trim().is_empty())
}

/// File-system entries that must never be moved by the dirty-file
/// evacuation / restore pipeline. `.git` is the working tree's pointer (or the
/// bare repo itself) and the migration backup is the rollback safety net.
const EVACUATION_EXCLUSIONS: &[&str] = &[".git", ".gwt-migration-backup"];

/// Add a clean worktree at `<target>` for `<branch>` from the bare repo
/// (FR-024).
pub fn add_worktree_clean(bare: &Path, target: &Path, branch: &str) -> Result<()> {
    run_worktree_add(bare, target, branch, false)
}

/// Add a worktree without checkout, so callers can restore evacuated files
/// before running `git reset` (FR-023).
pub fn add_worktree_no_checkout(bare: &Path, target: &Path, branch: &str) -> Result<()> {
    run_worktree_add(bare, target, branch, true)
}

fn run_worktree_add(bare: &Path, target: &Path, branch: &str, no_checkout: bool) -> Result<()> {
    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(GwtError::Io)?;
        }
    }
    let target_str = target.to_str().ok_or_else(|| {
        GwtError::Git(format!(
            "invalid worktree target path: {}",
            target.display()
        ))
    })?;

    let mut args: Vec<&str> = vec!["worktree", "add"];
    if no_checkout {
        args.push("--no-checkout");
    }
    args.push(target_str);
    args.push(branch);

    let output = hidden_command("git")
        .args(&args)
        .current_dir(bare)
        .output()
        .map_err(|e| GwtError::Git(format!("git worktree add: {e}")))?;

    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(GwtError::Git(format!(
            "git worktree add {} failed: {stderr}",
            target.display()
        )))
    }
}

/// Move every top-level entry under `worktree` to `evacuation_root` (creating
/// it as needed). `.git` and the migration backup directory are kept in
/// place. Returns the evacuation root so callers can pass it back into
/// [`restore_evacuated_files`].
pub fn evacuate_dirty_files(worktree: &Path, evacuation_root: &Path) -> Result<PathBuf> {
    fs::create_dir_all(evacuation_root).map_err(GwtError::Io)?;
    for entry in fs::read_dir(worktree).map_err(GwtError::Io)? {
        let entry = entry.map_err(GwtError::Io)?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if EVACUATION_EXCLUSIONS.iter().any(|e| **e == *name_str) {
            continue;
        }
        let from = entry.path();
        let to = evacuation_root.join(&name);
        fs::rename(&from, &to).map_err(GwtError::Io)?;
    }
    Ok(evacuation_root.to_path_buf())
}

/// Restore previously-evacuated files into `new_worktree`. Existing entries
/// in the destination (e.g. a `.git` marker created by
/// `git worktree add --no-checkout`) are preserved.
pub fn restore_evacuated_files(evacuation_root: &Path, new_worktree: &Path) -> Result<()> {
    fs::create_dir_all(new_worktree).map_err(GwtError::Io)?;
    for entry in fs::read_dir(evacuation_root).map_err(GwtError::Io)? {
        let entry = entry.map_err(GwtError::Io)?;
        let name = entry.file_name();
        let from = entry.path();
        let to = new_worktree.join(&name);
        if to.exists() {
            // Don't clobber Git's bookkeeping (`.git`, `.gitignore` written by
            // worktree add) — caller can decide whether to replace instead.
            continue;
        }
        fs::rename(&from, &to).map_err(GwtError::Io)?;
    }
    Ok(())
}

/// Run `git submodule update --init --recursive` in `worktree`. Per FR-025
/// the call is best-effort: a repo without submodules exits cleanly, and any
/// real submodule failure is propagated as an error so the executor can log
/// a warning without aborting the migration.
pub fn init_submodules(worktree: &Path) -> Result<()> {
    let output = hidden_command("git")
        .args(["submodule", "update", "--init", "--recursive"])
        .current_dir(worktree)
        .output()
        .map_err(|e| GwtError::Git(format!("git submodule update: {e}")))?;
    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        Err(GwtError::Git(format!(
            "git submodule update failed: {stderr}"
        )))
    }
}

/// Wildcard `fetch` refspec used as the canonical form on `origin` after
/// migration. This matches what `git clone` (without `--single-branch`)
/// configures by default and lets Workspace Start Work / Launch Wizard sync
/// new `work/*` branches into `refs/remotes/origin/*` after pushing them.
pub const ORIGIN_WILDCARD_FETCH_REFSPEC: &str = "+refs/heads/*:refs/remotes/origin/*";

/// Normalize the `remote.origin.fetch` refspec to the wildcard form (SPEC-1934
/// FR-033, US-7). GitHub-UI `--single-branch` clones leave a refspec like
/// `+refs/heads/develop:refs/remotes/origin/develop`, which blocks subsequent
/// `git fetch origin --prune` from materializing newly pushed `work/*`
/// branches into `refs/remotes/origin/*`. Migration normalizes the refspec
/// and runs a follow-up prune-fetch so the local mirror is complete.
///
/// Returns the previous refspec value (`Some`) when a rewrite happened so the
/// caller can record it in the migration backup for rollback, or `None` when
/// the repository already had the canonical wildcard form (idempotent).
///
/// Several refspecs are a choice somebody made (`refs/pull/*` for example).
/// They all stay, and the wildcard joins them when it is missing.
pub fn normalize_fetch_refspec(repo: &Path) -> Result<Option<String>> {
    // First confirm an `origin` remote exists at all. `git clone --bare`
    // sets `remote.origin.url` but on some git versions omits
    // `remote.origin.fetch`, so we must distinguish "no origin" (skip) from
    // "origin without fetch refspec" (write the wildcard).
    let has_origin = hidden_command("git")
        .args(["config", "--get", "remote.origin.url"])
        .current_dir(repo)
        .output()
        .map_err(|e| {
            GwtError::Git(format!(
                "normalize_fetch_refspec: read remote.origin.url: {e}"
            ))
        })?
        .status
        .success();
    if !has_origin {
        return Ok(None);
    }

    let config_write = crate::repository::lock_repository_config_write(repo)?;
    let read = hidden_command("git")
        .args(["config", "--get-all", "remote.origin.fetch"])
        .current_dir(repo)
        .output()
        .map_err(|e| {
            GwtError::Git(format!(
                "normalize_fetch_refspec: read remote.origin.fetch: {e}"
            ))
        })?;

    let current = if read.status.success() {
        String::from_utf8_lossy(&read.stdout).trim().to_string()
    } else {
        // Origin exists but has no `fetch` refspec — treat as the same
        // "needs canonicalization" path the single-branch case takes.
        String::new()
    };
    let refspecs = current.lines().map(str::trim).collect::<Vec<_>>();
    if refspecs.contains(&ORIGIN_WILDCARD_FETCH_REFSPEC) {
        return Ok(None);
    }
    let keeps_existing = refspecs.len() > 1;
    // For rollback bookkeeping we report `None` when there was no prior
    // value (origin had no `fetch`) so the executor knows nothing must be
    // restored; we still proceed to write + fetch below.
    let previous = if current.is_empty() || keeps_existing {
        None
    } else {
        Some(current.clone())
    };

    let write = hidden_command("git")
        .arg("config")
        .args(keeps_existing.then_some("--add"))
        .args(["remote.origin.fetch", ORIGIN_WILDCARD_FETCH_REFSPEC])
        .current_dir(repo)
        .output()
        .map_err(|e| {
            GwtError::Git(format!(
                "normalize_fetch_refspec: write remote.origin.fetch: {e}"
            ))
        })?;
    if !write.status.success() {
        let stderr = String::from_utf8_lossy(&write.stderr).to_string();
        return Err(GwtError::Git(format!(
            "normalize_fetch_refspec: write failed: {stderr}"
        )));
    }
    drop(config_write);

    let fetch = migration_git_command()
        .args(["fetch", "origin", "--prune"])
        .current_dir(repo)
        .output()
        .map_err(|e| {
            GwtError::Git(format!(
                "normalize_fetch_refspec: fetch origin --prune: {e}"
            ))
        })?;
    if !fetch.status.success() {
        let stderr = String::from_utf8_lossy(&fetch.stderr).to_string();
        return Err(GwtError::Git(format!(
            "normalize_fetch_refspec: fetch failed: {stderr}"
        )));
    }

    Ok(previous)
}

/// Set upstream tracking for `<branch>` to `origin/<branch>` in `worktree`.
/// FR-026 requires this to succeed silently when `origin/<branch>` is missing
/// (e.g. local-only branches), so we treat any non-zero git exit as a no-op.
pub fn set_upstream(worktree: &Path, branch: &str) -> Result<()> {
    let upstream = format!("origin/{branch}");
    // Preserve the existing no-op for non-repository Git failures.
    let _config_write = if gwt_core::repo_hash::resolve_repository_common_dir(worktree).is_some() {
        Some(crate::repository::lock_repository_config_write(worktree)?)
    } else {
        None
    };
    let output = hidden_command("git")
        .args(["branch", "--set-upstream-to", &upstream, branch])
        .current_dir(worktree)
        .output()
        .map_err(|e| GwtError::Git(format!("git branch --set-upstream-to: {e}")))?;
    if output.status.success() {
        Ok(())
    } else {
        // Missing upstream is expected for fresh / local-only branches.
        // Non-zero exits are absorbed here so the migration does not abort.
        Ok(())
    }
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> io::Result<()> {
    let entries = fs::read_dir(src)?;
    fs::create_dir_all(dst)?;
    copy_dir_entries(entries, dst)
}

fn copy_dir_entries<I>(entries: I, dst: &Path) -> io::Result<()>
where
    I: IntoIterator<Item = io::Result<fs::DirEntry>>,
{
    for entry in entries {
        let entry = entry?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        match copy_entry(&from, &to) {
            Ok(()) => {}
            // The source is a live `.git/`, so a child yielded by `read_dir`
            // can be gone before it is stat-ed, descended into, or read. Only
            // the child is skipped; a missing source root stays fatal because
            // `read_dir` on it runs before this loop.
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn copy_entry(from: &Path, to: &Path) -> io::Result<()> {
    let file_type = fs::symlink_metadata(from)?.file_type();
    if file_type.is_symlink() {
        // Symlinks inside `.git/` (e.g. submodule worktree pointers) are
        // intentionally skipped: bare layout does not preserve worktree
        // markers and re-creating links can foot-gun across hosts.
        return Ok(());
    }
    if file_type.is_dir() {
        copy_dir_recursive(from, to)
    } else if file_type.is_file() {
        fs::copy(from, to).map(|_| ())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{copy_dir_entries, copy_dir_recursive};
    use std::fs;
    use std::io;

    #[test]
    fn copy_dir_entries_skips_child_removed_after_enumeration() {
        let source_root = tempfile::tempdir().expect("source tempdir");
        let destination_root = tempfile::tempdir().expect("destination tempdir");
        let vanished_source = source_root.path().join("vanishing.lock");
        let stable_source = source_root.path().join("config");
        fs::write(&vanished_source, "transient").expect("write transient entry");
        fs::write(&stable_source, "stable").expect("write stable entry");

        let entries = fs::read_dir(source_root.path())
            .expect("enumerate source")
            .collect::<Vec<_>>();
        fs::remove_file(&vanished_source).expect("remove entry after enumeration");

        copy_dir_entries(entries, destination_root.path())
            .expect("an enumerated child may disappear before metadata is read");
        assert!(
            !destination_root.path().join("vanishing.lock").exists(),
            "a vanished transient entry must not create a destination"
        );
        assert_eq!(
            fs::read_to_string(destination_root.path().join("config"))
                .expect("read copied stable entry"),
            "stable",
            "copying must continue after the vanished entry"
        );
    }

    #[test]
    fn copy_dir_entries_skips_directory_removed_after_enumeration() {
        // The same race applies to directories: `read_dir` yields
        // `.git/objects/<shard>` and the shard is gone before it is descended
        // into. Skipping the child must not abort the whole copy.
        let source_root = tempfile::tempdir().expect("source tempdir");
        let destination_root = tempfile::tempdir().expect("destination tempdir");
        let vanished_source = source_root.path().join("tmp_objdir");
        fs::create_dir(&vanished_source).expect("create transient directory");
        fs::write(vanished_source.join("payload"), "transient").expect("write transient child");
        fs::create_dir(source_root.path().join("refs")).expect("create stable directory");
        fs::write(source_root.path().join("refs").join("HEAD"), "ref").expect("write stable child");

        let entries = fs::read_dir(source_root.path())
            .expect("enumerate source")
            .collect::<Vec<_>>();
        fs::remove_dir_all(&vanished_source).expect("remove directory after enumeration");

        copy_dir_entries(entries, destination_root.path())
            .expect("an enumerated directory may disappear before it is descended into");
        assert!(
            !destination_root.path().join("tmp_objdir").exists(),
            "a vanished transient directory must not create a destination"
        );
        assert_eq!(
            fs::read_to_string(destination_root.path().join("refs").join("HEAD"))
                .expect("read copied stable child"),
            "ref",
            "copying must continue after the vanished directory"
        );
    }

    #[test]
    fn copy_dir_recursive_propagates_not_found_for_missing_root() {
        let root = tempfile::tempdir().expect("tempdir");

        let error = copy_dir_recursive(&root.path().join("missing"), &root.path().join("copy"))
            .expect_err("a missing source root must remain an error");

        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }
}
