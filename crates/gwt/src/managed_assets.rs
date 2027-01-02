use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fs, io,
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use crate::cli::gwtd_resolver::default_installed_candidates;
use crate::native_app::{GUI_FRONT_DOOR_BINARY_NAME, INTERNAL_DAEMON_BINARY_NAME};
use gwt_agent::AgentId;
use gwt_skills::overall_pm_guidance::generate_overall_pm_guidance;
use gwt_skills::pm_guidance::generate_pm_guidance_for;
use gwt_skills::{
    generate_codex_hooks_for_mode, generate_coordination_guidance_for, generate_hermes_hooks,
    generate_openclaw_hooks, generate_opencode_hooks, generate_settings_local, update_git_exclude,
    update_git_exclude_for_targets, CodexHookDiscoveryMode, ManagedAssetTarget,
};

/// Which `.codex/hooks.json` copies a non-launch (re-)materialization owns.
///
/// #3474: the self-heal writer ran with [`CodexHookDiscoveryMode::WorkspaceHome`],
/// which for a linked worktree resolves to the repo-root copy, while the health
/// auditor only ever read the worktree-local copy. A stale worktree-local file
/// was therefore reported forever and rewritten never. Outside a launch, gwt
/// does not know which Codex version will open the worktree, so it owns BOTH
/// discovery locations — the auditor reads the same set (see
/// [`managed_codex_hook_paths`]). Only the launch path narrows this, from the
/// Codex version it is actually about to run.
pub const MANAGED_CODEX_HOOK_DISCOVERY_MODE: CodexHookDiscoveryMode = CodexHookDiscoveryMode::Both;

/// The lock file that serializes managed-asset materialization for `worktree`.
///
/// Issue #4283: this used to be keyed on the repository's main worktree root,
/// so a single exclusive lock covered every worktree of the repository. Almost
/// everything a materialization writes is worktree-local, yet every pane
/// launch and every SessionStart self-heal held that one lock for the whole ~350 ms of work. The
/// fleet serialized on it — `phase:pane.create.managed_assets` measured a p50
/// of 34,001 ms against a 330–660 ms uncontended cost. Keying on the worktree
/// leaves only the genuinely shared writes serialized, under
/// [`shared_repo_asset_lock_path`].
pub fn managed_asset_lock_path(worktree: &Path) -> PathBuf {
    let identity = gwt_core::repo_hash::compute_path_hash(&canonical_lock_identity(worktree));
    managed_asset_lock_dir().join(format!("{identity}.lock"))
}

/// The lock file that serializes the managed-asset writes shared by every
/// worktree of one repository.
///
/// Two writes leave the worktree: `.git/info/exclude`, which `git rev-parse
/// --git-path` resolves into the common directory, and the workspace-home
/// `.codex/hooks.json`, which for a linked worktree resolves to the main
/// checkout's copy. Both are single small files, so holding this lock costs a
/// fraction of a full materialization. Keep the lock in Git's common directory
/// so writers with different HOME values still exclude each other (#5270).
pub fn shared_repo_asset_lock_path(worktree: &Path) -> PathBuf {
    gwt_core::repo_hash::repository_common_dir(worktree)
        .unwrap_or_else(|| canonical_lock_identity(worktree))
        .join("gwt-managed-assets.lock")
}

fn canonical_lock_identity(worktree: &Path) -> PathBuf {
    dunce::canonicalize(worktree).unwrap_or_else(|_| worktree.to_path_buf())
}

fn managed_asset_lock_dir() -> PathBuf {
    gwt_core::paths::gwt_home().join("locks/managed-assets")
}

/// Shell preparation shares the target lock with agent launches, without
/// distributing provider assets or registering trust.
pub(crate) fn prepare_shell_git_hooks(
    worktree: &Path,
    current: impl FnOnce() -> bool,
) -> io::Result<()> {
    with_managed_asset_lock(worktree, || {
        if !current() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "shell launch cancelled before Git hook preparation",
            ));
        }
        gwt_skills::materialize_managed_git_hooks(worktree).map(|_| ())
    })
}

fn with_managed_asset_lock<T>(
    worktree: &Path,
    operation: impl FnOnce() -> io::Result<T>,
) -> io::Result<T> {
    with_lock_at(&managed_asset_lock_path(worktree), operation)
}

/// Run `operation` under the repository-wide asset lock.
///
/// Only ever taken from inside [`with_managed_asset_lock`], never the other way
/// round, so the two locks cannot deadlock against each other.
fn with_shared_repo_asset_lock<T>(
    worktree: &Path,
    operation: impl FnOnce() -> io::Result<T>,
) -> io::Result<T> {
    with_lock_at(&shared_repo_asset_lock_path(worktree), operation)
}

thread_local! {
    /// How long the locks taken by the materialization running on this thread
    /// have waited. Issue #4283 AC-5: the launch route reports this as
    /// `phase:pane.create.asset_lock_wait`, a split of the `managed_assets`
    /// phase rather than a sibling of it, so a future regression says whether
    /// materialization got slower or merely queued.
    static ASSET_LOCK_WAIT: Cell<Duration> = const { Cell::new(Duration::ZERO) };
}

fn take_asset_lock_wait() -> Duration {
    ASSET_LOCK_WAIT.with(|waited| waited.replace(Duration::ZERO))
}

fn with_lock_at<T>(path: &Path, operation: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let started = Instant::now();
    // Issue #4686 AC-2: take the named lock rather than a bare exclusive lock,
    // so a deadline expiry names the pid, operation, and acquisition time of
    // the holder. The bare path reports only "operation deadline expired during
    // file lock", which cannot distinguish a genuinely busy peer from a stale
    // lock file and leaves the caller nothing to act on.
    let lock = gwt_core::operation_deadline::NamedFileLock::acquire(path, "managed_assets")?;
    let waited = started.elapsed();
    ASSET_LOCK_WAIT.with(|total| total.set(total.get().saturating_add(waited)));
    let result = operation();
    drop(lock);
    result
}

/// Every `.codex/hooks.json` gwt owns for `worktree`: the worktree-local copy
/// (read by Codex before 0.131.0-alpha.21) and the workspace-home copy (read by
/// newer Codex). Deduplicated when both resolve to the same file.
pub fn managed_codex_hook_paths(worktree: &Path) -> Vec<PathBuf> {
    let runtime = crate::pm_registry::pm_runtime_dir_for_pm_worktree(worktree);
    let root = runtime.as_deref().unwrap_or(worktree);
    gwt_skills::codex_hooks_paths_for_codex_discovery(root, MANAGED_CODEX_HOOK_DISCOVERY_MODE)
}

/// Resolve the only Host Codex config whose project trust lifecycle gwt can
/// own without durable per-launch provenance.
///
/// A process-level absolute `CODEX_HOME` is stable across worktrees. When it
/// is absent, Codex uses the OS user home. Relative or profile-only homes are
/// deliberately unsupported because their launch-time path cannot be
/// recovered exactly by every later cleanup route.
pub fn process_stable_codex_config_path_with(
    process_codex_home: Option<&OsStr>,
    os_user_home: Option<&Path>,
) -> Option<PathBuf> {
    let codex_home = match process_codex_home.filter(|value| !value.is_empty()) {
        Some(value) => {
            let configured = PathBuf::from(value);
            if !configured.is_absolute() {
                return None;
            }
            dunce::canonicalize(&configured).unwrap_or(configured)
        }
        None => {
            let home = os_user_home?.to_path_buf();
            if !home.is_absolute() {
                return None;
            }
            home.join(".codex")
        }
    };
    Some(gwt_config::home::test_isolated_config_path(
        gwt_core::paths::normalize_windows_child_process_path(&codex_home).join("config.toml"),
        Path::new(".codex/config.toml"),
    ))
}

/// Resolve the shared Host Codex config for one managed worktree.
///
/// Even an absolute process-level `CODEX_HOME` is not a shared lifecycle
/// target when it lives inside the worktree that gwt will eventually remove.
pub fn process_stable_codex_config_path_for_worktree_with(
    worktree: &Path,
    process_codex_home: Option<&OsStr>,
    os_user_home: Option<&Path>,
) -> Option<PathBuf> {
    let config_path = process_stable_codex_config_path_with(process_codex_home, os_user_home)?;
    let comparable_config = comparable_lifecycle_path(&config_path);
    let comparable_worktree = comparable_lifecycle_path(worktree);
    (!path_is_same_or_descendant(&comparable_config, &comparable_worktree)).then_some(config_path)
}

fn comparable_lifecycle_path(path: &Path) -> PathBuf {
    let mut ancestor = path;
    let mut suffix = Vec::new();
    loop {
        if let Ok(mut canonical) = dunce::canonicalize(ancestor) {
            for component in suffix.iter().rev() {
                canonical.push(component);
            }
            return gwt_core::paths::normalize_windows_child_process_path(&canonical);
        }
        let (Some(file_name), Some(parent)) = (ancestor.file_name(), ancestor.parent()) else {
            break;
        };
        suffix.push(file_name.to_os_string());
        ancestor = parent;
    }
    gwt_core::paths::normalize_windows_child_process_path(path)
}

/// Compare two Codex config paths after resolving the deepest existing
/// component and normalizing child-process path syntax.
pub fn codex_config_paths_equivalent(left: &Path, right: &Path) -> bool {
    let left = comparable_lifecycle_path(left);
    let right = comparable_lifecycle_path(right);
    paths_equivalent(&left, &right)
}

#[cfg(not(windows))]
fn paths_equivalent(left: &Path, right: &Path) -> bool {
    left == right
}

#[cfg(windows)]
fn paths_equivalent(left: &Path, right: &Path) -> bool {
    left.to_string_lossy()
        .replace('/', "\\")
        .eq_ignore_ascii_case(&right.to_string_lossy().replace('/', "\\"))
}

#[cfg(not(windows))]
fn path_is_same_or_descendant(candidate: &Path, root: &Path) -> bool {
    candidate.starts_with(root)
}

#[cfg(windows)]
fn path_is_same_or_descendant(candidate: &Path, root: &Path) -> bool {
    let candidate = candidate
        .to_string_lossy()
        .replace('/', "\\")
        .to_lowercase();
    let root = root
        .to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase();
    candidate == root
        || candidate
            .strip_prefix(&root)
            .is_some_and(|suffix| suffix.starts_with('\\'))
}

/// Revoke gwt-owned Codex project trust and remove a managed worktree as one
/// config-lock transaction.
///
/// The callback runs while `config.toml.gwt-lock` is held, so a concurrent
/// registrar cannot republish trust after filesystem removal. When the
/// process uses a relative `CODEX_HOME`, no project trust is automatically
/// written and cleanup proceeds without touching that user-owned config.
pub fn cleanup_worktree_with_codex_project_trust<T>(
    worktree: &Path,
    cleanup: impl FnOnce() -> io::Result<T>,
) -> io::Result<T> {
    let Some(config_path) = process_stable_codex_config_path_for_worktree_with(
        worktree,
        gwt_core::env::var_os("CODEX_HOME").as_deref(),
        gwt_core::paths::home_dir().as_deref(),
    ) else {
        return cleanup();
    };
    gwt_skills::revoke_codex_managed_project_trust_with_cleanup(
        worktree,
        &config_path,
        cleanup,
    )
    .map_err(|error| {
        io::Error::new(
            error.kind(),
            format!(
                "Codex project trust cleanup transaction failed for worktree {} (config {}): {error}",
                worktree.display(),
                config_path.display()
            ),
        )
    })
}

/// Codex hooks below `worktree` whose review by a person would be lost with
/// it (Issue #5767). A relative process home is a config gwt never locates,
/// so nothing is known to be lost there.
pub fn reviewed_codex_hooks_in_worktree(worktree: &Path) -> io::Result<Vec<String>> {
    match process_stable_codex_config_path_with(
        gwt_core::env::var_os("CODEX_HOME").as_deref(),
        gwt_core::paths::home_dir().as_deref(),
    ) {
        Some(config_path) => gwt_skills::reviewed_codex_hooks_in_worktree(worktree, &config_path),
        None => Ok(Vec::new()),
    }
}

/// Collect missing generated hooks in the process-stable shared Codex config.
/// Relative process homes keep their existing user-owned lifecycle.
pub fn garbage_collect_shared_codex_hook_trust() -> io::Result<usize> {
    let Some(config_path) = process_stable_codex_config_path_with(
        gwt_core::env::var_os("CODEX_HOME").as_deref(),
        gwt_core::paths::home_dir().as_deref(),
    ) else {
        return Ok(0);
    };
    gwt_skills::codex_hook_trust::garbage_collect_codex_managed_hook_trust(&config_path, None)
}

/// Whether a present worktree-local merged hook config contains only
/// gwt-generated content. Callers may discard such a file at an explicit
/// lifecycle boundary, but must keep deletions, symlinks/reparse points, and
/// any config containing user-owned keys or hooks.
pub fn managed_hook_config_is_disposable(worktree: &Path, entry: &str) -> bool {
    if entry != ".claude/settings.local.json" && entry != ".codex/hooks.json" {
        return false;
    }
    let path = worktree.join(entry);
    let Ok(metadata) = std::fs::symlink_metadata(&path) else {
        return false;
    };
    if !metadata.file_type().is_file() {
        return false;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;

        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return false;
        }
    }
    !gwt_skills::managed_hook_config_has_user_content(&path)
}

pub fn refresh_managed_gwt_assets_for_worktree(worktree: &Path) -> io::Result<()> {
    if crate::pm_registry::is_canonical_pm_worktree(worktree) {
        return refresh_managed_gwt_assets_for_pm_worktree(worktree);
    }
    with_managed_asset_lock(worktree, || {
        crate::cli::memory::migrate_legacy_memory_file(worktree).ok();
        crate::cli::discussion::migrate_legacy_discussions_file(worktree).ok();
        materialize_managed_gwt_assets_for_targets(
            worktree,
            &ManagedAssetTarget::ALL,
            MANAGED_CODEX_HOOK_DISCOVERY_MODE,
            worktree_is_ephemeral(worktree),
            &[],
        )?;
        with_shared_repo_asset_lock(worktree, || {
            update_git_exclude(worktree).map_err(|error| {
                io::Error::other(format!("failed to update gwt managed excludes: {error}"))
            })
        })?;
        Ok(())
    })
}

/// Refresh the resident PM's own managed assets without mutating the linked
/// main checkout's workspace-home Codex hooks. Launch materialization owns
/// provider-specific workspace-home discovery; safe-boundary refreshes write
/// provider assets in the PM runtime and Git hooks in its canonical checkout.
pub fn refresh_managed_gwt_assets_for_pm_worktree(worktree: &Path) -> io::Result<()> {
    with_managed_asset_lock(worktree, || {
        refresh_managed_gwt_assets_for_pm_worktree_locked(worktree)
    })
}

/// Caller holds the managed-assets lock through repoint and regeneration.
pub(crate) fn refresh_managed_gwt_assets_for_pm_worktree_locked(worktree: &Path) -> io::Result<()> {
    if !crate::pm_registry::is_canonical_pm_worktree(worktree) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("not a canonical PM worktree: {}", worktree.display()),
        ));
    }
    refresh_pm_runtime_assets(worktree, &ManagedAssetTarget::ALL)?;
    crate::cli::memory::migrate_legacy_memory_file(worktree).ok();
    crate::cli::discussion::migrate_legacy_discussions_file(worktree).ok();
    Ok(())
}

/// The start of a Project Manager's conversation is the longest text gwt gives
/// a tool, and its runtime is read by no other Codex than the one it starts.
pub fn set_pm_codex_start_context_limit(worktree: &Path, is_known: bool) -> io::Result<()> {
    let Some(runtime) = crate::pm_registry::pm_runtime_dir_for_pm_worktree(worktree) else {
        return Ok(());
    };
    with_managed_asset_lock(worktree, || {
        let path = runtime.join(gwt_skills::settings_local::CODEX_HOOKS_PATH);
        let write = gwt_skills::set_codex_start_context_limit(&path, is_known)?;
        crate::hook_ledger::settle(write.as_slice());
        Ok(())
    })
}

fn refresh_pm_runtime_assets(
    worktree: &Path,
    targets: &[ManagedAssetTarget],
) -> io::Result<ManagedAssetMaterialization> {
    let runtime = crate::pm_registry::ensure_pm_runtime_dir_for_pm_worktree(worktree)?;
    let snapshot = PmManagedAssetSnapshot::capture(&runtime)?;
    let refresh = (|| {
        if targets.contains(&ManagedAssetTarget::ClaudeCode) {
            discard_unreadable_pm_runtime_settings(&runtime)?;
        }
        let hook_bin = materialize_managed_gwt_assets_for_targets(
            &runtime,
            targets,
            CodexHookDiscoveryMode::WorktreeLocal,
            false,
            &[],
        )?;
        gwt_skills::materialize_managed_git_hooks(worktree)?;
        if targets.contains(&ManagedAssetTarget::ClaudeCode) {
            crate::pm_skills::write_claude_settings(&runtime)?;
        }
        Ok(ManagedAssetMaterialization {
            hook_bin,
            lock_wait: Duration::ZERO,
        })
    })();
    match refresh {
        Ok(result) => {
            snapshot.discard();
            Ok(result)
        }
        Err(error) => match snapshot.restore() {
            Ok(()) => Err(error),
            Err(restore_error) => Err(io::Error::other(format!(
                "{error}; restoring prior PM managed assets also failed: {restore_error}"
            ))),
        },
    }
}

/// A user's hook config that does not parse is reported and left alone, but the
/// PM runtime holds only what gwt generated there, so a damaged copy is rebuilt.
/// The caller's snapshot puts the file back when the refresh fails.
fn discard_unreadable_pm_runtime_settings(runtime: &Path) -> io::Result<()> {
    let settings = runtime.join(".claude/settings.local.json");
    let content = match fs::read(&settings) {
        Ok(content) => content,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if serde_json::from_slice::<serde_json::Map<String, serde_json::Value>>(&content).is_ok() {
        return Ok(());
    }
    remove_pm_managed_asset_node(&settings)
}

/// Issue #9171: which project the PM's guidance is written for. The rules for
/// developing gwt go only to the checkout whose `origin` is gwt itself.
fn pm_guidance_scope(worktree: &Path) -> gwt_skills::pm_guidance::PmGuidanceScope {
    let repository = crate::pm_registry::pm_worktree_for_runtime_dir(worktree)
        .unwrap_or_else(|| worktree.to_path_buf());
    let origin = gwt_core::repo_hash::configured_origin_url(&repository)
        .map(|url| gwt_core::repo_hash::normalize_origin_url(&url));
    gwt_skills::pm_guidance::PmGuidanceScope {
        integration_branch: gwt_git::integration_base_branch(&repository),
        is_gwt: origin.as_deref() == Some("github.com/akiojin/gwt"),
    }
}

/// The project rules this PM reads by opt-in, empty when there are none. They
/// ride the existing generated gwt-pm leaf and its snapshot.
fn pm_project_policy(worktree: &Path) -> io::Result<String> {
    let prefs_path = worktree
        .parent()
        .and_then(Path::parent)
        .ok_or_else(|| io::Error::other("PM worktree has no project store"))?
        .join("project-state/agents.json");
    let prefs = crate::pm_registry::load_pm_prefs(&prefs_path)?;
    let mut policy = String::new();
    for relative in prefs.settings.project_policy_files {
        if relative.as_os_str().is_empty()
            || relative
                .components()
                .any(|part| !matches!(part, std::path::Component::Normal(_)))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "PM project_policy_files requires a project-relative file: {}",
                    relative.display()
                ),
            ));
        }
        let source = worktree.join(&relative);
        // #4486 AC-11: a policy file the project opted into but does not carry
        // is configuration drift, not a PM failure. Propagating NotFound here
        // aborted the whole refresh — `refresh_pm_runtime_assets` rolls back to
        // its snapshot and returns the error — so a repository with no
        // `AGENTS.md` / `CLAUDE.md` left the resident PM unable to start at all.
        // Skipping the absent file keeps the PM launchable; every other read
        // error (permissions, non-UTF8, I/O) still fails the refresh.
        let content = match fs::read_to_string(&source) {
            Ok(content) => content,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                tracing::warn!(
                    path = %source.display(),
                    "opted-in PM policy file is absent; skipping it for this refresh"
                );
                continue;
            }
            Err(error) => {
                return Err(io::Error::new(
                    error.kind(),
                    format!("read opted-in PM policy {}: {error}", source.display()),
                ));
            }
        };
        policy.push_str(&format!("\n### {}\n\n{}\n", relative.display(), content));
    }
    Ok(policy)
}

/// Preserve only untracked gwt-owned collisions before the non-force Git
/// repoint. The same lock also covers the caller's checkout and regeneration.
/// Backups remain outside the checkout after success and after rollback.
pub(crate) fn with_pm_repoint_transaction<T>(
    worktree: &Path,
    target: &str,
    operation: impl FnOnce() -> io::Result<T>,
) -> io::Result<T> {
    with_managed_asset_lock(worktree, || {
        let tree = pm_repoint_target_tree(worktree, target)?;
        let tracked = pm_repoint_git(worktree, &["ls-files", "-z"])?;
        let tracked = std::str::from_utf8(&tracked)
            .map_err(|_| io::Error::other("user-owned changes: non-UTF8 index path"))?
            .split('\0')
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
            .collect::<BTreeSet<_>>();
        let index_owns = |path: &Path| {
            path.ancestors().any(|entry| tracked.contains(entry))
                || tracked
                    .range(path.to_path_buf()..)
                    .next()
                    .is_some_and(|entry| entry.starts_with(path))
        };
        let mut candidates = Vec::new();
        let mut protected = Vec::new();
        for (path, (mode, _)) in &tree {
            if index_owns(path) {
                continue;
            }
            match pm_repoint_existing_file(worktree, path) {
                Ok(false) => continue,
                Ok(true) if matches!(mode.as_str(), "100644" | "100755") => {}
                _ => {
                    protected.push(path.clone());
                    continue;
                }
            }
            if gwt_skills::is_gwt_managed_skill_or_command_path(path)
                || pm_repoint_work_history_path(path)
            {
                candidates.push(path.clone());
            } else {
                protected.push(path.clone());
            }
        }
        if !protected.is_empty() {
            return Err(io::Error::other(format!(
                "user-owned changes: {} incoming path collision(s): {}",
                protected.len(),
                protected
                    .iter()
                    .take(5)
                    .map(|path| path.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        }
        if candidates.is_empty() {
            return operation();
        }

        let project_state = worktree
            .parent()
            .and_then(Path::parent)
            .ok_or_else(|| io::Error::other("managed artifacts: PM has no project-state root"))?
            .join("project-state");
        let backup_root = project_state
            .join("pm-repoint-backups")
            .join(uuid::Uuid::new_v4().to_string());
        pm_repoint_create_dir(&backup_root)?;
        let mut entries = Vec::new();
        let result = (|| {
            for relative in candidates {
                entries.push(PmRepointBackup::capture(worktree, &backup_root, relative)?);
            }
            let incoming_history = validate_pm_repoint_incoming_history(worktree, &tree, &entries)?;
            let history = entries
                .iter()
                .filter(|entry| pm_repoint_work_history_path(&entry.relative))
                .map(|entry| entry.relative.clone())
                .collect::<Vec<_>>();
            for relative in history {
                validate_pm_repoint_history_name(worktree, &relative)?;
                let paths =
                    gwt_core::workspace_projection::preserve_workspace_work_event_log_as_shards(
                        &worktree.join(&relative),
                        &worktree.join(".gwt/work/events"),
                    )
                    .map_err(|error| io::Error::other(format!("Work history: {error}")))?;
                for path in paths {
                    let relative = path.strip_prefix(worktree).map_err(|_| {
                        io::Error::other("Work history: preserved shard escaped checkout")
                    })?;
                    let Some((mode, _)) = tree.get(relative) else {
                        continue;
                    };
                    if !matches!(mode.as_str(), "100644" | "100755")
                        || incoming_history.get(relative) != Some(&fs::read(&path)?)
                    {
                        return Err(io::Error::other(format!(
                            "Work history: incoming shard differs from preserved event: {}",
                            relative.display()
                        )));
                    }
                    if !index_owns(relative)
                        && !entries.iter().any(|entry| entry.relative == relative)
                    {
                        entries.push(PmRepointBackup::capture(
                            worktree,
                            &backup_root,
                            relative.to_path_buf(),
                        )?);
                    }
                }
            }
            for entry in &mut entries {
                let path = worktree.join(&entry.relative);
                if !pm_repoint_existing_file(worktree, &entry.relative)?
                    || fs::read(&path)? != entry.bytes
                {
                    return Err(io::Error::other(format!(
                        "managed artifacts: source changed before repoint: {}",
                        entry.relative.display()
                    )));
                }
                fs::remove_file(&path)?;
                entry.displaced = true;
                pm_repoint_sync_dir(path.parent().expect("collision has parent"))?;
            }
            operation()
        })();
        match result {
            Ok(value) => Ok(value),
            Err(error) => {
                let mut failures = Vec::new();
                for entry in entries.iter().filter(|entry| entry.displaced) {
                    if let Err(restore) = entry.restore(worktree) {
                        failures.push(format!("{}: {restore}", entry.relative.display()));
                    }
                }
                Err(io::Error::other(format!(
                    "{error}; managed artifacts / Work history backup retained at {}{}",
                    backup_root.display(),
                    if failures.is_empty() {
                        String::new()
                    } else {
                        format!(
                            "; {} restore failure(s): {}",
                            failures.len(),
                            failures.into_iter().take(5).collect::<Vec<_>>().join(", ")
                        )
                    }
                )))
            }
        }
    })
}

fn pm_repoint_git(worktree: &Path, args: &[&str]) -> io::Result<Vec<u8>> {
    let output = gwt_core::process::run_git_logged(args, Some(worktree))?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "managed artifacts: git {} failed: {}",
            args[0],
            String::from_utf8_lossy(&output.stderr)
                .chars()
                .take(400)
                .collect::<String>()
                .trim()
        )));
    }
    Ok(output.stdout)
}

fn pm_repoint_target_tree(
    worktree: &Path,
    target: &str,
) -> io::Result<BTreeMap<PathBuf, (String, String)>> {
    let output = pm_repoint_git(worktree, &["ls-tree", "-r", "-z", "--full-tree", target])?;
    let text = std::str::from_utf8(&output)
        .map_err(|_| io::Error::other("user-owned changes: non-UTF8 incoming tree path"))?;
    text.split('\0')
        .filter(|entry| !entry.is_empty())
        .map(|entry| {
            let (metadata, path) = entry
                .split_once('\t')
                .ok_or_else(|| io::Error::other("managed artifacts: invalid Git tree entry"))?;
            let fields = metadata.split_whitespace().collect::<Vec<_>>();
            if fields.len() != 3
                || !Path::new(path)
                    .components()
                    .all(|part| matches!(part, std::path::Component::Normal(_)))
            {
                return Err(io::Error::other("managed artifacts: invalid Git tree path"));
            }
            Ok((
                PathBuf::from(path),
                (fields[0].to_string(), fields[2].to_string()),
            ))
        })
        .collect()
}

/// Inspect every managed parent without following symlinks/reparse points.
fn pm_repoint_existing_file(worktree: &Path, relative: &Path) -> io::Result<bool> {
    let mut path = worktree.to_path_buf();
    for part in relative.components() {
        if !matches!(part, std::path::Component::Normal(_)) {
            return Err(io::Error::other(
                "user-owned changes: noncanonical collision path",
            ));
        }
        path.push(part);
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        };
        reject_pm_managed_asset_indirection(&path, &metadata)?;
        let valid = if path == worktree.join(relative) {
            metadata.is_file()
        } else {
            metadata.is_dir()
        };
        if !valid {
            return Err(io::Error::other(format!(
                "user-owned changes: unsupported collision node: {}",
                path.display()
            )));
        }
    }
    Ok(true)
}

fn pm_repoint_work_history_path(relative: &Path) -> bool {
    if relative == Path::new(".gwt/work/events.jsonl") {
        return true;
    }
    let Ok(tail) = relative.strip_prefix(".gwt/work/events") else {
        return false;
    };
    let Some(name) = tail
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_suffix(".jsonl"))
    else {
        return false;
    };
    if name.len() != 64
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return false;
    }
    tail == Path::new(&format!("{name}.jsonl"))
        || tail == Path::new(&format!("{}/{name}.jsonl", &name[..2]))
}

fn validate_pm_repoint_history_name(worktree: &Path, relative: &Path) -> io::Result<()> {
    if relative == Path::new(".gwt/work/events.jsonl") {
        return Ok(());
    }
    let bytes = fs::read(worktree.join(relative))?;
    let mut lines = bytes
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.iter().all(u8::is_ascii_whitespace));
    let value: serde_json::Value = serde_json::from_slice(lines.next().unwrap_or_default())
        .map_err(|error| io::Error::other(format!("Work history: invalid shard: {error}")))?;
    let id = value["id"]
        .as_str()
        .ok_or_else(|| io::Error::other("Work history: shard lacks event id"))?;
    let canonical = gwt_core::paths::gwt_work_event_shard_path(Path::new(".gwt/work/events"), id);
    if lines.next().is_some() || canonical.file_name() != relative.file_name() {
        return Err(io::Error::other(format!(
            "Work history: shard path does not match event id: {}",
            relative.display()
        )));
    }
    Ok(())
}

fn pm_repoint_event_lines(bytes: &[u8]) -> io::Result<BTreeMap<String, &[u8]>> {
    let mut events = BTreeMap::new();
    for line in bytes
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.iter().all(u8::is_ascii_whitespace))
    {
        let value: serde_json::Value = serde_json::from_slice(line).map_err(|error| {
            io::Error::other(format!("Work history: invalid incoming event: {error}"))
        })?;
        let id = value["id"]
            .as_str()
            .ok_or_else(|| io::Error::other("Work history: event lacks id"))?;
        if events
            .insert(id.to_string(), line)
            .is_some_and(|previous| previous != line)
        {
            return Err(io::Error::other(
                "Work history: divergent duplicate event id",
            ));
        }
    }
    Ok(events)
}

fn validate_pm_repoint_incoming_history(
    worktree: &Path,
    tree: &BTreeMap<PathBuf, (String, String)>,
    entries: &[PmRepointBackup],
) -> io::Result<BTreeMap<PathBuf, Vec<u8>>> {
    let mut preserved = BTreeMap::new();
    for entry in entries
        .iter()
        .filter(|entry| pm_repoint_work_history_path(&entry.relative))
    {
        for (id, bytes) in pm_repoint_event_lines(&entry.bytes)? {
            if preserved
                .insert(id, bytes)
                .is_some_and(|previous| previous != bytes)
            {
                return Err(io::Error::other("Work history: divergent source event id"));
            }
        }
    }
    let mut incoming_blobs = BTreeMap::new();
    if preserved.is_empty() {
        return Ok(incoming_blobs);
    }
    let incoming = tree
        .iter()
        .filter(|(path, _)| pm_repoint_work_history_path(path))
        .collect::<Vec<_>>();
    // Bound stdin below a pipe buffer: the existing batch helper writes its
    // requests before draining stdout, which may contain a large legacy log.
    for chunk in incoming.chunks(32) {
        if chunk
            .iter()
            .any(|(_, (mode, _))| !matches!(mode.as_str(), "100644" | "100755"))
        {
            return Err(io::Error::other(
                "Work history: incoming history is not a regular file",
            ));
        }
        let oids = chunk
            .iter()
            .map(|(_, (_, oid))| oid.clone())
            .collect::<Vec<_>>();
        let blobs = gwt_git::blob::read_blob_bytes_batch(worktree, &oids).map_err(|error| {
            io::Error::other(format!(
                "Work history: {}",
                error.to_string().chars().take(400).collect::<String>()
            ))
        })?;
        for ((path, _), blob) in chunk.iter().zip(blobs) {
            for (id, bytes) in pm_repoint_event_lines(&blob)? {
                if preserved
                    .get(&id)
                    .is_some_and(|original| *original != bytes)
                {
                    return Err(io::Error::other(format!(
                        "Work history: incoming event differs from preserved history: {}",
                        path.display()
                    )));
                }
            }
            incoming_blobs.insert((*path).clone(), blob);
        }
    }
    Ok(incoming_blobs)
}

struct PmRepointBackup {
    relative: PathBuf,
    backup: PathBuf,
    bytes: Vec<u8>,
    permissions: fs::Permissions,
    displaced: bool,
}

impl PmRepointBackup {
    fn capture(worktree: &Path, backup_root: &Path, relative: PathBuf) -> io::Result<Self> {
        if !pm_repoint_existing_file(worktree, &relative)? {
            return Err(io::Error::other(
                "managed artifacts: collision disappeared before backup",
            ));
        }
        let source = worktree.join(&relative);
        let bytes = fs::read(&source)?;
        let permissions = fs::metadata(&source)?.permissions();
        let backup = backup_root.join(&relative);
        pm_repoint_create_dir(backup.parent().expect("backup parent"))?;
        pm_repoint_write_new(&backup, &bytes, &permissions)?;
        if fs::read(&backup)? != bytes {
            return Err(io::Error::other(
                "managed artifacts: backup verification failed",
            ));
        }
        Ok(Self {
            relative,
            backup,
            bytes,
            permissions,
            displaced: false,
        })
    }

    fn restore(&self, worktree: &Path) -> io::Result<()> {
        if pm_repoint_existing_file(worktree, &self.relative)? {
            if fs::read(worktree.join(&self.relative))? == self.bytes {
                return Ok(());
            }
            return Err(io::Error::other(
                "user-owned changes: refusing to overwrite current file",
            ));
        }
        let path = worktree.join(&self.relative);
        pm_repoint_create_dir(path.parent().expect("restore parent"))?;
        let bytes = fs::read(&self.backup)?;
        if bytes != self.bytes {
            return Err(io::Error::other(
                "backup verification failed during restore",
            ));
        }
        pm_repoint_write_new(&path, &bytes, &self.permissions)
    }
}

fn pm_repoint_write_new(
    path: &Path,
    bytes: &[u8],
    permissions: &fs::Permissions,
) -> io::Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    file.write_all(bytes)?;
    file.set_permissions(permissions.clone())?;
    file.sync_all()?;
    pm_repoint_sync_dir(path.parent().expect("written file parent"))
}

fn pm_repoint_create_dir(path: &Path) -> io::Result<()> {
    if !pm_managed_asset_node_exists(path)? {
        if let Some(parent) = path.parent() {
            pm_repoint_create_dir(parent)?;
        }
    }
    ensure_real_pm_managed_asset_directory(path)?;
    pm_repoint_sync_dir(path)?;
    if let Some(parent) = path.parent() {
        pm_repoint_sync_dir(parent)?;
    }
    Ok(())
}

fn pm_repoint_sync_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    fs::File::open(path)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// Generated leaves are supplied by the same path definitions the writers use.
fn pm_generated_asset_paths(worktree: &Path) -> Vec<PathBuf> {
    let mut paths = gwt_skills::provider_hooks::managed_provider_hook_paths(worktree);
    paths.extend([
        worktree.join(gwt_skills::settings_local::CLAUDE_SETTINGS_PATH),
        worktree.join(gwt_skills::settings_local::CODEX_HOOKS_PATH),
    ]);
    for target in ManagedAssetTarget::ALL {
        let root = worktree.join(target.skills_root());
        paths.extend(gwt_skills::coordination_guidance::managed_paths(&root));
        paths.extend(gwt_skills::pm_guidance::managed_paths(&root));
    }
    paths
}

fn pm_managed_asset_targets(worktree: &Path) -> io::Result<Vec<PathBuf>> {
    let plan = managed_asset_distribution_plan(
        worktree,
        &ManagedAssetTarget::ALL,
        gwt_skills::TrackedAssetWritePolicy::PreserveTracked,
    )?;
    let mut targets = pm_generated_asset_paths(worktree);
    targets.extend(plan.mutation_paths().map(Path::to_path_buf));
    targets.extend(
        gwt_skills::provider_hooks::HERMES_CREDENTIAL_FILES
            .iter()
            .map(|name| worktree.join(".gwt/hermes").join(name)),
    );
    // Runtime owns provider assets; the same Git hook plan still owns leaves
    // in the separate canonical checkout, including their rollback snapshot.
    let canonical = crate::pm_registry::pm_worktree_for_runtime_dir(worktree);
    let git_worktree = canonical.as_deref().unwrap_or(worktree);
    if let Some(plan) = gwt_skills::plan_managed_git_hooks(git_worktree) {
        let self_ignore = plan.hooks_dir.join(".gitignore");
        if !self_ignore.exists() {
            targets.push(self_ignore);
        }
        targets.extend(plan.hooks.into_iter().filter_map(|hook| {
            (!hook.target.exists() || gwt_skills::git_hooks::is_managed_hook(&hook.target))
                .then_some(hook.target)
        }));
    }
    if crate::pm_registry::pm_worktree_for_runtime_dir(worktree).is_none() {
        targets.push(resolve_git_exclude_path(worktree)?);
    }
    targets.sort();
    // A pruned managed subtree already includes its regenerated leaves.
    let mut roots: Vec<PathBuf> = Vec::new();
    for target in targets {
        if !roots.iter().any(|root| target.starts_with(root)) {
            roots.push(target);
        }
    }
    Ok(roots)
}

/// Guard managed namespaces before the distribution planner can traverse them.
/// Project links outside these namespaces are never inspected or snapshotted;
/// the Hermes credential bridge owns its link leaves without following them.
fn preflight_pm_managed_asset_refresh(worktree: &Path) -> io::Result<()> {
    for path in pm_generated_asset_paths(worktree) {
        preflight_pm_managed_asset_path(worktree, &path, "write")?;
    }
    // The Hermes credential bridge replaces links without following them.
    // Its parent is checked above; .env/auth.json remain valid link leaves.
    for relative in ManagedAssetTarget::ALL
        .map(ManagedAssetTarget::skills_root)
        .into_iter()
        .chain([
            ".claude/commands",
            ".claude/hooks/scripts",
            ".codex/hooks/scripts",
        ])
    {
        let root = worktree.join(relative);
        preflight_pm_managed_asset_path(worktree, &root, "write/prune")?;
        if !root.exists() {
            continue;
        }
        for entry in fs::read_dir(&root)? {
            let entry = entry?;
            if entry.file_name().to_string_lossy().starts_with("gwt-") {
                preflight_pm_managed_asset_tree(&entry.path())?;
            }
        }
    }
    // Use the writer's canonical names too: on case-insensitive filesystems
    // an existing GWT-execute directory is also the gwt-execute write target.
    for relative in ManagedAssetTarget::ALL.map(ManagedAssetTarget::skills_root) {
        for entry in gwt_skills::assets::CLAUDE_SKILLS.dirs() {
            let name = entry.path().file_name().unwrap_or_default();
            if name.to_string_lossy().starts_with("gwt-") {
                preflight_pm_managed_asset_tree(&worktree.join(relative).join(name))?;
            }
        }
    }
    for relative in ManagedAssetTarget::ALL.map(ManagedAssetTarget::skills_root) {
        for name in ["gwt-pm", "gwt-coordination"] {
            preflight_pm_managed_asset_tree(&worktree.join(relative).join(name))?;
        }
    }
    // Distribution writes only the `gwt-` commands and preserves the tracked
    // ones; the command root and its ancestors have already been checked above.
    let tracked_paths = gwt_skills::distribute::tracked_gwt_asset_paths(worktree);
    for entry in gwt_skills::assets::CLAUDE_COMMANDS.entries() {
        if !entry.path().to_string_lossy().starts_with("gwt-") {
            continue;
        }
        let path = worktree.join(".claude/commands").join(entry.path());
        if entry.as_file().is_some()
            && path.exists()
            && gwt_skills::distribute::should_skip_tracked_path(worktree, &path, &tracked_paths)
        {
            continue;
        }
        preflight_pm_managed_asset_path(worktree, &path, "write/prune")?;
        preflight_pm_managed_asset_tree(&path)?;
    }
    // Runtime owns provider assets; the same Git hook plan still owns leaves
    // in the separate canonical checkout, including their rollback snapshot.
    let canonical = crate::pm_registry::pm_worktree_for_runtime_dir(worktree);
    let git_worktree = canonical.as_deref().unwrap_or(worktree);
    if let Some(plan) = gwt_skills::plan_managed_git_hooks(git_worktree) {
        let self_ignore = plan.hooks_dir.join(".gitignore");
        if !self_ignore.exists() {
            preflight_pm_managed_asset_path(worktree, &self_ignore, "write")?;
        }
        for hook in plan.hooks {
            if !hook.target.exists() || gwt_skills::git_hooks::is_managed_hook(&hook.target) {
                preflight_pm_managed_asset_path(worktree, &hook.target, "write")?;
            }
        }
    }
    if crate::pm_registry::pm_worktree_for_runtime_dir(worktree).is_none() {
        preflight_pm_managed_asset_path(worktree, &resolve_git_exclude_path(worktree)?, "write")?;
    }
    Ok(())
}

fn preflight_pm_managed_asset_path(
    worktree: &Path,
    path: &Path,
    operation: &str,
) -> io::Result<()> {
    // Git's exclude may live in the linked main checkout. Stop at the shared
    // ancestor so OS aliases above the checkouts (e.g. /var) remain valid.
    let shared = worktree
        .ancestors()
        .find(|ancestor| path.starts_with(ancestor));
    let ancestors = path
        .ancestors()
        .take_while(|ancestor| Some(*ancestor) != shared)
        .collect::<Vec<_>>();
    for node in ancestors.into_iter().rev() {
        match fs::symlink_metadata(node) {
            Ok(metadata) => {
                reject_pm_managed_asset_indirection(node, &metadata).map_err(|error| {
                    io::Error::new(
                        error.kind(),
                        format!("PM managed asset {operation} preflight: {error}"),
                    )
                })?
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => break,
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn preflight_pm_managed_asset_tree(path: &Path) -> io::Result<()> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    reject_pm_managed_asset_indirection(path, &metadata).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("PM managed asset write/prune preflight: {error}"),
        )
    })?;
    if metadata.is_dir() {
        for entry in fs::read_dir(path)? {
            preflight_pm_managed_asset_tree(&entry?.path())?;
        }
    }
    Ok(())
}

struct PmManagedAssetSnapshot {
    entries: Vec<PmManagedAssetSnapshotEntry>,
    worktree: PathBuf,
    missing_directories: Vec<PathBuf>,
    backup_root: PathBuf,
}

struct PmManagedAssetSnapshotEntry {
    target: PathBuf,
    backup: PathBuf,
    existed: bool,
}

impl PmManagedAssetSnapshot {
    fn capture(worktree: &Path) -> io::Result<Self> {
        preflight_pm_managed_asset_refresh(worktree)?;
        let project_state = worktree
            .parent()
            .and_then(Path::parent)
            .ok_or_else(|| io::Error::other("canonical PM worktree has no project-state root"))?
            .join("project-state");
        ensure_real_pm_managed_asset_directory(&project_state)?;
        let targets = pm_managed_asset_targets(worktree)?;
        let exclude = if crate::pm_registry::pm_worktree_for_runtime_dir(worktree).is_some() {
            None
        } else {
            Some(resolve_git_exclude_path(worktree)?)
        };
        let mut missing_directories = BTreeSet::new();
        let canonical = crate::pm_registry::pm_worktree_for_runtime_dir(worktree);
        for target in &targets {
            let root = canonical
                .as_deref()
                .filter(|root| target.starts_with(root))
                .unwrap_or(worktree);
            for parent in target
                .ancestors()
                .skip(1)
                .take_while(|parent| parent.starts_with(root) && *parent != root)
            {
                if !pm_managed_asset_node_exists(parent)? {
                    missing_directories.insert(parent.to_path_buf());
                }
            }
        }
        let target_presence = targets
            .iter()
            .map(|target| pm_managed_asset_node_exists(target))
            .collect::<io::Result<Vec<_>>>()?;
        let backup_parent = project_state.join("pm-managed-assets-backups");
        ensure_real_pm_managed_asset_directory(&backup_parent)?;
        let backup_root =
            backup_parent.join(format!("{}-{}", std::process::id(), uuid::Uuid::new_v4()));
        fs::create_dir(&backup_root)?;
        let mut entries: Vec<PmManagedAssetSnapshotEntry> = Vec::with_capacity(targets.len());
        for (index, (target, existed)) in targets.into_iter().zip(target_presence).enumerate() {
            let backup = if Some(&target) == exclude.as_ref() {
                unique_pm_managed_asset_sibling(&target, "backup")?
            } else {
                backup_root.join(index.to_string())
            };
            if existed {
                if let Err(error) = copy_pm_managed_asset_node(&target, &backup) {
                    let mut cleanup_failures = Vec::new();
                    if let Err(cleanup_error) = remove_pm_managed_asset_node(&backup) {
                        cleanup_failures.push(format!("{}: {cleanup_error}", backup.display()));
                    }
                    for captured in &entries {
                        if let Err(cleanup_error) = remove_pm_managed_asset_node(&captured.backup) {
                            cleanup_failures
                                .push(format!("{}: {cleanup_error}", captured.backup.display()));
                        }
                    }
                    if cleanup_failures.is_empty() {
                        if let Err(cleanup_error) = fs::remove_dir(&backup_root) {
                            cleanup_failures
                                .push(format!("{}: {cleanup_error}", backup_root.display()));
                        }
                    }
                    if !cleanup_failures.is_empty() {
                        return Err(io::Error::other(format!(
                            "{error}; incomplete PM managed asset capture cleanup retained recovery data under {}: {}",
                            backup_root.display(), cleanup_failures.join("; ")
                        )));
                    }
                    return Err(error);
                }
            }
            entries.push(PmManagedAssetSnapshotEntry {
                target,
                backup,
                existed,
            });
        }
        Ok(Self {
            entries,
            worktree: worktree.to_path_buf(),
            missing_directories: missing_directories.into_iter().collect(),
            backup_root,
        })
    }

    fn restore(self) -> io::Result<()> {
        let mut failures = Vec::new();
        for entry in &self.entries {
            let parent = entry.target.parent().expect("managed target parent");
            if let Err(error) = preflight_pm_managed_asset_path(&self.worktree, parent, "restore")
                .and_then(|()| {
                    if entry.existed {
                        fs::create_dir_all(parent)
                    } else {
                        Ok(())
                    }
                })
            {
                failures.push(format!(
                    "restore parent for {}: {error}",
                    entry.target.display()
                ));
                continue;
            }

            // One file takes the place of another in a single step, so a
            // session that reads it meanwhile never finds it missing.
            let is_file =
                |path: &Path| fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file());
            if entry.existed && is_file(&entry.target) && is_file(&entry.backup) {
                if let Err(error) = fs::rename(&entry.backup, &entry.target) {
                    failures.push(format!(
                        "restore {}: {error}; backup retained at {}",
                        entry.target.display(),
                        entry.backup.display()
                    ));
                }
                continue;
            }

            let quarantine = match unique_pm_managed_asset_sibling(&entry.target, "failed") {
                Ok(path) => path,
                Err(error) => {
                    failures.push(format!(
                        "prepare rollback for {}: {error}; backup retained at {}",
                        entry.target.display(),
                        entry.backup.display()
                    ));
                    continue;
                }
            };
            let target_present = match pm_managed_asset_node_exists(&entry.target) {
                Ok(present) => present,
                Err(error) => {
                    failures.push(format!(
                        "inspect changed {}: {error}; backup retained at {}",
                        entry.target.display(),
                        entry.backup.display()
                    ));
                    continue;
                }
            };
            if target_present {
                if let Err(error) = fs::rename(&entry.target, &quarantine) {
                    failures.push(format!(
                        "quarantine changed {}: {error}; backup retained at {}",
                        entry.target.display(),
                        entry.backup.display()
                    ));
                    continue;
                }
            }
            if entry.existed {
                if let Err(error) = fs::rename(&entry.backup, &entry.target) {
                    let put_back = if target_present {
                        fs::rename(&quarantine, &entry.target)
                            .map_err(|restore_error| restore_error.to_string())
                    } else {
                        Ok(())
                    };
                    failures.push(format!(
                        "restore {}: {error}; changed-tree recovery={put_back:?}; backup retained at {}",
                        entry.target.display(),
                        entry.backup.display()
                    ));
                    continue;
                }
            }
            if target_present {
                if let Err(error) = remove_pm_managed_asset_node(&quarantine) {
                    failures.push(format!(
                        "remove failed PM managed asset quarantine {}: {error}",
                        quarantine.display()
                    ));
                }
            }
        }
        for directory in self.missing_directories.iter().rev() {
            match fs::remove_dir(directory) {
                Ok(()) => {}
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::DirectoryNotEmpty
                    ) => {}
                Err(error) => failures.push(format!(
                    "remove newly-created empty PM managed asset directory {}: {error}",
                    directory.display()
                )),
            }
        }
        if failures.is_empty() {
            if let Err(error) = fs::remove_dir(&self.backup_root) {
                tracing::warn!(
                    path = %self.backup_root.display(),
                    %error,
                    "restored PM managed assets but could not discard the empty external recovery directory"
                );
            }
            Ok(())
        } else {
            failures.push(format!(
                "external PM managed asset recovery directory retained at {}",
                self.backup_root.display()
            ));
            Err(io::Error::other(failures.join("; ")))
        }
    }

    fn discard(self) {
        for entry in &self.entries {
            if let Err(error) = remove_pm_managed_asset_node(&entry.backup) {
                tracing::warn!(
                    path = %entry.backup.display(),
                    %error,
                    "failed to discard PM managed asset transaction backup"
                );
            }
        }
        if let Err(error) = remove_pm_managed_asset_node(&self.backup_root) {
            tracing::warn!(
                path = %self.backup_root.display(),
                %error,
                "PM managed assets committed with an external recovery residue"
            );
        }
    }
}

fn ensure_real_pm_managed_asset_directory(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            reject_pm_managed_asset_indirection(path, &metadata)?;
            if metadata.file_type().is_dir() {
                Ok(())
            } else {
                Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "PM managed asset transaction path is not a directory: {}",
                        path.display()
                    ),
                ))
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => fs::create_dir(path),
        Err(error) => Err(error),
    }
}

fn pm_managed_asset_node_exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn unique_pm_managed_asset_sibling(target: &Path, role: &str) -> io::Result<PathBuf> {
    let parent = target.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("PM managed asset path has no parent: {}", target.display()),
        )
    })?;
    let name = target
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("managed-asset");
    Ok(parent.join(format!(
        ".{name}.gwt-pm-{role}-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4()
    )))
}

fn resolve_git_exclude_path(worktree: &Path) -> io::Result<PathBuf> {
    let output = gwt_core::process::run_git_logged(
        &["rev-parse", "--git-path", "info/exclude"],
        Some(worktree),
    )?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "resolve PM Git exclude path: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let path = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
    if path.as_os_str().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "resolve PM Git exclude path: Git returned an empty path",
        ));
    }
    Ok(if path.is_absolute() {
        path
    } else {
        worktree.join(path)
    })
}

fn remove_pm_managed_asset_node(path: &Path) -> io::Result<()> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    // A captured credential link is an owned leaf. Unlink it without ever
    // traversing its destination, just as remove_dir_all did inside a backup.
    if metadata.file_type().is_symlink() {
        return fs::remove_file(path);
    }
    reject_pm_managed_asset_indirection(path, &metadata)?;
    if metadata.file_type().is_dir() && !metadata.file_type().is_symlink() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

fn copy_pm_managed_asset_node(source: &Path, destination: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(source)?;
    if metadata.file_type().is_symlink() {
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }
        return copy_pm_managed_asset_symlink(source, destination, &metadata);
    }
    reject_pm_managed_asset_indirection(source, &metadata)?;
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)?;
    }
    if metadata.file_type().is_dir() {
        fs::create_dir(destination)?;
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            copy_pm_managed_asset_node(&entry.path(), &destination.join(entry.file_name()))?;
        }
        fs::set_permissions(destination, metadata.permissions())?;
        return Ok(());
    }
    if metadata.file_type().is_file() {
        fs::copy(source, destination)?;
        fs::set_permissions(destination, metadata.permissions())?;
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        format!(
            "unsupported node in PM managed asset transaction: {}",
            source.display()
        ),
    ))
}

#[cfg(unix)]
fn copy_pm_managed_asset_symlink(
    source: &Path,
    destination: &Path,
    _metadata: &fs::Metadata,
) -> io::Result<()> {
    std::os::unix::fs::symlink(fs::read_link(source)?, destination)
}

#[cfg(windows)]
fn copy_pm_managed_asset_symlink(
    source: &Path,
    destination: &Path,
    metadata: &fs::Metadata,
) -> io::Result<()> {
    use std::os::windows::fs::{symlink_dir, symlink_file, FileTypeExt};

    let target = fs::read_link(source)?;
    if metadata.file_type().is_symlink_dir() {
        symlink_dir(target, destination)
    } else if metadata.file_type().is_symlink_file() {
        symlink_file(target, destination)
    } else {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "unsupported symlink in PM managed asset transaction: {}",
                source.display()
            ),
        ))
    }
}

#[cfg(not(any(unix, windows)))]
fn copy_pm_managed_asset_symlink(
    source: &Path,
    _destination: &Path,
    _metadata: &fs::Metadata,
) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        format!(
            "symlink backup is unsupported on this platform: {}",
            source.display()
        ),
    ))
}

fn reject_pm_managed_asset_indirection(path: &Path, metadata: &fs::Metadata) -> io::Result<()> {
    gwt_skills::asset_io::reject_indirection(path, metadata)
}

/// What one managed-asset materialization committed to disk that a caller
/// still has to agree with afterwards.
///
/// #3967: `hook_bin` is the fallback binary the regenerated hook commands
/// embed. It is resolved once, here, and pinned into the environment only for
/// the duration of the generation call — so Codex trust pre-registration, which
/// must match those command strings byte for byte, reads it from this value
/// instead of re-deriving a second answer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ManagedAssetMaterialization {
    pub hook_bin: Option<String>,
    /// How long this materialization spent waiting for its asset locks
    /// (Issue #4283 AC-5). A launch reports it as a split of the
    /// `managed_assets` phase.
    pub lock_wait: Duration,
}

pub fn refresh_managed_gwt_assets_for_agent(worktree: &Path, agent_id: &AgentId) -> io::Result<()> {
    refresh_managed_gwt_assets_for_agent_with_codex_hook_discovery_mode(
        worktree,
        agent_id,
        MANAGED_CODEX_HOOK_DISCOVERY_MODE,
        worktree_is_ephemeral(worktree),
    )
    .map(|_| ())
}

pub fn refresh_managed_gwt_assets_for_agent_with_codex_hook_discovery_mode(
    worktree: &Path,
    agent_id: &AgentId,
    codex_hook_discovery_mode: CodexHookDiscoveryMode,
    is_ephemeral: bool,
) -> io::Result<ManagedAssetMaterialization> {
    take_asset_lock_wait();
    let mut materialization = with_managed_asset_lock(worktree, || {
        if crate::pm_registry::is_canonical_pm_worktree(worktree) {
            let runtime = crate::pm_registry::ensure_pm_runtime_dir_for_pm_worktree(worktree)?;
            return refresh_pm_runtime_assets(
                worktree,
                &refresh_targets_for_agent(&runtime, agent_id),
            );
        }
        let targets = refresh_targets_for_agent(worktree, agent_id);
        let launched = managed_targets_for_agent(agent_id);
        let others: Vec<_> = targets
            .iter()
            .copied()
            .filter(|target| Some(*target) != launched)
            .collect();
        let hook_bin = materialize_managed_gwt_assets_for_targets(
            worktree,
            &targets,
            codex_hook_discovery_mode,
            is_ephemeral,
            &others,
        )?;
        let exclude_targets = detect_existing_managed_asset_targets(worktree);
        with_shared_repo_asset_lock(worktree, || {
            update_git_exclude_for_targets(worktree, &exclude_targets).map_err(|error| {
                io::Error::other(format!("failed to update gwt managed excludes: {error}"))
            })
        })?;
        Ok(ManagedAssetMaterialization {
            hook_bin,
            lock_wait: Duration::ZERO,
        })
    })?;
    materialization.lock_wait = take_asset_lock_wait();
    Ok(materialization)
}

pub fn refresh_existing_managed_gwt_assets_for_worktree(worktree: &Path) -> io::Result<()> {
    if crate::pm_registry::is_canonical_pm_worktree(worktree) {
        return refresh_managed_gwt_assets_for_pm_worktree(worktree);
    }
    with_managed_asset_lock(worktree, || {
        let targets = detect_existing_managed_asset_targets(worktree);
        materialize_managed_gwt_assets_for_targets(
            worktree,
            &targets,
            MANAGED_CODEX_HOOK_DISCOVERY_MODE,
            worktree_is_ephemeral(worktree),
            &[],
        )?;
        with_shared_repo_asset_lock(worktree, || {
            update_git_exclude_for_targets(worktree, &targets).map_err(|error| {
                io::Error::other(format!("failed to update gwt managed excludes: {error}"))
            })
        })?;
        Ok(())
    })
}

/// Whether a non-launch (re-)materialization targets an ephemeral worktree.
/// SPEC #3245 FR-007 replaced the lane-file resolution with the structural
/// worktree-form predicate (`.intake` / `.intake-<n>` naming): the decision is
/// deterministic per worktree path, so an ambient env value from another
/// session can never redirect asset policy (#3377), and disposable ephemeral
/// worktrees keep the embedded-bundle override (#3374). (The launch path does
/// NOT use this: it passes `config.is_ephemeral` directly.)
fn worktree_is_ephemeral(worktree: &Path) -> bool {
    crate::worktree_form::is_ephemeral_worktree_path(worktree)
}

/// Share the same role selection between the writer and rollback snapshot.
fn managed_asset_distribution_plan(
    worktree: &Path,
    targets: &[ManagedAssetTarget],
    policy: gwt_skills::TrackedAssetWritePolicy,
) -> io::Result<gwt_skills::distribute::DistributePlan> {
    if crate::pm_registry::is_canonical_pm_worktree(worktree)
        || crate::pm_registry::pm_worktree_for_runtime_dir(worktree).is_some()
    {
        gwt_skills::distribute::plan_pm_distribution_to_worktree_for_targets(
            worktree,
            targets,
            policy,
            if crate::overall_pm::is_home_worktree(worktree) {
                gwt_skills::overall_pm_guidance::managed_paths
            } else {
                gwt_skills::pm_guidance::managed_paths
            },
        )
    } else {
        gwt_skills::distribute::plan_distribution_to_worktree_for_targets(worktree, targets, policy)
    }
}

/// Materialize managed assets, returning the fallback binary the regenerated
/// hook commands were pinned to (`None` when no hook config was generated).
/// The hook settings of an `optional` target may fail to be written.
fn materialize_managed_gwt_assets_for_targets(
    worktree: &Path,
    targets: &[ManagedAssetTarget],
    codex_hook_discovery_mode: CodexHookDiscoveryMode,
    is_ephemeral: bool,
    optional: &[ManagedAssetTarget],
) -> io::Result<Option<String>> {
    // Fail fast with a clear, attributed error when the worktree was not
    // properly created (e.g. branch/worktree materialization failed). Without
    // this guard, distribution would silently `create_dir_all` a phantom tree
    // and the failure would surface much later as a misleading
    // "failed to generate Claude coordination skill: No such file or directory"
    // — attributing a worktree-setup failure to the skill writer.
    if !worktree.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "gwt managed assets: worktree is not a ready directory \
                 (branch/worktree creation likely failed): {}",
                worktree.display()
            ),
        ));
    }
    // #4339: `core.hooksPath` is inherited through git config, but the
    // directory it names is generated and never arrives with a clone or a
    // `git worktree add`. Materializing it here — before any provider-specific
    // work, and regardless of which targets are selected — is what keeps
    // commitlint and the commit/push gates from silently doing nothing in a
    // fresh worktree.
    gwt_skills::materialize_managed_git_hooks(worktree).map_err(|error| {
        io::Error::other(format!("failed to materialize managed git hooks: {error}"))
    })?;
    // #3374: an ephemeral worktree refreshes tracked gwt-* assets from the
    // embedded bundle — its tracked copies are a stale base-ref snapshot, not
    // user content. Persistent worktrees keep the preserve-tracked default.
    let policy = if is_ephemeral {
        gwt_skills::TrackedAssetWritePolicy::OverrideGwtManaged
    } else {
        gwt_skills::TrackedAssetWritePolicy::PreserveTracked
    };
    managed_asset_distribution_plan(worktree, targets, policy)
        .and_then(|plan| plan.apply())
        .map_err(|error| {
            io::Error::other(format!("failed to distribute gwt managed assets: {error}"))
        })?;
    if targets.is_empty() {
        return Ok(None);
    }
    // SPEC-3431 T-052: gwt-pm is generated, not bundled. Writing it here — the
    // one funnel every launch, resume, and refresh passes through — is what
    // makes the `$gwt-pm` bootstrap prompt resolvable at all. The predicate is
    // structural (canonical PM worktree path), so no other worktree can be
    // handed the PM contract by an ambient value.
    let is_pm = crate::pm_registry::is_canonical_pm_worktree(worktree)
        || crate::pm_registry::pm_worktree_for_runtime_dir(worktree).is_some();
    let is_overall_pm = is_pm && crate::overall_pm::is_home_worktree(worktree);
    let hook_bin = regenerate_managed_hook_configs_for_targets(
        worktree,
        targets,
        codex_hook_discovery_mode,
        optional,
    )?;
    let policy = match crate::pm_registry::pm_worktree_for_runtime_dir(worktree) {
        Some(repository) if !is_overall_pm => pm_project_policy(&repository)?,
        _ => String::new(),
    };
    for &target in targets {
        generate_coordination_guidance_for(worktree, target).map_err(|error| {
            io::Error::other(format!(
                "failed to generate {target:?} coordination skill: {error}"
            ))
        })?;
        if is_pm {
            let scope = pm_guidance_scope(worktree);
            if is_overall_pm {
                generate_overall_pm_guidance(worktree, target)
            } else if policy.is_empty() {
                generate_pm_guidance_for(worktree, target, &scope)
            } else {
                gwt_skills::pm_guidance::generate_pm_guidance_with_policy(
                    &worktree.join(target.skills_root()),
                    target,
                    &policy,
                    &scope,
                )
            }
            .map_err(|error| {
                io::Error::other(format!("failed to generate {target:?} PM skill: {error}"))
            })?;
        }
    }
    Ok(hook_bin)
}

/// Which tool gwt could not connect to a project, so the reason shows on that
/// tool's row (tools-and-accounts FR-030).
#[derive(Debug, thiserror::Error)]
#[error("{message}")]
struct HookConfigError {
    tool: &'static str,
    message: String,
}

fn hook_config_error(tool: &'static str, message: String) -> io::Error {
    io::Error::other(HookConfigError { tool, message })
}

/// The tool a failed regeneration was about, when it was about one.
pub fn hook_config_error_tool(error: &io::Error) -> Option<&'static str> {
    error
        .get_ref()?
        .downcast_ref::<HookConfigError>()
        .map(|error| error.tool)
}

pub fn regenerate_existing_managed_hook_configs(worktree: &Path) -> io::Result<()> {
    if crate::pm_registry::is_canonical_pm_worktree(worktree) {
        return refresh_managed_gwt_assets_for_pm_worktree(worktree);
    }
    with_managed_asset_lock(worktree, || {
        // #4339: a worktree created before gwt owned `core.hooksPath` still has
        // an empty hook directory. Self-heal is the route that reaches those
        // worktrees without waiting for a relaunch.
        gwt_skills::materialize_managed_git_hooks(worktree).map_err(|error| {
            io::Error::other(format!("failed to materialize managed git hooks: {error}"))
        })?;
        let targets = detect_existing_managed_asset_targets(worktree);
        regenerate_managed_hook_configs_for_targets(
            worktree,
            &targets,
            MANAGED_CODEX_HOOK_DISCOVERY_MODE,
            &[],
        )
        .map(|_| ())
    })
}

/// Regenerate the managed hook configs, returning the fallback binary they were
/// generated with (`None` when there was nothing to generate).
fn regenerate_managed_hook_configs_for_targets(
    worktree: &Path,
    targets: &[ManagedAssetTarget],
    codex_hook_discovery_mode: CodexHookDiscoveryMode,
    optional: &[ManagedAssetTarget],
) -> io::Result<Option<String>> {
    if targets.is_empty() {
        return Ok(None);
    }
    let (_hook_bin_guard, hook_bin) = install_hook_bin_override()?;
    if targets.contains(&ManagedAssetTarget::ClaudeCode) {
        let result = generate_settings_local(worktree).map_err(|error| {
            hook_config_error(
                "claude",
                format!("failed to regenerate Claude hook settings: {error}"),
            )
        });
        let result = result.map(|write| crate::hook_ledger::settle(&[write]));
        settle_hook_config(worktree, ManagedAssetTarget::ClaudeCode, optional, result)?;
    }
    if targets.contains(&ManagedAssetTarget::Codex) {
        // The workspace-home copy of `.codex/hooks.json` resolves to the main
        // checkout for every linked worktree, so this one write is shared.
        let result = with_shared_repo_asset_lock(worktree, || {
            let writes = generate_codex_hooks_for_mode(worktree, codex_hook_discovery_mode)
                .map_err(|error| {
                    hook_config_error(
                        "codex",
                        format!("failed to regenerate Codex hook settings: {error}"),
                    )
                })?;
            crate::hook_ledger::settle(&writes);
            for path in gwt_skills::codex_hooks_paths_for_codex_discovery(
                worktree,
                CodexHookDiscoveryMode::Both,
            )
            .into_iter()
            .filter(|path| path.exists())
            {
                tracing::info!(
                    writer_pid = std::process::id(),
                    writer_executable = ?std::env::current_exe().ok(),
                    worktree = %worktree.display(),
                    destination = %path.display(),
                    fallback = %gwt_skills::settings_local::sanitize_hook_bin_for_config_path(&path, &hook_bin),
                    "regenerated managed Codex hooks"
                );
            }
            Ok(())
        });
        settle_hook_config(worktree, ManagedAssetTarget::Codex, optional, result)?;
    }
    if targets.contains(&ManagedAssetTarget::OpenCode) {
        let result = generate_opencode_hooks(worktree).map_err(|error| {
            io::Error::other(format!(
                "failed to regenerate OpenCode hook settings: {error}"
            ))
        });
        settle_hook_config(worktree, ManagedAssetTarget::OpenCode, optional, result)?;
    }
    if targets.contains(&ManagedAssetTarget::OpenClaw) {
        let result = generate_openclaw_hooks(worktree).map_err(|error| {
            io::Error::other(format!(
                "failed to regenerate OpenClaw hook settings: {error}"
            ))
        });
        settle_hook_config(worktree, ManagedAssetTarget::OpenClaw, optional, result)?;
    }
    if targets.contains(&ManagedAssetTarget::Hermes) {
        let result = generate_hermes_hooks(worktree).map_err(|error| {
            io::Error::other(format!(
                "failed to regenerate Hermes hook settings: {error}"
            ))
        });
        settle_hook_config(worktree, ManagedAssetTarget::Hermes, optional, result)?;
    }
    if targets.contains(&ManagedAssetTarget::Antigravity) {
        let result = gwt_skills::generate_antigravity_plugin(worktree).map_err(|error| {
            io::Error::other(format!(
                "failed to regenerate the plugin for Antigravity CLI: {error}"
            ))
        });
        settle_hook_config(worktree, ManagedAssetTarget::Antigravity, optional, result)?;
    }
    Ok(Some(hook_bin))
}

/// Whether gwt's checks on commands, and its reports of what an agent is
/// doing, reach this tool. The others run without any of gwt's hooks.
pub fn has_managed_hooks(agent_id: &AgentId) -> bool {
    managed_targets_for_agent(agent_id).is_some()
}

/// A launch does not run the hooks of another tool, so their broken settings
/// file is reported and left as it is instead of stopping the launch.
fn settle_hook_config(
    worktree: &Path,
    target: ManagedAssetTarget,
    optional: &[ManagedAssetTarget],
    result: io::Result<()>,
) -> io::Result<()> {
    let Err(error) = result else {
        return Ok(());
    };
    if !optional.contains(&target) {
        return Err(error);
    }
    tracing::warn!(worktree = %worktree.display(), %error, "another tool's hooks were not refreshed");
    let record = gwt_core::error_ledger::ErrorRecord::new(
        gwt_core::error_ledger::ErrorKind::HookFailure,
        error.to_string(),
        gwt_core::error_ledger::ErrorTarget {
            project_root: Some(worktree.display().to_string()),
            ..Default::default()
        },
    )
    // The launch went on, so its health is not that of a failed hook.
    .with_context([("fail_open".to_string(), "true".to_string())].into());
    if let Err(error) = gwt_core::error_ledger::record(record) {
        tracing::warn!(%error, "error ledger append failed");
    }
    Ok(())
}

fn managed_targets_for_agent(agent_id: &AgentId) -> Option<ManagedAssetTarget> {
    match agent_id {
        AgentId::ClaudeCode => Some(ManagedAssetTarget::ClaudeCode),
        AgentId::Codex => Some(ManagedAssetTarget::Codex),
        AgentId::OpenCode => Some(ManagedAssetTarget::OpenCode),
        AgentId::OpenClaw => Some(ManagedAssetTarget::OpenClaw),
        AgentId::Hermes => Some(ManagedAssetTarget::Hermes),
        AgentId::GrokBuild => Some(ManagedAssetTarget::ClaudeCode),
        AgentId::Antigravity => Some(ManagedAssetTarget::Antigravity),
        // Issues #9054, #9072: Muse Code, Qwen Code and ZCode hooks are
        // not verified yet.
        AgentId::Copilot
        | AgentId::MuseCode
        | AgentId::QwenCode
        | AgentId::ZCode
        | AgentId::Custom(_) => None,
    }
}

/// Targets a launch refresh must write: the launched provider plus every
/// managed provider surface the worktree already carries (#3233). Writing only
/// the launched provider left an existing mirror (e.g. `.codex/skills`) frozen
/// at whatever the previous build materialized, so a bundle asset added since
/// then appeared on one side only and broke `.claude` / `.codex` parity.
fn refresh_targets_for_agent(worktree: &Path, agent_id: &AgentId) -> Vec<ManagedAssetTarget> {
    // An agent with no managed surface of its own (Copilot, custom agents, …) still
    // launches inside a worktree whose existing `.claude` / `.codex` surfaces
    // must not be left frozen, so start from the optional primary instead of
    // returning early.
    let mut targets: Vec<ManagedAssetTarget> =
        managed_targets_for_agent(agent_id).into_iter().collect();
    for existing in detect_existing_managed_asset_targets(worktree) {
        push_existing_target(&mut targets, true, existing);
    }
    targets
}

fn detect_existing_managed_asset_targets(worktree: &Path) -> Vec<ManagedAssetTarget> {
    let mut targets = Vec::new();
    push_existing_target(
        &mut targets,
        worktree.join(".claude").exists()
            || worktree.join(".claude/skills").exists()
            || worktree.join(".claude/commands").exists()
            || worktree.join(".claude/settings.local.json").exists(),
        ManagedAssetTarget::ClaudeCode,
    );
    push_existing_target(
        &mut targets,
        worktree.join(".codex").exists()
            || worktree.join(".codex/skills").exists()
            || worktree.join(".codex/hooks.json").exists(),
        ManagedAssetTarget::Codex,
    );
    push_existing_target(
        &mut targets,
        worktree.join(".gwt/opencode").exists(),
        ManagedAssetTarget::OpenCode,
    );
    push_existing_target(
        &mut targets,
        worktree.join(".gwt/openclaw").exists(),
        ManagedAssetTarget::OpenClaw,
    );
    push_existing_target(
        &mut targets,
        worktree.join(".gwt/hermes").exists(),
        ManagedAssetTarget::Hermes,
    );
    push_existing_target(
        &mut targets,
        worktree.join(".agents/plugins/gwt").exists(),
        ManagedAssetTarget::Antigravity,
    );
    targets
}

fn push_existing_target(
    targets: &mut Vec<ManagedAssetTarget>,
    exists: bool,
    target: ManagedAssetTarget,
) {
    if exists && !targets.contains(&target) {
        targets.push(target);
    }
}

/// The fallback binary a managed hook command embeds when a launch did not
/// inject `GWT_BIN_PATH`.
///
/// #3967: this is the one answer generation and Codex trust pre-registration
/// must share. It is pinned to the current thread only while materialization
/// runs, so anything that needs it afterwards asks here rather than deriving a
/// second answer of its own — gwt-skills' library fallback resolves a gwt
/// started from a checkout build to `target/debug/gwtd`, which
/// `sanitize_hook_bin_for_config_path` then reduces to the bare `gwtd`, while
/// this resolver skips build outputs and pins the installed absolute path.
pub fn managed_hook_bin() -> io::Result<String> {
    if let Some(hook_bin) = gwt_skills::settings_local::hook_bin_override() {
        return Ok(hook_bin);
    }
    if let Some(hook_bin) = gwt_core::env::var_os("GWT_HOOK_BIN")
        .filter(|value| !value.is_empty())
        .map(|value| value.to_string_lossy().into_owned())
    {
        return Ok(hook_bin);
    }
    Ok(resolve_public_gwt_bin_path()?
        .to_string_lossy()
        .into_owned())
}

/// Pin the fallback binary generated hook commands embed, and report it.
fn install_hook_bin_override() -> io::Result<(gwt_skills::settings_local::ScopedHookBin, String)> {
    let hook_bin = managed_hook_bin()?;
    let guard = gwt_skills::settings_local::ScopedHookBin::set(&hook_bin);
    Ok((guard, hook_bin))
}

pub fn resolve_public_gwt_bin_path() -> io::Result<PathBuf> {
    let current_exe = std::env::current_exe()
        .map_err(|error| io::Error::other(format!("current_exe: {error}")))?;
    Ok(resolve_public_gwt_bin_with_lookup(
        &current_exe,
        crate::cli::gwtd_resolver::hook_binary_on_path,
    ))
}

pub fn resolve_public_gwt_bin_with_lookup(
    current_exe: &Path,
    lookup: impl FnOnce(&str) -> Option<PathBuf>,
) -> PathBuf {
    resolve_public_gwt_bin_with_candidates(
        current_exe,
        default_installed_candidates(None),
        lookup,
        |candidate| candidate.is_file(),
    )
}

fn resolve_public_gwt_bin_with_candidates(
    current_exe: &Path,
    installed_candidates: impl IntoIterator<Item = PathBuf>,
    lookup: impl FnOnce(&str) -> Option<PathBuf>,
    is_file: impl Fn(&Path) -> bool,
) -> PathBuf {
    if let Some(candidate) = installed_candidates
        .into_iter()
        .find(|candidate| is_stable_hook_binary(candidate) && is_file(candidate))
    {
        return candidate;
    }

    if is_named_gwtd_binary(current_exe) && is_stable_hook_binary(current_exe) {
        return current_exe.to_path_buf();
    }

    if is_named_gwt_binary(current_exe) && is_stable_hook_binary(current_exe) {
        if let Some(candidate) = sibling_daemon_binary(current_exe)
            .filter(|candidate| is_stable_hook_binary(candidate) && is_file(candidate))
        {
            return candidate;
        }
    }

    if let Some(candidate) = lookup(INTERNAL_DAEMON_BINARY_NAME)
        .filter(|candidate| !same_path(candidate, current_exe) && is_stable_hook_binary(candidate))
    {
        return candidate;
    }

    PathBuf::from(INTERNAL_DAEMON_BINARY_NAME)
}

fn strip_windows_exe_suffix(value: &str) -> &str {
    value
        .rsplit_once('.')
        .filter(|(_, ext)| ext.eq_ignore_ascii_case("exe"))
        .map(|(stem, _)| stem)
        .unwrap_or(value)
}

fn is_named_gwt_binary(path: &Path) -> bool {
    normalized_path_segments(path)
        .into_iter()
        .next_back()
        .map(|value| strip_windows_exe_suffix(&value).to_string())
        .is_some_and(|value| value.eq_ignore_ascii_case(GUI_FRONT_DOOR_BINARY_NAME))
}

fn is_named_gwtd_binary(path: &Path) -> bool {
    normalized_path_segments(path)
        .into_iter()
        .next_back()
        .map(|value| strip_windows_exe_suffix(&value).to_string())
        .is_some_and(|value| value.eq_ignore_ascii_case(INTERNAL_DAEMON_BINARY_NAME))
}

fn is_bunx_temp_executable(path: &Path) -> bool {
    normalized_path_segments(path)
        .into_iter()
        .any(|segment| segment.starts_with("bunx-"))
}

/// Whether `path` is a gwt build output
/// (`<target-dir>/[<triple>/]{debug,release}/gwt[d]`, any `CARGO_TARGET_DIR`).
///
/// #3567: the hook generator asks the same question when it decides whether a
/// resolved binary may be written into another worktree's config, so both sides
/// share one implementation and cannot drift apart.
pub(crate) fn is_worktree_local_build_binary(path: &Path) -> bool {
    gwt_skills::build_output_owner_root(path).is_some()
}

fn is_stable_hook_binary(path: &Path) -> bool {
    !is_bunx_temp_executable(path) && !is_worktree_local_build_binary(path)
}

fn sibling_daemon_binary(path: &Path) -> Option<PathBuf> {
    if !is_named_gwt_binary(path) {
        return None;
    }
    let sibling_name = match path.extension().and_then(|ext| ext.to_str()) {
        Some(ext) if ext.eq_ignore_ascii_case("exe") => {
            format!("{INTERNAL_DAEMON_BINARY_NAME}.exe")
        }
        _ => INTERNAL_DAEMON_BINARY_NAME.to_string(),
    };
    Some(path.with_file_name(sibling_name))
}

fn normalized_path_segments(path: &Path) -> Vec<String> {
    let normalized = path.to_string_lossy().replace('\\', "/");
    normalized
        .split('/')
        .filter(|segment| !segment.is_empty())
        .map(str::to_string)
        .collect()
}

fn same_path(left: &Path, right: &Path) -> bool {
    let left = dunce::canonicalize(left).unwrap_or_else(|_| left.to_path_buf());
    let right = dunce::canonicalize(right).unwrap_or_else(|_| right.to_path_buf());
    left == right
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use gwt_core::test_support::ScopedEnvOverride;

    use super::{
        is_bunx_temp_executable, is_named_gwt_binary, is_named_gwtd_binary,
        is_worktree_local_build_binary, normalized_path_segments,
        resolve_public_gwt_bin_with_candidates, resolve_public_gwt_bin_with_lookup, same_path,
    };

    fn repoint_git(root: &Path, args: &[&str]) -> String {
        let output = gwt_core::process::run_git_logged(args, Some(root)).unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    }

    #[test]
    fn broken_hooks_of_another_tool_do_not_stop_a_launch() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let worktree = temp.path().join("repo");
        std::fs::create_dir_all(worktree.join(".codex")).unwrap();
        repoint_git(&worktree, &["init", "--quiet"]);
        let broken = worktree.join(".codex/hooks.json");
        std::fs::write(&broken, "{\"hooks\": ").unwrap();
        let launch = |agent| super::refresh_managed_gwt_assets_for_agent(&worktree, &agent);
        launch(gwt_agent::AgentId::ClaudeCode).unwrap();
        assert!(worktree.join(".claude/settings.local.json").is_file());
        assert!(
            worktree
                .join(".claude/skills/gwt-coordination/SKILL.md")
                .is_file(),
            "the launched agent still gets its shared guidance"
        );
        assert_eq!(
            std::fs::read_to_string(&broken).unwrap(),
            "{\"hooks\": ",
            "a file nobody could read is left as it is"
        );
        let recorded = gwt_core::error_ledger::list_since(None).unwrap();
        assert_eq!(recorded.len(), 1, "{recorded:?}");
        assert_eq!(recorded[0].context["fail_open"], "true");
        launch(gwt_agent::AgentId::Codex).expect_err("Codex needs these hooks itself");
    }

    /// hook-registration-ownership AC-020 (FR-036): `AGENTS.md` belongs to the
    /// project, also where an earlier gwt left its block in it.
    #[test]
    fn no_registration_or_repair_changes_a_byte_of_agents_md() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let _codex = ScopedEnvOverride::set("CODEX_HOME", temp.path().join("codex-home"));
        let worktree = temp.path().join("repo");
        std::fs::create_dir_all(&worktree).unwrap();
        repoint_git(&worktree, &["init", "--quiet"]);
        let instructions = worktree.join("AGENTS.md");
        let bytes = b"# Rules\r\n\n<!-- BEGIN gwt managed skills -->\n- gwt-old\n\
            <!-- END gwt managed skills -->\n\xff and no last line ending";
        std::fs::write(&instructions, bytes).unwrap();
        let unchanged = |step: &str| {
            assert_eq!(std::fs::read(&instructions).unwrap(), bytes, "{step}");
        };

        for step in ["registration", "registration again"] {
            for agent in [
                gwt_agent::AgentId::ClaudeCode,
                gwt_agent::AgentId::Codex,
                gwt_agent::AgentId::Copilot,
            ] {
                super::refresh_managed_gwt_assets_for_agent(&worktree, &agent).unwrap();
                unchanged(&format!("{step} for {agent:?}"));
            }
            super::refresh_managed_gwt_assets_for_worktree(&worktree).unwrap();
            unchanged(&format!("{step} for every tool"));
        }

        let hooks = [".claude/settings.local.json", ".codex/hooks.json"];
        for relative in hooks {
            std::fs::remove_file(worktree.join(relative)).unwrap();
        }
        super::regenerate_existing_managed_hook_configs(&worktree).unwrap();
        for relative in hooks {
            assert!(worktree.join(relative).is_file(), "{relative} is repaired");
        }
        unchanged("repair");
        super::refresh_existing_managed_gwt_assets_for_worktree(&worktree).unwrap();
        unchanged("refresh of what is there");
    }

    /// common-pm-per-terminal FR-024: the start of the Project Manager's
    /// conversation arrives whole in Codex, and Codex trusts the hook.
    #[test]
    fn the_start_limit_for_codex_stays_in_the_pm_runtime_and_is_trusted() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let worktree = gwt_core::paths::gwt_projects_dir().join("test/pm/worktree");
        std::fs::create_dir_all(&worktree).unwrap();
        repoint_git(&worktree, &["init", "--quiet"]);
        let runtime = worktree.parent().unwrap().join("runtime");
        let hooks = runtime.join(".codex/hooks.json");
        let refresh = || super::refresh_managed_gwt_assets_for_pm_worktree(&worktree).unwrap();
        let limits = || {
            let text = std::fs::read_to_string(&hooks).unwrap();
            let root: serde_json::Value = serde_json::from_str(&text).unwrap();
            let start = &root["hooks"]["SessionStart"][0]["hooks"][0]["additionalContextLimit"];
            (
                text.matches("additionalContextLimit").count(),
                start.as_u64(),
            )
        };
        let trust = || {
            let config = temp.path().join("codex-home/config.toml");
            let report = gwt_skills::register_codex_managed_hook_trust(&runtime, &config).unwrap();
            assert_eq!(report.hooks_need_review_reason(), None);
            assert_eq!(report.trusted_entries.len(), 5);
            report
                .trusted_entries
                .iter()
                .map(|entry| entry.trusted_hash.clone())
                .collect::<Vec<_>>()
        };

        refresh();
        assert_eq!(limits(), (0, None));
        let without = trust();
        super::set_pm_codex_start_context_limit(&worktree, true).unwrap();
        refresh();
        assert_eq!(limits(), (1, Some(10_000)), "a refresh keeps it");
        let with = trust();
        let changed = with.iter().filter(|hash| !without.contains(hash)).count();
        assert_eq!(changed, 1, "only the start is another hook now");
        let settings = std::fs::read_to_string(&hooks).unwrap();
        let known = crate::hook_ledger::observe(
            &hooks,
            &gwt_skills::settings_local::generated_hooks(&serde_json::from_str(&settings).unwrap()),
            |_| false,
        );
        assert_eq!((known.owned, known.unrecorded.len()), (5, 0), "{known:?}");
        super::set_pm_codex_start_context_limit(&worktree, false).unwrap();
        assert_eq!(limits(), (0, None), "an older Codex would not trust it");
        assert_eq!(trust(), without);

        // The hooks of a project are read by every Codex there.
        let project = temp.path().join("repo");
        std::fs::create_dir_all(&project).unwrap();
        repoint_git(&project, &["init", "--quiet"]);
        super::refresh_managed_gwt_assets_for_agent(&project, &gwt_agent::AgentId::Codex).unwrap();
        super::set_pm_codex_start_context_limit(&project, true).unwrap();
        assert!(!std::fs::read_to_string(project.join(".codex/hooks.json"))
            .unwrap()
            .contains("additionalContextLimit"));
    }

    #[test]
    fn pm_runtime_isolates_project_configuration_and_keeps_project_data_readable() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let worktree = gwt_core::paths::gwt_projects_dir().join("test/pm/worktree");
        std::fs::create_dir_all(&worktree).unwrap();
        repoint_git(&worktree, &["init", "--quiet"]);
        for relative in [
            "src/main.rs",
            "README.md",
            "AGENTS.md",
            "CLAUDE.md",
            ".claude/skills/project/SKILL.md",
            ".claude/agents/project.md",
            ".claude/commands/project.md",
            ".codex/skills/project/SKILL.md",
            ".grok/skills/project/SKILL.md",
            ".claude/settings.json",
        ] {
            let path = worktree.join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "PROJECT-ONLY-SENTINEL").unwrap();
        }
        let runtime = worktree.parent().unwrap().join("runtime");
        let (_, initial) = gwt_skills::hook_probe::observe(|| {
            super::refresh_managed_gwt_assets_for_pm_worktree_locked(&worktree).unwrap()
        });
        let (_, launch) = gwt_skills::hook_probe::observe(|| {
            super::refresh_managed_gwt_assets_for_agent(&worktree, &gwt_agent::AgentId::Codex)
                .unwrap()
        });
        let config = dunce::canonicalize(runtime.join(".codex/hooks.json")).unwrap();
        for (calls, writes) in [(&initial, 1), (&launch, 0)] {
            let count = |label| {
                calls
                    .iter()
                    .filter(|(kind, path)| *kind == label && path == &config)
                    .count()
            };
            assert_eq!(count("config"), 1, "{calls:?}");
            assert_eq!(count("write"), writes, "{calls:?}");
        }
        assert!(
            runtime.join(".claude/skills/gwt-pm/SKILL.md").is_file(),
            "PM configuration must be materialized outside the project checkout"
        );
        assert!(!runtime.join("AGENTS.md").exists());
        assert!(!runtime.join(".claude/skills/project").exists());
        // Only what gwt says there itself (pm-agent FR-228).
        let settings = std::fs::read_to_string(runtime.join(".claude/settings.json")).unwrap();
        let settings: serde_json::Value = serde_json::from_str(&settings).unwrap();
        assert_eq!(settings, serde_json::json!({"skillOverrides": {}}));
        for relative in ["src/main.rs", "README.md", "AGENTS.md"] {
            assert_eq!(
                std::fs::read_to_string(worktree.join(relative)).unwrap(),
                "PROJECT-ONLY-SENTINEL",
                "AC-5a: project data stays readable"
            );
        }
        // Every tool that can be the PM finds the skill where it looks.
        for target in gwt_skills::ManagedAssetTarget::ALL {
            let skills = runtime.join(target.skills_root());
            for name in ["gwt-pm", "gwt-coordination", "gwt-search"] {
                assert!(skills.join(name).join("SKILL.md").is_file(), "{skills:?}");
            }
            // AC-152: it hands planning and building on.
            for name in ["gwt-plan-spec", "gwt-discussion", "gwt-register-issue"] {
                assert!(!skills.join(name).exists(), "{skills:?}: {name}");
            }
        }
        let openclaw: serde_json::Value = serde_json::from_slice(
            &std::fs::read(runtime.join(".gwt/openclaw/openclaw.json")).unwrap(),
        )
        .unwrap();
        assert!(
            Path::new(openclaw["skills"]["load"]["extraDirs"][0].as_str().unwrap())
                .join("gwt-pm/SKILL.md")
                .is_file(),
            "{openclaw}"
        );
        let skill = runtime.join(".claude/skills/gwt-pm/SKILL.md");
        assert!(!std::fs::read_to_string(&skill)
            .unwrap()
            .contains("PROJECT-ONLY-SENTINEL"));

        // Explicit project-store opt-in uses the same owned generated leaf.
        let prefs = worktree
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("project-state/agents.json");
        std::fs::write(
            &prefs,
            r#"{"settings":{"project_policy_files":["AGENTS.md"]}}"#,
        )
        .unwrap();
        let canonical_worktree = dunce::canonicalize(&worktree).unwrap();
        super::refresh_managed_gwt_assets_for_pm_worktree_locked(&canonical_worktree).unwrap();
        let policy = runtime.join(".claude/skills/gwt-pm/references/project-policy.md");
        assert!(std::fs::read_to_string(&skill)
            .unwrap()
            .contains("](references/project-policy.md)"));
        assert!(std::fs::read_to_string(&policy)
            .unwrap()
            .contains("PROJECT-ONLY-SENTINEL"));
        assert!(!std::fs::symlink_metadata(&skill)
            .unwrap()
            .file_type()
            .is_symlink());
        std::fs::write(&prefs, r#"{"settings":{}}"#).unwrap();
        super::refresh_managed_gwt_assets_for_pm_worktree_locked(&worktree).unwrap();
        assert!(!std::fs::read_to_string(&skill)
            .unwrap()
            .contains("PROJECT-ONLY-SENTINEL"));
        assert!(!policy.exists(), "opt-out removes copied project rules");
        let before = std::fs::read(&skill).unwrap();
        // #4486 AC-11: an opted-in policy file the project does not carry is
        // configuration drift, not a refresh failure. This used to return an
        // error, which left the resident PM unable to start in a repository
        // with no `AGENTS.md` / `CLAUDE.md` at all.
        std::fs::write(
            &prefs,
            r#"{"settings":{"project_policy_files":["missing.md"]}}"#,
        )
        .unwrap();
        super::refresh_managed_gwt_assets_for_pm_worktree_locked(&worktree)
            .expect("an absent opted-in policy file must not fail the PM refresh");
        assert_eq!(
            std::fs::read(&skill).unwrap(),
            before,
            "skipping an absent opt-in leaves the owned runtime leaf policy-free"
        );
        // A read failure that is *not* absence still fails the refresh and still
        // rolls the owned leaf back — opting into a directory reads as an error
        // on every platform, and none of them report it as NotFound.
        std::fs::create_dir_all(worktree.join("policy-dir")).unwrap();
        std::fs::write(
            &prefs,
            r#"{"settings":{"project_policy_files":["policy-dir"]}}"#,
        )
        .unwrap();
        let stale_skill = runtime.join(".claude/skills/gwt-execute/legacy.txt");
        std::fs::create_dir_all(stale_skill.parent().unwrap()).unwrap();
        std::fs::write(&stale_skill, "previous implementation skill").unwrap();
        assert!(super::refresh_managed_gwt_assets_for_pm_worktree_locked(&worktree).is_err());
        assert_eq!(
            std::fs::read_to_string(stale_skill).unwrap(),
            "previous implementation skill",
            "failed refresh restores the entire pruned implementation subtree"
        );
        assert_eq!(
            std::fs::read(&skill).unwrap(),
            before,
            "failed opt-in refresh rolls back the owned runtime leaf"
        );
        repoint_git(&worktree, &["config", "core.hooksPath", ".husky/_"]);
        seed_repoint_collision(&worktree, ".husky/commit-msg", "#!/bin/sh\nexit 0\n");
        let hook = worktree.join(".husky/_/commit-msg");
        let prior_hook = "# gwt-managed-git-hook\n# previous version\n";
        seed_repoint_collision(&worktree, ".husky/_/commit-msg", prior_hook);
        let snapshot = super::PmManagedAssetSnapshot::capture(&runtime).unwrap();
        gwt_skills::materialize_managed_git_hooks(&worktree).unwrap();
        assert_ne!(std::fs::read_to_string(&hook).unwrap(), prior_hook);
        snapshot.restore().unwrap();
        assert_eq!(
            std::fs::read_to_string(&hook).unwrap(),
            prior_hook,
            "runtime rollback must include the canonical Git hook owned leaves"
        );
    }

    /// skill-system-and-hooks AC-928: a session that reads its skills while
    /// gwt refreshes them always finds each file, and always a whole one.
    #[test]
    fn a_session_reads_whole_skills_throughout_a_refresh() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let pm = gwt_core::paths::gwt_projects_dir().join("test/pm/worktree");
        let task = temp.path().join("task");
        for worktree in [&pm, &task] {
            std::fs::create_dir_all(worktree).unwrap();
            repoint_git(worktree, &["init", "--quiet"]);
        }
        std::fs::write(pm.join("AGENTS.md"), "PROJECT RULES").unwrap();
        let state = pm.parent().unwrap().parent().unwrap().join("project-state");
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(
            state.join("agents.json"),
            r#"{"settings":{"project_policy_files":["AGENTS.md"]}}"#,
        )
        .unwrap();
        let refresh = || {
            for worktree in [&pm, &task] {
                super::refresh_managed_gwt_assets_for_agent(
                    worktree,
                    &gwt_agent::AgentId::ClaudeCode,
                )
                .unwrap();
            }
        };
        refresh();
        let skills = pm.parent().unwrap().join("runtime/.claude/skills");
        let files = [
            skills.join("gwt-pm/SKILL.md"),
            skills.join("gwt-pm/references/resident-loop.md"),
            skills.join("gwt-pm/references/project-policy.md"),
            skills.join("gwt-coordination/SKILL.md"),
            skills.join("gwt-search/SKILL.md"),
            task.join(".claude/skills/gwt-coordination/SKILL.md"),
            task.join(".claude/skills/gwt-execute/SKILL.md"),
        ]
        .map(|path| {
            let whole = std::fs::read(&path).unwrap();
            (path, whole)
        });
        // Each refresh has these to put back, as after an update of gwt.
        let older = [
            skills.join("gwt-search/SKILL.md"),
            task.join(".claude/skills/gwt-execute/SKILL.md"),
        ];
        struct StopReader<'a>(&'a std::sync::atomic::AtomicBool);
        impl Drop for StopReader<'_> {
            fn drop(&mut self) {
                self.0.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }
        let done = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            let reader = scope.spawn(|| {
                let mut odd = std::collections::BTreeSet::new();
                while !done.load(std::sync::atomic::Ordering::Relaxed) {
                    for (path, whole) in &files {
                        match gwt_skills::asset_io::read(path) {
                            Ok(read) if read == *whole || read == b"older" => {}
                            Ok(read) => {
                                odd.insert(format!("{}: {} bytes", path.display(), read.len()));
                            }
                            Err(error) => {
                                odd.insert(error.to_string());
                            }
                        }
                    }
                }
                odd
            });
            {
                // Also when a refresh fails, or the reader would never end.
                let _stop = StopReader(&done);
                for _ in 0..5 {
                    for path in &older {
                        gwt_core::atomic_file::write_atomic(path, b"older").unwrap();
                    }
                    refresh();
                }
            }
            assert_eq!(reader.join().unwrap(), std::collections::BTreeSet::new());
        });
    }

    #[cfg(unix)]
    #[test]
    fn pm_snapshot_does_not_capture_project_owned_nodes() {
        let (_temp, worktree, _) = repoint_fixture(&[("fixture.txt", "incoming")]);
        let project_path = worktree.join(".claude/agents/project.md");
        std::fs::create_dir_all(project_path.parent().unwrap()).unwrap();
        std::fs::write(&project_path, "project before").unwrap();
        // Issue #4891: what this node is for is `capture`'s non-regular-file
        // branch (`!metadata.file_type().is_file()`), reached through the parent
        // `.claude/agents/` shares with the project-owned file above. A
        // `UnixListener` stood here, and its path is bounded by the OS
        // `sun_path` limit (104 bytes on macOS), which the fixture's own
        // `/private/var/folders/.../T/.tmpXXXXXX/...` prefix already exhausts —
        // so the test passed or failed on how long `TMPDIR` happened to be, and
        // failed under the one the canonical verification actually uses. A FIFO
        // carries no path limit and is likewise neither a regular file, nor a
        // directory, nor a symlink, so the branch under test is unchanged.
        let fifo_path = project_path.with_extension("fifo");
        let fifo_cstr = std::ffi::CString::new(fifo_path.as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(
            unsafe { libc::mkfifo(fifo_cstr.as_ptr(), 0o600) },
            0,
            "mkfifo {}: {}",
            fifo_path.display(),
            std::io::Error::last_os_error()
        );
        assert!(
            !std::fs::symlink_metadata(&fifo_path)
                .unwrap()
                .file_type()
                .is_file(),
            "the fixture node must be a non-regular file for this test to exercise anything"
        );
        let managed_path = worktree.join(".claude/settings.local.json");
        std::fs::write(&managed_path, "managed before").unwrap();
        repoint_git(&worktree, &["config", "core.hooksPath", ".git-hooks/_"]);
        seed_repoint_collision(&worktree, ".git-hooks/pre-commit", "echo project hook");
        let hook_path = worktree.join(".git-hooks/_/pre-commit");
        let hook_before = "# gwt-managed-git-hook\n# previous generated hook\n";
        seed_repoint_collision(&worktree, ".git-hooks/_/pre-commit", hook_before);
        seed_repoint_collision(&worktree, ".claude/hooks/scripts/gwt-old.sh", "old script");
        let snapshot = super::PmManagedAssetSnapshot::capture(&worktree).unwrap();
        assert!(
            snapshot
                .entries
                .iter()
                .all(|entry| !project_path.starts_with(&entry.target)),
            "project-owned nodes must not be captured through a shared parent"
        );
        assert!(snapshot
            .entries
            .iter()
            .any(|entry| entry.target == hook_path));
        gwt_skills::distribute_to_worktree(&worktree).unwrap();
        gwt_skills::materialize_managed_git_hooks(&worktree).unwrap();
        std::fs::write(&project_path, "project after").unwrap();
        std::fs::write(&managed_path, "managed after").unwrap();
        snapshot.restore().unwrap();
        assert_eq!(
            std::fs::read_to_string(project_path).unwrap(),
            "project after"
        );
        assert_eq!(
            std::fs::read_to_string(managed_path).unwrap(),
            "managed before"
        );
        assert_eq!(std::fs::read_to_string(hook_path).unwrap(), hook_before);
        assert_eq!(
            std::fs::read_to_string(worktree.join(".claude/hooks/scripts/gwt-old.sh")).unwrap(),
            "old script"
        );
        assert!(
            fifo_path.exists(),
            "restore must leave the project-owned non-regular node in place"
        );
        assert!(!worktree.join(".codex").exists());
    }

    #[cfg(unix)]
    #[test]
    fn pm_snapshot_preserves_project_and_hermes_symlinks_verbatim() {
        let (_temp, worktree, _) = repoint_fixture(&[("fixture.txt", "incoming")]);
        let sentinel = worktree.join("shared/agent.md");
        std::fs::create_dir_all(sentinel.parent().unwrap()).unwrap();
        std::fs::write(&sentinel, "project agent content").unwrap();
        let links = [
            (".claude/agents/planner", "../../shared/agent.md"),
            (".codex/skills/unity-tools", "../missing-skills"),
            (".gwt/hermes/.env", "/outside/hermes/.env"),
            (".gwt/hermes/auth.json", "../../credentials/auth.json"),
        ];
        for (relative, target) in links {
            let path = worktree.join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(target, path).unwrap();
        }
        repoint_git(&worktree, &["config", "core.hooksPath", ".husky/_"]);
        std::fs::create_dir_all(worktree.join(".husky/_")).unwrap();
        std::fs::write(worktree.join(".husky/pre-commit"), "echo tracked hook").unwrap();
        for name in ["pre-commit", ".gitignore"] {
            std::os::unix::fs::symlink(&sentinel, worktree.join(".husky/_").join(name)).unwrap();
        }
        let snapshot = super::PmManagedAssetSnapshot::capture(&worktree).unwrap();
        // Rollback preserves project links and recovers credential links verbatim.
        std::fs::remove_file(worktree.join(links[2].0)).unwrap();
        snapshot.restore().unwrap();
        gwt_skills::materialize_managed_git_hooks(&worktree).unwrap();
        for name in ["pre-commit", ".gitignore"] {
            assert_eq!(
                std::fs::read_link(worktree.join(".husky/_").join(name)).unwrap(),
                sentinel
            );
        }
        for (relative, target) in links {
            assert_eq!(
                std::fs::read_link(worktree.join(relative)).unwrap(),
                Path::new(target)
            );
        }
        assert_eq!(
            std::fs::read_to_string(sentinel).unwrap(),
            "project agent content"
        );
    }

    #[cfg(unix)]
    #[test]
    fn pm_refresh_rejects_managed_write_and_prune_symlinks_before_mutation() {
        let mut paths = vec![
            ".codex/skills/gwt-execute/SKILL.md",
            ".claude/commands/gwt-execute.md",
            ".claude/hooks/scripts/gwt-retired.sh",
            ".gwt/opencode/plugins",
        ];
        let probe = tempfile::tempdir().unwrap();
        std::fs::create_dir(probe.path().join("GWT-case")).unwrap();
        if probe.path().join("gwt-case").exists() {
            paths.push(".codex/skills/GWT-execute");
        }
        for relative in paths {
            let temp = tempfile::tempdir().unwrap();
            let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
            let worktree = gwt_core::paths::gwt_projects_dir().join("test/pm/worktree");
            std::fs::create_dir_all(&worktree).unwrap();
            repoint_git(&worktree, &["init", "--quiet"]);
            let outside = temp.path().join("outside");
            std::fs::create_dir(&outside).unwrap();
            let sentinel = outside.join("sentinel");
            std::fs::write(&sentinel, "user content").unwrap();
            let runtime =
                crate::pm_registry::ensure_pm_runtime_dir_for_pm_worktree(&worktree).unwrap();
            let path = runtime.join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(&outside, &path).unwrap();
            let error = super::refresh_managed_gwt_assets_for_pm_worktree_locked(&worktree)
                .expect_err("managed indirection must fail before refresh")
                .to_string();
            assert!(!runtime.join(".claude/settings.local.json").exists());
            assert!(
                error.contains("write") || error.contains("prune"),
                "{error}"
            );
            assert!(
                error.to_lowercase().contains(&relative.to_lowercase()),
                "{error}"
            );
            assert_eq!(std::fs::read_to_string(sentinel).unwrap(), "user content");
            assert_eq!(std::fs::read_link(path).unwrap(), outside);
        }
    }

    struct RepointFixture {
        // Restore the previous thread-local home before deleting its directory.
        _home: gwt_core::test_support::ScopedGwtHome,
        temp: tempfile::TempDir,
    }

    impl RepointFixture {
        fn path(&self) -> &Path {
            self.temp.path()
        }
    }

    fn repoint_fixture(incoming: &[(&str, &str)]) -> (RepointFixture, PathBuf, String) {
        let temp = tempfile::tempdir().unwrap();
        let home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let worktree = temp.path().join("pm/worktree");
        std::fs::create_dir_all(&worktree).unwrap();
        repoint_git(&worktree, &["init", "--quiet"]);
        repoint_git(&worktree, &["config", "user.name", "Test"]);
        repoint_git(&worktree, &["config", "user.email", "test@example.com"]);
        repoint_git(
            &worktree,
            &["commit", "--quiet", "--allow-empty", "-m", "base"],
        );
        let base = repoint_git(&worktree, &["rev-parse", "HEAD"]);
        for (path, bytes) in incoming {
            let path = worktree.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
        repoint_git(&worktree, &["add", "."]);
        repoint_git(&worktree, &["commit", "--quiet", "-m", "incoming"]);
        let target = repoint_git(&worktree, &["rev-parse", "HEAD"]);
        repoint_git(&worktree, &["checkout", "--quiet", "--detach", &base]);
        (RepointFixture { _home: home, temp }, worktree, target)
    }

    #[test]
    fn shared_asset_lock_is_the_same_exclusive_file_across_homes() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        repoint_git(&repo, &["init", "--quiet"]);
        let first_home = temp.path().join("real-home");
        let second_home = temp.path().join("fresh-home");
        let _home = gwt_core::test_support::ScopedGwtHome::set(&first_home);
        let shared_path = super::shared_repo_asset_lock_path(&repo);
        let local_path = super::managed_asset_lock_path(&repo);
        super::with_shared_repo_asset_lock(&repo, || {
            let _fresh_home = gwt_core::test_support::ScopedGwtHome::set(&second_home);
            let contender_path = super::shared_repo_asset_lock_path(&repo);
            assert_eq!(contender_path, shared_path);
            assert_ne!(super::managed_asset_lock_path(&repo), local_path);
            let contender = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(contender_path)?;
            let error = fs2::FileExt::try_lock_exclusive(&contender)
                .expect_err("different HOME writers must contend on the shared asset lock");
            assert!(gwt_core::operation_deadline::is_lock_contended(&error));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn repoint_fixture_keeps_home_isolated_until_drop() {
        let outer = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(outer.path());
        let (fixture, worktree, _) = repoint_fixture(&[("fixture.txt", "incoming")]);
        assert_eq!(gwt_core::paths::gwt_home(), fixture.path().join(".gwt"));
        assert!(super::managed_asset_lock_path(&worktree).starts_with(fixture.path()));
        drop(fixture);
        assert_eq!(gwt_core::paths::gwt_home(), outer.path().join(".gwt"));
    }

    fn seed_repoint_collision(worktree: &Path, path: &str, bytes: &str) {
        let path = worktree.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn pm_repoint_transaction_preserves_ignored_managed_bytes_outside_checkout() {
        let asset = ".claude/skills/gwt-execute/SKILL.md";
        let (temp, worktree, target) = repoint_fixture(&[(asset, "incoming")]);
        seed_repoint_collision(&worktree, asset, "old generated bytes");
        seed_repoint_collision(&worktree, "user.txt", "user work");
        std::fs::write(worktree.join(".git/info/exclude"), ".claude/\n").unwrap();
        super::with_pm_repoint_transaction(&worktree, &target, || {
            assert!(!worktree.join(asset).exists());
            repoint_git(&worktree, &["checkout", "--quiet", "--detach", &target]);
            Ok(())
        })
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(worktree.join(asset)).unwrap(),
            "incoming"
        );
        assert_eq!(
            std::fs::read_to_string(worktree.join("user.txt")).unwrap(),
            "user work"
        );
        let backups = temp.path().join("project-state/pm-repoint-backups");
        let backup = std::fs::read_dir(backups)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert_eq!(
            std::fs::read_to_string(backup.join(asset)).unwrap(),
            "old generated bytes"
        );
    }

    #[test]
    fn pm_repoint_transaction_restores_on_callback_failure_without_overwriting_new_content() {
        let asset = ".codex/skills/gwt-execute/SKILL.md";
        let (_temp, worktree, target) = repoint_fixture(&[(asset, "incoming")]);
        seed_repoint_collision(&worktree, asset, "original");
        let error = super::with_pm_repoint_transaction::<()>(&worktree, &target, || {
            Err(std::io::Error::other("repoint rejected"))
        })
        .unwrap_err();
        assert!(error.to_string().contains("repoint rejected"));
        assert_eq!(
            std::fs::read_to_string(worktree.join(asset)).unwrap(),
            "original"
        );

        let error = super::with_pm_repoint_transaction::<()>(&worktree, &target, || {
            std::fs::write(worktree.join(asset), "concurrent user edit")?;
            Err(std::io::Error::other("repoint rejected"))
        })
        .unwrap_err();
        assert!(error.to_string().contains("backup"), "{error}");
        assert_eq!(
            std::fs::read_to_string(worktree.join(asset)).unwrap(),
            "concurrent user edit"
        );
    }

    #[test]
    fn pm_repoint_transaction_rejects_user_collision_before_displacing_managed_files() {
        let asset = ".claude/commands/gwt-execute.md";
        let user = ".claude/skills/user/SKILL.md";
        let (_temp, worktree, target) = repoint_fixture(&[(asset, "incoming"), (user, "incoming")]);
        seed_repoint_collision(&worktree, asset, "generated");
        seed_repoint_collision(&worktree, user, "user owned");
        let error = super::with_pm_repoint_transaction::<()>(&worktree, &target, || {
            panic!("must reject before checkout")
        })
        .unwrap_err();
        assert!(error.to_string().contains("user-owned changes"), "{error}");
        assert_eq!(
            std::fs::read_to_string(worktree.join(asset)).unwrap(),
            "generated"
        );
        assert_eq!(
            std::fs::read_to_string(worktree.join(user)).unwrap(),
            "user owned"
        );
    }

    #[test]
    fn pm_repoint_transaction_preserves_unknown_work_history_and_rejects_divergent_incoming_event()
    {
        let legacy = ".gwt/work/events.jsonl";
        let original = " {\"id\":\"event-future\",\"work_item_id\":\"work-future\",\"kind\":\"future-kind\",\"updated_at\":\"2026-09-10T00:00:00Z\",\"extra\":true}\n";
        let (_temp, worktree, target) = repoint_fixture(&[(legacy, "")]);
        seed_repoint_collision(&worktree, legacy, original);
        super::with_pm_repoint_transaction(&worktree, &target, || {
            repoint_git(&worktree, &["checkout", "--quiet", "--detach", &target]);
            Ok(())
        })
        .unwrap();
        let shard = gwt_core::paths::gwt_work_event_shard_path(
            &worktree.join(".gwt/work/events"),
            "event-future",
        );
        assert_eq!(std::fs::read_to_string(shard).unwrap(), original);

        let relative_shard = gwt_core::paths::gwt_work_event_shard_path(
            Path::new(".gwt/work/events"),
            "event-future",
        );
        let divergent = original.replace("true", "false");
        let (_temp, worktree, target) =
            repoint_fixture(&[(legacy, ""), (relative_shard.to_str().unwrap(), &divergent)]);
        seed_repoint_collision(&worktree, legacy, original);
        let error = super::with_pm_repoint_transaction::<()>(&worktree, &target, || {
            panic!("must reject divergent incoming event")
        })
        .unwrap_err();
        assert!(error.to_string().contains("Work history"), "{error}");
        assert_eq!(
            std::fs::read_to_string(worktree.join(legacy)).unwrap(),
            original
        );

        let (_temp, worktree, target) = repoint_fixture(&[(legacy, &divergent)]);
        seed_repoint_collision(&worktree, legacy, original);
        let mut called = false;
        let error = super::with_pm_repoint_transaction(&worktree, &target, || {
            called = true;
            Ok(())
        })
        .expect_err("must reject divergent incoming legacy event before preservation");
        assert!(!called);
        assert!(error.to_string().contains("Work history"), "{error}");
        assert_eq!(
            std::fs::read_to_string(worktree.join(legacy)).unwrap(),
            original
        );
        let canonical = gwt_core::paths::gwt_work_event_shard_path(
            &worktree.join(".gwt/work/events"),
            "event-future",
        );
        assert!(
            !canonical.exists(),
            "divergence must be rejected before publication"
        );

        let flat_shard = Path::new(".gwt/work/events").join(relative_shard.file_name().unwrap());
        let (_temp, worktree, target) =
            repoint_fixture(&[(legacy, ""), (flat_shard.to_str().unwrap(), &divergent)]);
        seed_repoint_collision(&worktree, legacy, original);
        let error = super::with_pm_repoint_transaction::<()>(&worktree, &target, || {
            panic!("must reject divergent incoming flat shard")
        })
        .unwrap_err();
        assert!(error.to_string().contains("Work history"), "{error}");
        assert_eq!(
            std::fs::read_to_string(worktree.join(legacy)).unwrap(),
            original
        );
    }

    #[test]
    fn pm_repoint_transaction_holds_materializer_lock_through_callback() {
        let asset = ".claude/commands/gwt-execute.md";
        let (_temp, worktree, target) = repoint_fixture(&[(asset, "incoming")]);
        seed_repoint_collision(&worktree, asset, "original");
        let identity_root = gwt_git::worktree::main_worktree_root(&worktree).unwrap();
        let identity = gwt_core::repo_hash::compute_path_hash(&identity_root);
        let lock_path = gwt_core::paths::gwt_home()
            .join("locks/managed-assets")
            .join(format!("{identity}.lock"));
        let contender = super::with_pm_repoint_transaction(&worktree, &target, || {
            // Probe the actual lock, not a worker's scheduling delay. Keeping
            // both handles on this thread also preserves the isolated HOME.
            let contender = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&lock_path)?;
            let error = fs2::FileExt::try_lock_exclusive(&contender)
                .expect_err("the transaction must hold the materializer lock during its callback");
            assert!(
                gwt_core::operation_deadline::is_lock_contended(&error),
                "{error}"
            );
            assert!(!worktree.join(asset).exists());
            Ok(contender)
        })
        .unwrap();
        fs2::FileExt::try_lock_exclusive(&contender)
            .expect("the transaction must release the materializer lock after its callback");
        fs2::FileExt::unlock(&contender).unwrap();
    }

    #[test]
    #[ignore = "load worker controlled by scripts/test-managed-assets-lock-stress.py"]
    fn pm_repoint_transaction_lock_stress_worker() {
        let ready = PathBuf::from(
            std::env::var_os("GWT_MANAGED_ASSETS_STRESS_READY").expect("stress runner ready path"),
        );
        let stop = PathBuf::from(
            std::env::var_os("GWT_MANAGED_ASSETS_STRESS_STOP").expect("stress runner stop path"),
        );
        let mut iterations = 0;
        loop {
            pm_repoint_transaction_holds_materializer_lock_through_callback();
            iterations += 1;
            if iterations == 1 {
                std::fs::write(&ready, b"ready").unwrap();
            }
            // The runner controls lifetime so scheduler delays cannot let a
            // finite background suite finish before the foreground checks.
            if stop.exists() {
                break;
            }
        }
        println!("load worker completed {iterations} lock checks");
    }

    #[test]
    fn pm_repoint_transaction_rejects_work_shard_with_mismatched_event_id() {
        let shard = gwt_core::paths::gwt_work_event_shard_path(
            Path::new(".gwt/work/events"),
            "expected-id",
        );
        let relative = shard.to_str().unwrap();
        let (_temp, worktree, target) = repoint_fixture(&[(relative, "")]);
        let original = "{\"id\":\"different-id\",\"work_item_id\":\"work-future\",\"kind\":\"future-kind\",\"updated_at\":\"2026-09-10T00:00:00Z\"}\n";
        seed_repoint_collision(&worktree, relative, original);
        let error = super::with_pm_repoint_transaction::<()>(&worktree, &target, || {
            panic!("must reject mismatched shard identity")
        })
        .unwrap_err();
        assert!(error.to_string().contains("Work history"), "{error}");
        assert_eq!(
            std::fs::read_to_string(worktree.join(relative)).unwrap(),
            original
        );
    }

    #[cfg(unix)]
    #[test]
    fn pm_repoint_transaction_rejects_symlinked_managed_parent_and_incoming_asset() {
        let asset = ".codex/skills/gwt-execute/SKILL.md";
        let (temp, worktree, target) = repoint_fixture(&[(asset, "incoming")]);
        let outside = temp.path().join("outside");
        seed_repoint_collision(
            &outside,
            "skills/gwt-execute/SKILL.md",
            "outside user bytes",
        );
        std::os::unix::fs::symlink(&outside, worktree.join(".codex")).unwrap();
        let error = super::with_pm_repoint_transaction::<()>(&worktree, &target, || {
            panic!("must reject symlink")
        })
        .unwrap_err();
        assert!(error.to_string().contains("user-owned changes"), "{error}");
        assert_eq!(
            std::fs::read_to_string(outside.join("skills/gwt-execute/SKILL.md")).unwrap(),
            "outside user bytes"
        );

        let (_temp, worktree, target) = repoint_fixture(&[(asset, "incoming")]);
        let base = repoint_git(&worktree, &["rev-parse", "HEAD"]);
        repoint_git(&worktree, &["checkout", "--quiet", "--detach", &target]);
        std::fs::remove_file(worktree.join(asset)).unwrap();
        std::os::unix::fs::symlink("outside-file", worktree.join(asset)).unwrap();
        repoint_git(&worktree, &["add", asset]);
        repoint_git(&worktree, &["commit", "--quiet", "-m", "incoming symlink"]);
        let target = repoint_git(&worktree, &["rev-parse", "HEAD"]);
        repoint_git(&worktree, &["checkout", "--quiet", "--detach", &base]);
        seed_repoint_collision(&worktree, asset, "original");
        let error = super::with_pm_repoint_transaction::<()>(&worktree, &target, || {
            panic!("must reject incoming symlink")
        })
        .unwrap_err();
        assert!(error.to_string().contains("user-owned changes"), "{error}");
        assert_eq!(
            std::fs::read_to_string(worktree.join(asset)).unwrap(),
            "original"
        );
    }

    #[test]
    fn shared_codex_hook_collection_uses_the_process_home() {
        let dir = tempfile::tempdir().unwrap();
        let codex_home = dir.path().join("shared-codex");
        let _codex_home = ScopedEnvOverride::set("CODEX_HOME", &codex_home);
        let worktree = tempfile::tempdir().unwrap();
        gwt_skills::generate_codex_hooks(worktree.path()).unwrap();
        let config = codex_home.join("config.toml");
        let report =
            gwt_skills::register_codex_managed_hook_trust(worktree.path(), &config).unwrap();
        assert!(!report.trusted_entries.is_empty());
        worktree.close().unwrap();

        assert_eq!(
            super::garbage_collect_shared_codex_hook_trust().unwrap(),
            report.trusted_entries.len()
        );
        assert_eq!(super::garbage_collect_shared_codex_hook_trust().unwrap(), 0);
    }

    #[test]
    fn process_stable_codex_config_path_uses_os_default_and_absolute_process_home() {
        let dir = tempfile::tempdir().expect("tempdir");
        let os_user_home = dir.path().join("home");
        let explicit_codex_home = dir.path().join("shared-codex");
        std::fs::create_dir_all(&explicit_codex_home).expect("create explicit Codex home");

        assert_eq!(
            super::process_stable_codex_config_path_with(None, Some(&os_user_home)),
            Some(os_user_home.join(".codex/config.toml"))
        );
        assert_eq!(
            super::process_stable_codex_config_path_with(
                Some(explicit_codex_home.as_os_str()),
                Some(&os_user_home),
            ),
            Some(
                dunce::canonicalize(&explicit_codex_home)
                    .expect("canonical explicit Codex home")
                    .join("config.toml")
            )
        );
    }

    #[test]
    fn process_stable_codex_config_path_rejects_relative_process_home() {
        let dir = tempfile::tempdir().expect("tempdir");

        assert_eq!(
            super::process_stable_codex_config_path_with(
                Some(std::ffi::OsStr::new("relative/codex-home")),
                Some(dir.path()),
            ),
            None,
            "a worktree-relative process CODEX_HOME cannot have one shared lifecycle"
        );
    }

    #[test]
    fn cleanup_ignores_a_process_codex_home_inside_the_removed_worktree() {
        let dir = tempfile::tempdir().expect("tempdir");
        let worktree = dir.path().join("worktree");
        let nested_codex_home = worktree.join(".codex");
        std::fs::create_dir_all(&nested_codex_home).expect("create nested Codex home");
        std::fs::write(nested_codex_home.join("config.toml"), "projects = [\n")
            .expect("write malformed nested config");
        let _codex_home = ScopedEnvOverride::set("CODEX_HOME", &nested_codex_home);

        super::cleanup_worktree_with_codex_project_trust(&worktree, || {
            std::fs::remove_dir_all(&worktree)
        })
        .expect("nested process CODEX_HOME is outside the shared trust lifecycle");

        assert!(!worktree.exists());
    }

    #[cfg(unix)]
    #[test]
    fn cleanup_detects_an_uncreated_nested_codex_home_through_a_symlink_alias() {
        let dir = tempfile::tempdir().expect("tempdir");
        let real_parent = dir.path().join("real");
        let worktree = real_parent.join("worktree");
        std::fs::create_dir_all(&worktree).expect("create real worktree");
        let alias_parent = dir.path().join("alias");
        std::os::unix::fs::symlink(&real_parent, &alias_parent).expect("create parent alias");
        let aliased_codex_home = alias_parent.join("worktree/.codex");
        let _codex_home = ScopedEnvOverride::set("CODEX_HOME", &aliased_codex_home);

        super::cleanup_worktree_with_codex_project_trust(&worktree, || {
            if worktree.join(".codex").exists() {
                return Err(std::io::Error::other(
                    "policy created a config lock inside the deletion target",
                ));
            }
            std::fs::remove_dir_all(&worktree)
        })
        .expect("an aliased uncreated nested Codex home is not shared lifecycle state");

        assert!(!worktree.exists());
    }

    #[test]
    fn a_managed_asset_write_failure_names_its_route_and_its_path() {
        // #4486 AC-6: the reason that reaches `worktree_freshness.failure_reason`
        // has to distinguish the failing path and the failing route (read /
        // backup / write / delete). Before this, a bare `std::io::Error` carried
        // neither, so the reason named only the operation that happened to wrap
        // it ("failed to distribute gwt managed assets: No such file or
        // directory") — enough to know something broke, not enough to know what
        // to fix.
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let worktree = temp.path().join("worktree");
        std::fs::create_dir_all(&worktree).unwrap();
        // `.claude` as a regular file makes every write beneath it fail on every
        // platform, while still being detected as an existing managed target.
        let blocker = worktree.join(".claude");
        std::fs::write(&blocker, b"not a directory").unwrap();

        let error = super::refresh_existing_managed_gwt_assets_for_worktree(&worktree)
            .expect_err("writing beneath a file must fail");
        let message = error.to_string();
        assert!(
            message.contains("managed asset write failed at"),
            "the reason must name the write route, got: {message}"
        );
        assert!(
            message.contains(&blocker.display().to_string()),
            "the reason must name the failing path, got: {message}"
        );
        // The route words are distinguishable, so a reader can tell a write
        // failure from a read, a backup, or a delete.
        for other in ["read failed at", "backup failed at", "delete failed at"] {
            assert!(
                !message.contains(other),
                "a write failure must not also claim {other}, got: {message}"
            );
        }
    }

    #[test]
    fn materialize_into_missing_worktree_fails_with_clear_attribution() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        // #fix: when the launch's worktree was never created (branch/worktree
        // materialization failed), managed-asset materialization must fail fast
        // with a clear, attributed error — NOT the misleading downstream
        // "failed to generate Claude coordination skill: No such file or
        // directory" that points at the skill writer instead of the worktree.
        let missing = std::env::temp_dir()
            .join(format!("gwt-missing-worktree-{}", std::process::id()))
            .join("issue-3206");
        let err = super::refresh_managed_gwt_assets_for_worktree(&missing)
            .expect_err("a missing worktree must error");
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
        let msg = err.to_string();
        assert!(
            msg.contains("worktree is not a ready directory"),
            "error must attribute to the worktree, got: {msg}"
        );
        assert!(
            msg.contains("issue-3206"),
            "error must name the failing worktree path, got: {msg}"
        );
    }

    // SPEC #3245 FR-007: the (re-)materialization asset policy is decided by
    // the structural worktree form (`.intake*` naming), never by ambient env.
    #[test]
    fn worktree_is_ephemeral_is_path_based() {
        let persistent = tempfile::tempdir().expect("worktree");
        assert!(!super::worktree_is_ephemeral(persistent.path()));
        let root = tempfile::tempdir().expect("root");
        let ephemeral = root.path().join(".intake");
        std::fs::create_dir_all(&ephemeral).expect("mk ephemeral");
        assert!(super::worktree_is_ephemeral(&ephemeral));
        let suffixed = root.path().join(".intake-2");
        std::fs::create_dir_all(&suffixed).expect("mk suffixed");
        assert!(super::worktree_is_ephemeral(&suffixed));
    }

    #[test]
    fn bunx_temp_current_exe_prefers_stable_path_gwtd() {
        let current_exe = Path::new(
            r"C:\Users\Example\AppData\Local\Temp\bunx-1234567890-@akiojin\gwt@latest\node_modules\@akiojin\gwt\bin\gwt.exe",
        );
        let stable = PathBuf::from(r"C:\Users\Example\.bun\bin\gwtd.exe");

        let resolved = resolve_public_gwt_bin_with_candidates(
            current_exe,
            Vec::new(),
            |command| {
                assert_eq!(command, "gwtd");
                Some(stable.clone())
            },
            |_| false,
        );

        assert_eq!(resolved, stable);
    }

    #[test]
    fn stable_gwtd_current_exe_is_kept_without_path_lookup() {
        let current_exe = Path::new(r"C:\Users\Example\.bun\bin\gwtd.exe");

        let resolved = resolve_public_gwt_bin_with_candidates(
            current_exe,
            Vec::new(),
            |_command| panic!("stable gwtd binary should not hit PATH lookup"),
            |candidate| candidate == current_exe,
        );

        assert_eq!(resolved, current_exe);
    }

    #[test]
    fn worktree_local_gwtd_current_exe_is_rejected_in_favor_of_stable_path() {
        let current_exe = Path::new("/repo/work/issue-3398/target/debug/gwtd");
        let stable = PathBuf::from("/usr/local/bin/gwtd");

        let resolved = resolve_public_gwt_bin_with_candidates(
            current_exe,
            Vec::new(),
            |command| {
                assert_eq!(command, "gwtd");
                Some(stable.clone())
            },
            |_| false,
        );

        assert_eq!(resolved, stable);
    }

    #[test]
    fn windows_cross_target_gwtd_is_rejected_in_favor_of_stable_path() {
        let current_exe =
            Path::new(r"C:\repo\work\issue-3398\target\x86_64-pc-windows-msvc\release\gwtd.exe");
        let stable = PathBuf::from(r"C:\Program Files\GWT\gwtd.exe");

        let resolved = resolve_public_gwt_bin_with_candidates(
            current_exe,
            Vec::new(),
            |_command| Some(stable.clone()),
            |_| false,
        );

        assert_eq!(resolved, stable);
    }

    #[test]
    fn installed_stable_candidate_wins_over_path() {
        let current_exe = Path::new("/repo/target/debug/gwtd");
        let installed = PathBuf::from("/Applications/GWT.app/Contents/MacOS/gwtd");
        let path = PathBuf::from("/usr/local/bin/gwtd");

        let resolved = resolve_public_gwt_bin_with_candidates(
            current_exe,
            vec![installed.clone()],
            |_command| Some(path),
            |candidate| candidate == installed,
        );

        assert_eq!(resolved, installed);
    }

    #[test]
    fn installed_app_candidate_wins_over_stable_current_executable() {
        let current_exe = Path::new("/usr/local/bin/gwtd");
        let installed = PathBuf::from("/Applications/GWT.app/Contents/MacOS/gwtd");

        let resolved = resolve_public_gwt_bin_with_candidates(
            current_exe,
            vec![installed.clone()],
            |_command| None,
            |candidate| candidate == installed || candidate == current_exe,
        );

        assert_eq!(resolved, installed);
    }

    #[test]
    fn bunx_temp_candidates_are_never_persisted() {
        let current_exe = Path::new(
            r"C:\Users\Example\AppData\Local\Temp\bunx-1234567890-@akiojin\gwt@latest\node_modules\@akiojin\gwt\bin\gwt.exe",
        );
        let path_candidate = PathBuf::from(
            r"C:\Users\Example\AppData\Local\Temp\bunx-2222222222-@akiojin\gwt@latest\node_modules\@akiojin\gwt\bin\gwtd.exe",
        );

        let resolved = resolve_public_gwt_bin_with_lookup(current_exe, |_command| {
            Some(path_candidate.clone())
        });

        assert!(
            !is_bunx_temp_executable(&resolved),
            "temporary bunx paths must not be persisted: {}",
            resolved.display()
        );
        assert!(!is_worktree_local_build_binary(&resolved));
    }

    #[test]
    fn gui_front_door_current_exe_prefers_daemon_sibling_when_path_lookup_is_missing() {
        let temp = tempfile::tempdir().expect("tempdir");
        let executable_name = if cfg!(windows) { "gwt.exe" } else { "gwt" };
        let daemon_name = if cfg!(windows) { "gwtd.exe" } else { "gwtd" };
        let current_exe = temp.path().join("app").join(executable_name);
        let sibling_daemon = current_exe.with_file_name(daemon_name);
        std::fs::create_dir_all(current_exe.parent().expect("current exe parent"))
            .expect("create current exe parent");
        std::fs::write(&current_exe, b"gwt").expect("write current exe fixture");
        std::fs::write(&sibling_daemon, b"gwtd").expect("write sibling daemon fixture");

        let resolved = resolve_public_gwt_bin_with_candidates(
            &current_exe,
            Vec::new(),
            |_command| None,
            |candidate| candidate == sibling_daemon,
        );

        assert_eq!(resolved, sibling_daemon);
    }

    #[test]
    fn stable_gui_front_door_falls_back_to_path_when_daemon_sibling_is_missing() {
        let temp = tempfile::tempdir().expect("tempdir");
        let executable_name = if cfg!(windows) { "gwt.exe" } else { "gwt" };
        let daemon_name = if cfg!(windows) { "gwtd.exe" } else { "gwtd" };
        let current_exe = temp.path().join("app").join(executable_name);
        let path_daemon = temp.path().join("path-bin").join(daemon_name);
        std::fs::create_dir_all(current_exe.parent().expect("current exe parent"))
            .expect("create current exe parent");
        std::fs::create_dir_all(path_daemon.parent().expect("PATH daemon parent"))
            .expect("create PATH daemon parent");
        std::fs::write(&current_exe, b"gwt").expect("write current exe fixture");
        std::fs::write(&path_daemon, b"gwtd").expect("write PATH daemon fixture");

        let resolved = resolve_public_gwt_bin_with_candidates(
            &current_exe,
            Vec::new(),
            |command| {
                assert_eq!(command, "gwtd");
                Some(path_daemon.clone())
            },
            |candidate| candidate == path_daemon,
        );

        assert_eq!(resolved, path_daemon);
    }

    #[test]
    fn stable_gui_front_door_prefers_matching_daemon_sibling_over_foreign_path_install() {
        let temp = tempfile::tempdir().expect("tempdir");
        let executable_name = if cfg!(windows) { "gwt.exe" } else { "gwt" };
        let daemon_name = if cfg!(windows) { "gwtd.exe" } else { "gwtd" };
        let current_exe = temp.path().join("app").join(executable_name);
        let sibling_daemon = current_exe.with_file_name(daemon_name);
        let foreign_install = temp.path().join("foreign").join(daemon_name);
        std::fs::create_dir_all(current_exe.parent().expect("current exe parent"))
            .expect("create current exe parent");
        std::fs::create_dir_all(foreign_install.parent().expect("foreign daemon parent"))
            .expect("create foreign daemon parent");
        std::fs::write(&current_exe, b"gwt").expect("write current exe fixture");
        std::fs::write(&sibling_daemon, b"gwtd").expect("write sibling daemon fixture");
        std::fs::write(&foreign_install, b"foreign gwtd").expect("write foreign daemon fixture");

        let resolved = resolve_public_gwt_bin_with_candidates(
            &current_exe,
            Vec::new(),
            |command| {
                assert_eq!(command, "gwtd");
                Some(foreign_install.clone())
            },
            |candidate| candidate == sibling_daemon || candidate == foreign_install,
        );

        assert_eq!(resolved, sibling_daemon);
    }

    #[test]
    fn path_helpers_identify_named_binaries_and_temp_layouts() {
        let stable = Path::new(r"C:\Users\Example\.bun\bin\gwt.exe");
        let stable_upper = Path::new(r"C:\Users\Example\.bun\bin\gwt.EXE");
        let daemon_upper = Path::new(r"C:\Program Files\GWT\GWTD.EXE");
        let bunx = Path::new(
            r"C:\Users\Example\AppData\Local\Temp\bunx-1234567890-@akiojin\gwt@latest\node_modules\@akiojin\gwt\bin\gwt.exe",
        );
        let other = Path::new(r"C:\Users\Example\.bun\bin\other.exe");

        assert!(is_named_gwt_binary(stable));
        assert!(is_named_gwt_binary(stable_upper));
        assert!(is_named_gwtd_binary(daemon_upper));
        assert!(!is_named_gwt_binary(other));
        assert!(is_bunx_temp_executable(bunx));
        assert!(!is_bunx_temp_executable(stable));
        assert_eq!(
            normalized_path_segments(Path::new(r"C:\Users\Example\.bun\bin\gwt.exe"))
                .last()
                .map(String::as_str),
            Some("gwt.exe")
        );
        assert!(!is_worktree_local_build_binary(stable));
        assert!(!is_worktree_local_build_binary(bunx));
        assert!(!is_worktree_local_build_binary(other));
        assert!(is_worktree_local_build_binary(Path::new(
            r"C:\repo\target\debug\gwtd.exe"
        )));
    }

    #[test]
    fn materialization_pin_survives_another_threads_ambient_pin() {
        use gwt_core::test_support::ScopedEnvVar;
        use std::sync::mpsc;

        let env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // test-hygiene: allow-process-env #4072 asserts a thread-local hook pin ignores another thread's process env
        let ambient = ScopedEnvVar::unset("GWT_HOOK_BIN");
        let (ready_tx, ready_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let (guard, selected) = super::install_hook_bin_override().expect("pin fallback");
            ready_tx
                .send(selected.clone())
                .expect("report selected pin");
            release_rx.recv().expect("ambient pin installed");
            let observed = super::managed_hook_bin().expect("read scoped pin");
            drop(guard);
            (selected, observed)
        });

        let selected = ready_rx.recv().expect("materialization selected its pin");
        let explicit_pin = "gwt-3839-explicit-pin";
        // test-hygiene: allow-process-env #4072 asserts a thread-local hook pin ignores another thread's process env
        let competing = ScopedEnvVar::set("GWT_HOOK_BIN", explicit_pin);
        release_tx.send(()).expect("release materialization");
        let result = worker.join();
        let remaining_ambient = std::env::var("GWT_HOOK_BIN");
        drop(competing);
        drop(ambient);
        drop(env_lock);

        let (reported, observed) = result.expect("materialization completed");
        assert_eq!(reported, selected);
        assert_eq!(observed, selected, "another thread changed the scoped pin");
        assert_eq!(
            remaining_ambient.as_deref(),
            Ok(explicit_pin),
            "materialization teardown changed another thread's ambient pin"
        );
    }

    #[test]
    fn same_path_recognizes_the_same_directory() {
        let dir = tempfile::tempdir().expect("tempdir");
        let nested = dir.path().join("nested");
        std::fs::create_dir_all(&nested).expect("create nested");

        assert!(same_path(&nested, &dir.path().join("nested")));
    }
}
