//! Distribute bundled skill assets to a target worktree.

use std::{
    collections::HashSet,
    io,
    path::{Path, PathBuf},
};

use gwt_core::process::hidden_command;
use include_dir::Dir;

use crate::assets::{CLAUDE_COMMANDS, CLAUDE_SKILLS};

const TRACKED_ROOTS: &[&str] = &[
    ".claude/skills",
    ".claude/commands",
    ".codex/skills",
    ".gwt/opencode/skills",
    ".gwt/openclaw/skills",
    ".gwt/hermes/skills",
];

/// PM capabilities and the search/registration dependencies of discussion.
/// Implementation worktrees continue to receive the complete bundled set.
/// The generated gwt-pm skill is added by the caller after distribution.
const PM_SHARED_SKILLS: &[&str] = &[
    "gwt-agent",
    "gwt-coordination",
    "gwt-feedback",
    "gwt-search",
];

/// Whether a Project Manager starts with this skill (pm-agent FR-228).
pub fn is_pm_skill(name: &str) -> bool {
    name == crate::pm_guidance::SKILL_NAME || PM_SHARED_SKILLS.contains(&name)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ManagedAssetTarget {
    ClaudeCode,
    Codex,
    OpenCode,
    OpenClaw,
    Hermes,
    Antigravity,
}

impl ManagedAssetTarget {
    pub const ALL: [Self; 6] = [
        Self::ClaudeCode,
        Self::Codex,
        Self::OpenCode,
        Self::OpenClaw,
        Self::Hermes,
        Self::Antigravity,
    ];

    /// Where this tool finds gwt's skills, relative to the worktree. OpenCode
    /// and Hermes look below the config home that gwt gives them; OpenClaw is
    /// told the directory in its generated config. Antigravity finds them in
    /// gwt's plugin.
    pub const fn skills_root(self) -> &'static str {
        match self {
            Self::ClaudeCode => ".claude/skills",
            Self::Codex => ".codex/skills",
            Self::OpenCode => ".gwt/opencode/skills",
            Self::OpenClaw => ".gwt/openclaw/skills",
            Self::Hermes => ".gwt/hermes/skills",
            Self::Antigravity => ".agents/plugins/gwt/skills",
        }
    }
}

/// Tools whose skills live in a folder that is all gwt's.
const PROVIDER_HOME_TARGETS: [ManagedAssetTarget; 4] = [
    ManagedAssetTarget::OpenCode,
    ManagedAssetTarget::OpenClaw,
    ManagedAssetTarget::Hermes,
    ManagedAssetTarget::Antigravity,
];

/// Result of a distribution operation.
#[derive(Debug, Default)]
pub struct DistributeReport {
    /// Number of files written.
    pub files_written: usize,
    /// Number of directories created.
    pub dirs_created: usize,
    /// Number of stale managed-namespace paths removed.
    pub paths_removed: usize,
}

#[derive(Clone, Copy)]
enum RootEntryKind {
    Directories,
    Files,
}

/// Write bundled skill and command files to the target worktree.
///
/// Full distribution targets:
/// - `.claude/skills/gwt-*/`
/// - `.claude/commands/gwt-*.md`
/// - `.codex/skills/gwt-*/`  (same skill content)
/// - `.gwt/{opencode,openclaw,hermes}/skills/gwt-*/`  (gwt skill content only)
/// - `.agents/plugins/gwt/skills/gwt-*/`  (gwt skill content only)
///
/// Provider hook execution is driven by generated config owned by the
/// caller (`.claude/settings.local.json`, `.codex/hooks.json`, and
/// `.gwt/<provider>/...` provider homes).
/// Retired `hooks/scripts/gwt-*` files are pruned as stale managed
/// assets instead of being redistributed.
pub fn distribute_to_worktree(worktree: &Path) -> io::Result<DistributeReport> {
    distribute_to_worktree_for_targets(worktree, &ManagedAssetTarget::ALL)
}

/// How distribution treats an existing git-tracked copy of a managed asset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackedAssetWritePolicy {
    /// Preserve existing tracked files (default): never overwrite content a
    /// project has checked in (SPEC #1942).
    PreserveTracked,
    /// Overwrite tracked copies of gwt-managed skill/command assets with the
    /// embedded bundle. Used by ephemeral intake worktrees (#3374), where the
    /// tracked copy can be months older than the running binary and the
    /// worktree is disposable. Scoped to the same `gwt-*` namespaces the
    /// intake reaper treats as disposable (`is_disposable_worktree_entry` in
    /// gwt-git), so a refreshed file never makes an intake worktree look like
    /// user work. Prune-side tracked protection is unchanged.
    OverrideGwtManaged,
}

pub fn distribute_to_worktree_for_targets(
    worktree: &Path,
    targets: &[ManagedAssetTarget],
) -> io::Result<DistributeReport> {
    distribute_to_worktree_for_targets_with_policy(
        worktree,
        targets,
        TrackedAssetWritePolicy::PreserveTracked,
    )
}

pub fn distribute_to_worktree_for_targets_with_policy(
    worktree: &Path,
    targets: &[ManagedAssetTarget],
    policy: TrackedAssetWritePolicy,
) -> io::Result<DistributeReport> {
    plan_distribution_to_worktree_for_targets(worktree, targets, policy)?.apply()
}

/// A distribution's writes and removals, resolved before mutation.
#[derive(Default)]
pub struct DistributePlan {
    operations: Vec<DistributionOperation>,
}

enum DistributionOperation {
    Write(PathBuf, Vec<u8>),
    Remove(PathBuf),
    RemoveIfEmpty(PathBuf),
}

impl DistributePlan {
    fn removes_existing_path(&self, target: &Path) -> io::Result<bool> {
        let canonical_target = dunce::canonicalize(target)?;
        Ok(self.operations.iter().any(|operation| {
            matches!(operation, DistributionOperation::Remove(path)
                if dunce::canonicalize(path)
                    .is_ok_and(|path| canonical_target.starts_with(path)))
        }))
    }

    /// Owned write leaves and prune subtrees; never shared parent directories.
    pub fn mutation_paths(&self) -> impl Iterator<Item = &Path> {
        self.operations
            .iter()
            .filter_map(|operation| match operation {
                DistributionOperation::Write(path, _) | DistributionOperation::Remove(path) => {
                    Some(path.as_path())
                }
                DistributionOperation::RemoveIfEmpty(_) => None,
            })
    }

    /// Apply the same decisions exposed to transaction preflight and snapshot.
    pub fn apply(self) -> io::Result<DistributeReport> {
        let mut report = DistributeReport::default();
        for operation in self.operations {
            match operation {
                DistributionOperation::Write(path, contents) => {
                    if let Some(parent) = path.parent() {
                        if !parent.exists() {
                            crate::asset_io::create_dir_all(parent)?;
                            report.dirs_created += 1;
                        }
                    }
                    // An agent may be reading this very file, so it is replaced
                    // whole and left alone when it already holds these bytes.
                    if crate::settings_local::replace_file(&path, &contents)? {
                        report.files_written += 1;
                    }
                }
                DistributionOperation::Remove(path) => {
                    remove_path(&path)?;
                    report.paths_removed += 1;
                }
                DistributionOperation::RemoveIfEmpty(path) => {
                    if path.exists() && crate::asset_io::read_dir(&path)?.next().is_none() {
                        crate::asset_io::remove_dir(path)?;
                        report.paths_removed += 1;
                    }
                }
            }
        }
        Ok(report)
    }
}

/// Resolve distribution ownership using the writer's tracked-file policy.
pub fn plan_distribution_to_worktree_for_targets(
    worktree: &Path,
    targets: &[ManagedAssetTarget],
    policy: TrackedAssetWritePolicy,
) -> io::Result<DistributePlan> {
    plan_distribution(
        worktree,
        targets,
        policy,
        &CLAUDE_SKILLS,
        &CLAUDE_COMMANDS,
        &[crate::coordination_guidance::managed_paths],
    )
}

/// Select the PM's bundled skills and their gwt-* command aliases before
/// planning either writes or stale-asset removal. Preserve non-gwt commands
/// and the same tracked-file protections as ordinary distribution.
/// `pm_guidance` names the files of the contract this PM reads.
pub fn plan_pm_distribution_to_worktree_for_targets(
    worktree: &Path,
    targets: &[ManagedAssetTarget],
    policy: TrackedAssetWritePolicy,
    pm_guidance: GeneratedSkill,
) -> io::Result<DistributePlan> {
    let skills: Vec<_> = CLAUDE_SKILLS
        .entries()
        .iter()
        .filter(|entry| {
            entry
                .path()
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| PM_SHARED_SKILLS.contains(&name))
        })
        .cloned()
        .collect();
    let commands: Vec<_> = CLAUDE_COMMANDS
        .entries()
        .iter()
        .filter(|entry| {
            entry
                .path()
                .file_stem()
                .and_then(|name| name.to_str())
                .is_some_and(|name| !name.starts_with("gwt-") || PM_SHARED_SKILLS.contains(&name))
        })
        .cloned()
        .collect();
    plan_distribution(
        worktree,
        targets,
        policy,
        &Dir::new("", &skills),
        &Dir::new("", &commands),
        &[crate::coordination_guidance::managed_paths, pm_guidance],
    )
}

/// A skill gwt writes itself after distribution: its files below a skills root.
pub type GeneratedSkill = fn(&Path) -> Vec<PathBuf>;

fn plan_distribution(
    worktree: &Path,
    targets: &[ManagedAssetTarget],
    policy: TrackedAssetWritePolicy,
    skills: &Dir<'_>,
    commands: &Dir<'_>,
    generated: &[GeneratedSkill],
) -> io::Result<DistributePlan> {
    let mut plan = DistributePlan::default();
    let tracked_paths = tracked_gwt_asset_paths(worktree);
    let targets = normalize_targets(targets);

    prune_managed_asset_roots_for_targets(
        worktree,
        &tracked_paths,
        &targets,
        skills,
        commands,
        generated,
        &mut plan,
    )?;

    if targets.contains(&ManagedAssetTarget::ClaudeCode) {
        write_gwt_skill_dir_assets(
            skills,
            worktree,
            &worktree.join(".claude/skills"),
            &tracked_paths,
            policy,
            &mut plan,
        )?;
        write_dir_assets(
            commands,
            worktree,
            &worktree.join(".claude/commands"),
            &tracked_paths,
            policy,
            &mut plan,
        )?;
    }

    if targets.contains(&ManagedAssetTarget::Codex) {
        write_gwt_skill_dir_assets(
            skills,
            worktree,
            &worktree.join(".codex/skills"),
            &tracked_paths,
            policy,
            &mut plan,
        )?;
    }

    for target in PROVIDER_HOME_TARGETS {
        if targets.contains(&target) {
            write_gwt_skill_dir_assets(
                skills,
                worktree,
                &worktree.join(target.skills_root()),
                &tracked_paths,
                policy,
                &mut plan,
            )?;
        }
    }

    Ok(plan)
}

/// Remove stale gwt-managed asset paths from the target worktree without
/// materializing the current bundle.
pub fn prune_stale_gwt_assets(worktree: &Path) -> io::Result<usize> {
    prune_stale_gwt_assets_for_targets(worktree, &ManagedAssetTarget::ALL)
}

pub fn prune_stale_gwt_assets_for_targets(
    worktree: &Path,
    targets: &[ManagedAssetTarget],
) -> io::Result<usize> {
    let mut plan = DistributePlan::default();
    let tracked_paths = tracked_gwt_asset_paths(worktree);
    let targets = normalize_targets(targets);
    prune_managed_asset_roots_for_targets(
        worktree,
        &tracked_paths,
        &targets,
        &CLAUDE_SKILLS,
        &CLAUDE_COMMANDS,
        &[],
        &mut plan,
    )?;
    Ok(plan.apply()?.paths_removed)
}

fn prune_managed_asset_roots_for_targets(
    worktree: &Path,
    tracked_paths: &HashSet<PathBuf>,
    targets: &[ManagedAssetTarget],
    skills: &Dir<'_>,
    commands: &Dir<'_>,
    generated: &[GeneratedSkill],
    plan: &mut DistributePlan,
) -> io::Result<()> {
    let generated_below = |skills_root: &Path| -> Vec<PathBuf> {
        generated
            .iter()
            .flat_map(|paths| paths(skills_root))
            .collect()
    };
    if targets.contains(&ManagedAssetTarget::ClaudeCode) {
        prune_dir_against_source(
            skills,
            worktree,
            &worktree.join(".claude/skills"),
            Some(RootEntryKind::Directories),
            tracked_paths,
            &generated_below(&worktree.join(".claude/skills")),
            plan,
        )?;
        prune_dir_against_source(
            commands,
            worktree,
            &worktree.join(".claude/commands"),
            Some(RootEntryKind::Files),
            tracked_paths,
            &[],
            plan,
        )?;
        prune_retired_hook_scripts(&worktree.join(".claude/hooks/scripts"), plan)?;
    }

    if targets.contains(&ManagedAssetTarget::Codex) {
        prune_dir_against_source(
            skills,
            worktree,
            &worktree.join(".codex/skills"),
            Some(RootEntryKind::Directories),
            tracked_paths,
            &generated_below(&worktree.join(".codex/skills")),
            plan,
        )?;
        prune_retired_hook_scripts(&worktree.join(".codex/hooks/scripts"), plan)?;
    }

    for target in PROVIDER_HOME_TARGETS {
        if targets.contains(&target) {
            prune_dir_against_source(
                skills,
                worktree,
                &worktree.join(target.skills_root()),
                Some(RootEntryKind::Directories),
                tracked_paths,
                &generated_below(&worktree.join(target.skills_root())),
                plan,
            )?;
        }
    }

    Ok(())
}

fn normalize_targets(targets: &[ManagedAssetTarget]) -> Vec<ManagedAssetTarget> {
    let mut normalized = Vec::new();
    for target in targets {
        if !normalized.contains(target) {
            normalized.push(*target);
        }
    }
    normalized
}

fn prune_retired_hook_scripts(dest: &Path, plan: &mut DistributePlan) -> io::Result<()> {
    // This shared directory may belong entirely to the project. Inspect its
    // names without mutating through a link; only selected gwt leaves require
    // rejection, and indirect shared roots never receive optional cleanup.
    let cleanup_shared_roots =
        match crate::asset_io::ensure_safe_mutation(dest, crate::asset_io::AssetRoute::Delete) {
            Ok(()) => true,
            Err(error) if error.kind() == io::ErrorKind::Unsupported => false,
            Err(error) => return Err(error.into()),
        };
    if dest.exists() {
        for entry in crate::asset_io::read_dir(dest)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if !name.starts_with("gwt-") {
                continue;
            }
            crate::asset_io::ensure_safe_mutation(
                &entry.path(),
                crate::asset_io::AssetRoute::Delete,
            )?;
            plan.operations
                .push(DistributionOperation::Remove(entry.path()));
        }

        if cleanup_shared_roots {
            plan.operations
                .push(DistributionOperation::RemoveIfEmpty(dest.to_path_buf()));
        }
    }

    if !cleanup_shared_roots {
        return Ok(());
    }
    let Some(parent) = dest.parent() else {
        return Ok(());
    };
    plan.operations
        .push(DistributionOperation::RemoveIfEmpty(parent.to_path_buf()));

    Ok(())
}

fn write_dir_assets(
    source: &Dir<'_>,
    worktree: &Path,
    dest: &Path,
    tracked_paths: &HashSet<PathBuf>,
    policy: TrackedAssetWritePolicy,
    plan: &mut DistributePlan,
) -> io::Result<()> {
    // `.claude/commands` also holds the commands this repository uses for
    // itself. Only the `gwt-` ones belong to every project.
    write_dir_assets_inner(source, worktree, dest, tracked_paths, policy, true, plan)
}

fn write_gwt_skill_dir_assets(
    source: &Dir<'_>,
    worktree: &Path,
    dest: &Path,
    tracked_paths: &HashSet<PathBuf>,
    policy: TrackedAssetWritePolicy,
    plan: &mut DistributePlan,
) -> io::Result<()> {
    write_dir_assets_inner(source, worktree, dest, tracked_paths, policy, true, plan)
}

fn write_dir_assets_inner(
    source: &Dir<'_>,
    worktree: &Path,
    dest: &Path,
    tracked_paths: &HashSet<PathBuf>,
    policy: TrackedAssetWritePolicy,
    root_gwt_only: bool,
    plan: &mut DistributePlan,
) -> io::Result<()> {
    for file in source.files() {
        let file_name = file.path().file_name().unwrap_or_default();
        if root_gwt_only && !file_name.to_string_lossy().starts_with("gwt-") {
            continue;
        }
        let target = dest.join(file_name);
        // Preserve existing tracked files so we do not overwrite user-checked-in
        // assets with an older bundle snapshot, but still recreate missing
        // tracked files so worktrees can self-heal after an accidental delete.
        // #3374: ephemeral intake worktrees invert this for gwt-managed
        // namespaces — there the tracked copy is a stale base-ref snapshot,
        // not user content, and the embedded bundle wins.
        if target.exists()
            && should_skip_tracked_path(worktree, &target, tracked_paths)
            // Eager distribution pruned first, so a tracked file beneath a
            // removed case alias was missing and had to be recreated.
            && !plan.removes_existing_path(&target)?
            && !(policy == TrackedAssetWritePolicy::OverrideGwtManaged
                && is_gwt_managed_override_path(worktree, &target))
        {
            continue;
        }
        plan.operations.push(DistributionOperation::Write(
            target,
            file.contents().to_vec(),
        ));
    }

    for subdir in source.dirs() {
        let subdir_name = subdir.path().file_name().unwrap_or_default();
        if root_gwt_only && !subdir_name.to_string_lossy().starts_with("gwt-") {
            continue;
        }
        write_dir_assets_inner(
            subdir,
            worktree,
            &dest.join(subdir_name),
            tracked_paths,
            policy,
            false,
            plan,
        )?;
    }

    Ok(())
}

fn prune_dir_against_source(
    source: &Dir<'_>,
    worktree: &Path,
    dest: &Path,
    root_kind: Option<RootEntryKind>,
    tracked_paths: &HashSet<PathBuf>,
    generated: &[PathBuf],
    plan: &mut DistributePlan,
) -> io::Result<()> {
    let root_gwt_only = matches!(root_kind, Some(RootEntryKind::Directories));
    if !dest.exists() {
        return Ok(());
    }
    if root_kind.is_none() {
        crate::asset_io::ensure_safe_mutation(dest, crate::asset_io::AssetRoute::Delete)?;
    }
    // A differently-cased bundle directory can resolve to a subtree already
    // scheduled for removal. The old eager prune had removed it before this
    // recursion; planning must likewise avoid scheduling its children twice.
    if plan.removes_existing_path(dest)? {
        return Ok(());
    }

    let desired_file_names: HashSet<String> = source
        .files()
        .filter_map(|file| file.path().file_name().and_then(|name| name.to_str()))
        .map(str::to_string)
        .collect();
    let desired_dir_names: HashSet<String> = source
        .dirs()
        .filter_map(|dir| dir.path().file_name().and_then(|name| name.to_str()))
        .filter(|name| !root_gwt_only || name.starts_with("gwt-"))
        .map(str::to_string)
        .collect();

    for entry in crate::asset_io::read_dir(dest)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();

        if root_kind.is_some() && !name.starts_with("gwt-") {
            continue;
        }

        let keep = match root_kind {
            Some(RootEntryKind::Directories) => desired_dir_names.contains(name.as_ref()),
            Some(RootEntryKind::Files) => desired_file_names.contains(name.as_ref()),
            None => {
                desired_file_names.contains(name.as_ref())
                    || desired_dir_names.contains(name.as_ref())
            }
        };

        if !keep {
            // gwt rewrites its own skill right after this, one file at a time,
            // so removing it first would leave a session that reads it then
            // without it. Only what that skill no longer has goes.
            if generated.iter().any(|file| file.starts_with(entry.path()))
                && entry.file_type()?.is_dir()
            {
                prune_generated_skill(&entry.path(), generated, worktree, tracked_paths, plan)?;
                continue;
            }
            // Protect git-tracked files from being pruned even if
            // they are not in the current binary's bundle. This
            // prevents the race condition where a newly added skill
            // or command file is committed to git but has not yet
            // been included in a build's `include_dir!` snapshot.
            if should_skip_tracked_path(worktree, &entry.path(), tracked_paths) {
                continue;
            }
            crate::asset_io::ensure_safe_mutation(
                &entry.path(),
                crate::asset_io::AssetRoute::Delete,
            )?;
            plan.operations
                .push(DistributionOperation::Remove(entry.path()));
        }
    }

    for subdir in source.dirs() {
        let subdir_name = subdir.path().file_name().unwrap_or_default();
        if root_gwt_only && !subdir_name.to_string_lossy().starts_with("gwt-") {
            continue;
        }
        prune_dir_against_source(
            subdir,
            worktree,
            &dest.join(subdir_name),
            None,
            tracked_paths,
            &[],
            plan,
        )?;
    }

    Ok(())
}

fn prune_generated_skill(
    dir: &Path,
    generated: &[PathBuf],
    worktree: &Path,
    tracked_paths: &HashSet<PathBuf>,
    plan: &mut DistributePlan,
) -> io::Result<()> {
    crate::asset_io::ensure_safe_mutation(dir, crate::asset_io::AssetRoute::Delete)?;
    for entry in crate::asset_io::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            if generated
                .iter()
                .any(|file| file.starts_with(&path) && *file != path)
            {
                prune_generated_skill(&path, generated, worktree, tracked_paths, plan)?;
                continue;
            }
        } else if generated.contains(&path) {
            continue;
        }
        if should_skip_tracked_path(worktree, &path, tracked_paths) {
            continue;
        }
        crate::asset_io::ensure_safe_mutation(&path, crate::asset_io::AssetRoute::Delete)?;
        plan.operations.push(DistributionOperation::Remove(path));
    }
    Ok(())
}

fn remove_path(path: &Path) -> io::Result<()> {
    let metadata = crate::asset_io::symlink_metadata(path)?;
    if metadata.is_dir() {
        crate::asset_io::remove_dir_all(path)?;
    } else {
        crate::asset_io::remove_file(path)?;
    }
    Ok(())
}

/// gwt-managed namespaces the intake override may refresh even when tracked
/// (#3374). Must stay in lockstep with `is_disposable_worktree_entry` in
/// gwt-git: refreshing a file OUTSIDE the reaper's disposable set would make a
/// pristine intake worktree look like user work and leak it past cleanup.
/// The skills below `.gwt/` are deliberately absent for the same reason.
const GWT_MANAGED_OVERRIDE_PREFIXES: &[&str] = &[
    ".claude/skills/gwt-",
    ".claude/commands/gwt-",
    ".codex/skills/gwt-",
];

fn is_gwt_managed_override_path(worktree: &Path, target: &Path) -> bool {
    target
        .strip_prefix(worktree)
        .ok()
        .is_some_and(is_gwt_managed_skill_or_command_path)
}

/// The reserved skill/command namespace shared by distribution and PM
/// repoint preservation. Ignore rules alone never establish gwt ownership.
pub fn is_gwt_managed_skill_or_command_path(relative: &Path) -> bool {
    let Some(components) = relative
        .components()
        .map(|component| match component {
            std::path::Component::Normal(name) => name.to_str(),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()
    else {
        return false;
    };
    let relative = components.join("/");
    GWT_MANAGED_OVERRIDE_PREFIXES
        .iter()
        .any(|prefix| relative.starts_with(prefix))
}

pub fn should_skip_tracked_path(
    worktree: &Path,
    target: &Path,
    tracked_paths: &HashSet<PathBuf>,
) -> bool {
    target
        .strip_prefix(worktree)
        .ok()
        .map(|relative| {
            tracked_paths.iter().any(|tracked| {
                relative == tracked
                    || relative.starts_with(tracked)
                    || tracked.starts_with(relative)
            })
        })
        .unwrap_or(false)
}

pub fn tracked_gwt_asset_paths(worktree: &Path) -> HashSet<PathBuf> {
    match hidden_command("git")
        .arg("-C")
        .arg(worktree)
        .arg("ls-files")
        .arg("-z")
        .arg("--")
        .args(TRACKED_ROOTS)
        .output()
    {
        Ok(output) if output.status.success() => String::from_utf8_lossy(&output.stdout)
            .split('\0')
            .filter(|entry| !entry.is_empty())
            .map(PathBuf::from)
            .collect(),
        Ok(_) if is_git_worktree(worktree) => TRACKED_ROOTS.iter().map(PathBuf::from).collect(),
        Ok(_) => HashSet::new(),
        Err(_) if worktree.join(".git").exists() => {
            TRACKED_ROOTS.iter().map(PathBuf::from).collect()
        }
        Err(_) => HashSet::new(),
    }
}

fn is_git_worktree(worktree: &Path) -> bool {
    match hidden_command("git")
        .arg("-C")
        .arg(worktree)
        .arg("rev-parse")
        .arg("--is-inside-work-tree")
        .output()
    {
        Ok(output) => {
            output.status.success() && String::from_utf8_lossy(&output.stdout).trim() == "true"
        }
        Err(_) => worktree.join(".git").exists(),
    }
}

#[cfg(test)]
mod tests {
    // Production code reaches the filesystem through `crate::asset_io`, which
    // tags every failure with its route and path (#4486 AC-6). Fixtures do not.
    use super::*;
    use std::fs;

    #[test]
    fn distribution_plan_restores_tracked_file_after_case_variant_prune() {
        let dir = tempfile::tempdir().unwrap();
        init_git_repo(dir.path());
        let canonical = dir.path().join(".claude/skills/gwt-execute");
        let case_variant = dir.path().join(".claude/skills/gwt-EXECUTE");
        fs::create_dir_all(&canonical).unwrap();
        fs::write(canonical.join("SKILL.md"), "tracked").unwrap();
        track_path(dir.path(), ".claude/skills/gwt-execute/SKILL.md");
        let temporary = dir.path().join("renaming");
        fs::rename(&canonical, &temporary).unwrap();
        fs::rename(&temporary, &case_variant).unwrap();

        let plan = plan_distribution_to_worktree_for_targets(
            dir.path(),
            &[ManagedAssetTarget::ClaudeCode],
            TrackedAssetWritePolicy::PreserveTracked,
        )
        .unwrap();
        let tracked_file = canonical.join("SKILL.md");
        assert!(plan.mutation_paths().any(|path| path == tracked_file));
        plan.apply().unwrap();
        assert!(tracked_file.exists());
    }

    #[test]
    fn distribution_plan_lists_mutations_without_owning_project_directories() {
        let dir = tempfile::tempdir().unwrap();
        let stale = dir.path().join(".claude/skills/gwt-retired");
        let user = dir.path().join(".claude/skills/project");
        let scripts = dir.path().join(".claude/hooks/scripts");
        fs::create_dir_all(&stale).unwrap();
        fs::create_dir_all(&user).unwrap();
        fs::create_dir_all(&scripts).unwrap();
        fs::write(stale.join("old.md"), "old").unwrap();
        fs::write(user.join("SKILL.md"), "project").unwrap();
        let retired = scripts.join("gwt-old.sh");
        fs::write(&retired, "old").unwrap();
        let case_variant = dir.path().join(".claude/skills/gwt-EXECUTE");
        fs::create_dir_all(&case_variant).unwrap();
        fs::write(case_variant.join("old.md"), "old").unwrap();
        // The project's own command, not checked in. gwt's repository has a
        // command of the same name for itself.
        let release = dir.path().join(".claude/commands/release.md");
        fs::create_dir_all(release.parent().unwrap()).unwrap();
        fs::write(&release, "project release").unwrap();

        let plan = plan_distribution_to_worktree_for_targets(
            dir.path(),
            &[ManagedAssetTarget::ClaudeCode],
            TrackedAssetWritePolicy::PreserveTracked,
        )
        .unwrap();
        let paths: Vec<_> = plan.mutation_paths().collect();
        assert!(paths.contains(&stale.as_path()));
        assert!(paths.contains(&retired.as_path()));
        let command = dir.path().join(".claude/commands/gwt-execute.md");
        assert!(paths.contains(&command.as_path()));
        assert!(!paths.contains(&scripts.as_path()));
        assert!(!paths.iter().any(|path| path.starts_with(&user)));
        assert!(stale.exists(), "planning must not mutate the checkout");
        assert!(!command.exists());

        plan.apply().unwrap();
        assert!(!stale.exists());
        assert!(!scripts.exists());
        assert!(command.exists());
        assert_eq!(fs::read_to_string(&release).unwrap(), "project release");
        assert!(!case_variant.join("old.md").exists());
        assert!(dir
            .path()
            .join(".claude/skills/gwt-execute/SKILL.md")
            .exists());
        assert_eq!(
            fs::read_to_string(user.join("SKILL.md")).unwrap(),
            "project"
        );
    }

    #[test]
    fn managed_skill_namespace_rejects_user_and_noncanonical_paths() {
        for path in [
            ".claude/skills/gwt-execute/SKILL.md",
            ".codex/skills/gwt-old/scripts/run.sh",
            ".claude/commands/gwt-build.md",
        ] {
            assert!(
                is_gwt_managed_skill_or_command_path(Path::new(path)),
                "{path}"
            );
        }
        for path in [
            ".claude/skills/user/SKILL.md",
            ".codex/hooks.json",
            ".gwt/work/events.jsonl",
            ".gwt/hermes/skills/gwt-execute/SKILL.md",
            "../.claude/skills/gwt-execute/SKILL.md",
            ".claude/skills/gwt-execute/../../user.md",
            "/.claude/skills/gwt-execute/SKILL.md",
        ] {
            assert!(
                !is_gwt_managed_skill_or_command_path(Path::new(path)),
                "{path}"
            );
        }
    }

    #[test]
    fn distribute_creates_claude_skills() {
        let dir = tempfile::tempdir().unwrap();
        let report = distribute_to_worktree(dir.path()).unwrap();
        assert!(report.files_written > 0);
        let skill_md = dir.path().join(".claude/skills/gwt-manage-pr/SKILL.md");
        assert!(skill_md.exists(), "expected {}", skill_md.display());
    }

    #[test]
    fn distribute_creates_codex_skills() {
        let dir = tempfile::tempdir().unwrap();
        distribute_to_worktree(dir.path()).unwrap();
        let skill_md = dir.path().join(".codex/skills/gwt-manage-pr/SKILL.md");
        assert!(skill_md.exists(), "expected {}", skill_md.display());
    }

    #[test]
    fn distribute_for_targets_only_materializes_requested_agent_assets() {
        let dir = tempfile::tempdir().unwrap();

        distribute_to_worktree_for_targets(dir.path(), &[ManagedAssetTarget::Codex]).unwrap();

        assert!(dir
            .path()
            .join(".codex/skills/gwt-manage-pr/SKILL.md")
            .exists());
        assert!(
            !dir.path()
                .join(".claude/skills/gwt-manage-pr/SKILL.md")
                .exists(),
            "Codex launch must not materialize Claude Code skills"
        );
        assert!(
            !dir.path()
                .join(".gwt/hermes/skills/gwt-manage-pr/SKILL.md")
                .exists(),
            "Codex launch must not materialize Hermes skills"
        );
    }

    #[test]
    fn distribute_for_targets_materializes_hermes_skills_under_hermes_home() {
        let dir = tempfile::tempdir().unwrap();

        distribute_to_worktree_for_targets(dir.path(), &[ManagedAssetTarget::Hermes]).unwrap();

        let skill_md = dir.path().join(".gwt/hermes/skills/gwt-execute/SKILL.md");
        assert!(skill_md.exists(), "expected {}", skill_md.display());
        assert!(
            !dir.path()
                .join(".claude/skills/gwt-execute/SKILL.md")
                .exists(),
            "Hermes launch must not materialize Claude Code skills"
        );
        assert!(
            !dir.path()
                .join(".codex/skills/gwt-execute/SKILL.md")
                .exists(),
            "Hermes launch must not materialize Codex skills"
        );
    }

    #[test]
    fn distribute_for_targets_preserves_non_gwt_hermes_skill_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let user_asset = dir
            .path()
            .join(".gwt/hermes/skills/tui-design/user-note.md");
        fs::create_dir_all(user_asset.parent().unwrap()).unwrap();
        fs::write(&user_asset, "user owned").unwrap();

        distribute_to_worktree_for_targets(dir.path(), &[ManagedAssetTarget::Hermes]).unwrap();

        assert!(
            user_asset.exists(),
            "Hermes distribution must not prune non-gwt skill content"
        );
    }

    #[test]
    fn distribute_for_targets_skips_non_gwt_claude_skill_for_claude_code() {
        let dir = tempfile::tempdir().unwrap();

        distribute_to_worktree_for_targets(dir.path(), &[ManagedAssetTarget::ClaudeCode]).unwrap();

        assert!(
            !dir.path().join(".claude/skills/tui-design").exists(),
            "tui-design must not be materialized for ClaudeCode target"
        );
        assert!(
            dir.path()
                .join(".claude/skills/gwt-manage-pr/SKILL.md")
                .exists(),
            "gwt-* skill must still be materialized for ClaudeCode target"
        );
    }

    #[test]
    fn distribute_for_targets_skips_non_gwt_codex_skill_for_codex() {
        let dir = tempfile::tempdir().unwrap();

        distribute_to_worktree_for_targets(dir.path(), &[ManagedAssetTarget::Codex]).unwrap();

        assert!(
            !dir.path().join(".codex/skills/tui-design").exists(),
            "tui-design must not be materialized for Codex target"
        );
        assert!(
            dir.path()
                .join(".codex/skills/gwt-manage-pr/SKILL.md")
                .exists(),
            "gwt-* skill must still be materialized for Codex target"
        );
    }

    #[test]
    fn distribute_for_targets_preserves_user_created_non_gwt_claude_skill() {
        let dir = tempfile::tempdir().unwrap();
        let user_asset = dir.path().join(".claude/skills/my-local-skill/SKILL.md");
        fs::create_dir_all(user_asset.parent().unwrap()).unwrap();
        fs::write(&user_asset, "user owned").unwrap();

        distribute_to_worktree_for_targets(dir.path(), &[ManagedAssetTarget::ClaudeCode]).unwrap();

        assert!(
            user_asset.exists(),
            "ClaudeCode distribution must not prune user-created non-gwt skill content"
        );
    }

    #[test]
    fn distribute_for_targets_preserves_user_created_non_gwt_codex_skill() {
        let dir = tempfile::tempdir().unwrap();
        let user_asset = dir.path().join(".codex/skills/my-local-skill/SKILL.md");
        fs::create_dir_all(user_asset.parent().unwrap()).unwrap();
        fs::write(&user_asset, "user owned").unwrap();

        distribute_to_worktree_for_targets(dir.path(), &[ManagedAssetTarget::Codex]).unwrap();

        assert!(
            user_asset.exists(),
            "Codex distribution must not prune user-created non-gwt skill content"
        );
    }

    #[test]
    fn distribute_materializes_gwt_verify_skill_and_command() {
        // SPEC-1935 Phase 17 (FR-122): gwt-verify must materialize to both
        // Claude Code and Codex targets, alongside its references and the
        // slash-command wrapper.
        let dir = tempfile::tempdir().unwrap();
        distribute_to_worktree(dir.path()).unwrap();

        for relative in [
            ".claude/skills/gwt-verify/SKILL.md",
            ".claude/skills/gwt-verify/references/test-matrix.md",
            ".claude/skills/gwt-verify/references/playwright-runbook.md",
            ".claude/skills/gwt-verify/references/tooling-bootstrap.md",
            ".codex/skills/gwt-verify/SKILL.md",
            ".codex/skills/gwt-verify/references/test-matrix.md",
            ".codex/skills/gwt-verify/references/playwright-runbook.md",
            ".codex/skills/gwt-verify/references/tooling-bootstrap.md",
            ".claude/commands/gwt-verify.md",
        ] {
            let path = dir.path().join(relative);
            assert!(
                path.exists(),
                "gwt-verify materialization must produce {}",
                relative
            );
        }
    }

    #[test]
    fn distribute_creates_canonical_search_skills() {
        let dir = tempfile::tempdir().unwrap();
        distribute_to_worktree(dir.path()).unwrap();

        let claude_skill = dir.path().join(".claude/skills/gwt-search/SKILL.md");
        let codex_skill = dir.path().join(".codex/skills/gwt-search/SKILL.md");

        assert!(claude_skill.exists(), "expected {}", claude_skill.display());
        assert!(codex_skill.exists(), "expected {}", codex_skill.display());
    }

    #[test]
    fn distribute_does_not_create_retired_codex_hook_scripts() {
        let dir = tempfile::tempdir().unwrap();
        distribute_to_worktree(dir.path()).unwrap();
        assert!(
            !dir.path().join(".codex/hooks").exists(),
            "unexpected stale .codex/hooks directory"
        );
    }

    #[test]
    fn distribute_creates_claude_commands() {
        let dir = tempfile::tempdir().unwrap();
        distribute_to_worktree(dir.path()).unwrap();
        let cmd = dir.path().join(".claude/commands/gwt-manage-pr.md");
        assert!(cmd.exists(), "expected {}", cmd.display());
    }

    #[test]
    fn distribute_creates_canonical_search_command() {
        let dir = tempfile::tempdir().unwrap();
        distribute_to_worktree(dir.path()).unwrap();

        let command = dir.path().join(".claude/commands/gwt-search.md");
        assert!(command.exists(), "expected {}", command.display());

        let content = fs::read_to_string(&command).unwrap();
        assert!(content.contains(".claude/skills/gwt-search/SKILL.md"));
        assert!(!content.contains("gwt-file-search"));
    }

    #[test]
    fn distribute_does_not_create_file_search_assets() {
        let dir = tempfile::tempdir().unwrap();
        distribute_to_worktree(dir.path()).unwrap();

        let command = dir.path().join(".claude/commands/gwt-file-search.md");
        let claude_skill = dir.path().join(".claude/skills/gwt-file-search/SKILL.md");
        let codex_skill = dir.path().join(".codex/skills/gwt-file-search/SKILL.md");

        assert!(!command.exists(), "unexpected {}", command.display());
        assert!(
            !claude_skill.exists(),
            "unexpected {}",
            claude_skill.display()
        );
        assert!(
            !codex_skill.exists(),
            "unexpected {}",
            codex_skill.display()
        );
    }

    #[test]
    fn distribute_removes_untracked_stale_gwt_assets() {
        let dir = tempfile::tempdir().unwrap();

        let stale_skill = dir.path().join(".codex/skills/gwt-agent-read");
        let stale_command = dir.path().join(".claude/commands/gwt-retired-search.md");
        let stale_hook = dir
            .path()
            .join(".claude/hooks/scripts/gwt-legacy-hook.retired");

        fs::create_dir_all(stale_skill.join("nested")).unwrap();
        fs::create_dir_all(stale_command.parent().unwrap()).unwrap();
        fs::create_dir_all(stale_hook.parent().unwrap()).unwrap();
        fs::write(stale_skill.join("nested/SKILL.md"), "legacy").unwrap();
        fs::write(&stale_command, "legacy command").unwrap();
        fs::write(&stale_hook, "legacy hook").unwrap();

        distribute_to_worktree(dir.path()).unwrap();

        assert!(
            !stale_skill.exists(),
            "unexpected {}",
            stale_skill.display()
        );
        assert!(
            !stale_command.exists(),
            "unexpected {}",
            stale_command.display()
        );
        assert!(!stale_hook.exists(), "unexpected {}", stale_hook.display());
    }

    /// skill-system-and-hooks FR-238: a refresh never takes away a skill gwt
    /// is about to write again, only the files that skill no longer has.
    #[test]
    fn a_refresh_keeps_the_generated_skills_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let skills = dir.path().join(".claude/skills");
        let coordination = skills.join("gwt-coordination/SKILL.md");
        let pm = skills.join("gwt-pm/SKILL.md");
        let reference = skills.join("gwt-pm/references/resident-loop.md");
        let stale = [
            skills.join("gwt-pm/references/retired.md"),
            skills.join("gwt-pm/retired/notes.md"),
            skills.join("gwt-coordination/retired.md"),
        ];
        for path in [&coordination, &pm, &reference].into_iter().chain(&stale) {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "earlier").unwrap();
        }
        let apply_pm = |guidance| {
            plan_pm_distribution_to_worktree_for_targets(
                dir.path(),
                &[ManagedAssetTarget::ClaudeCode],
                TrackedAssetWritePolicy::PreserveTracked,
                guidance,
            )
            .unwrap()
            .apply()
            .unwrap()
        };
        apply_pm(crate::pm_guidance::managed_paths);
        for path in [&coordination, &pm, &reference] {
            assert_eq!(fs::read_to_string(path).unwrap(), "earlier", "{path:?}");
        }
        for path in &stale {
            assert!(!path.exists(), "{path:?}");
        }
        assert!(!skills.join("gwt-pm/retired").exists());

        // The overall PM's contract has no references.
        apply_pm(crate::overall_pm_guidance::managed_paths);
        assert!(pm.exists());
        assert!(!reference.exists());

        // A worktree that is not a PM's is not left with the PM's contract.
        distribute_to_worktree_for_targets(dir.path(), &[ManagedAssetTarget::ClaudeCode]).unwrap();
        assert!(coordination.exists());
        assert!(!skills.join("gwt-pm").exists());
    }

    #[test]
    fn a_second_refresh_writes_nothing_and_still_refuses_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let refresh =
            || distribute_to_worktree_for_targets(dir.path(), &[ManagedAssetTarget::Codex]);
        assert!(refresh().unwrap().files_written > 0);
        assert_eq!(refresh().unwrap().files_written, 0);

        // A link to a file with the right bytes is somebody else's file.
        #[cfg(unix)]
        {
            let skill = dir.path().join(".codex/skills/gwt-discussion/SKILL.md");
            let theirs = dir.path().join("theirs.md");
            fs::rename(&skill, &theirs).unwrap();
            std::os::unix::fs::symlink(&theirs, &skill).unwrap();
            assert!(refresh().unwrap_err().to_string().contains("symlink"));
        }
    }

    // SPEC #1942 fix: tracked gwt-managed assets are now preserved by
    // prune_dir_against_source so that newly committed skills/commands
    // are not deleted before they appear in the next binary build's
    // include_dir! snapshot.
    #[test]
    fn distribute_preserves_tracked_stale_gwt_assets() {
        let dir = tempfile::tempdir().unwrap();
        init_git_repo(dir.path());

        let tracked_command = dir.path().join(".claude/commands/gwt-retired-search.md");
        let tracked_hook = dir
            .path()
            .join(".codex/hooks/scripts/gwt-legacy-hook.retired");

        fs::create_dir_all(tracked_command.parent().unwrap()).unwrap();
        fs::create_dir_all(tracked_hook.parent().unwrap()).unwrap();
        fs::write(&tracked_command, "tracked command").unwrap();
        fs::write(&tracked_hook, "tracked hook").unwrap();

        track_path(dir.path(), ".claude/commands/gwt-retired-search.md");
        track_path(dir.path(), ".codex/hooks/scripts/gwt-legacy-hook.retired");

        distribute_to_worktree(dir.path()).unwrap();

        assert!(
            tracked_command.exists(),
            "tracked gwt command must be preserved: {}",
            tracked_command.display()
        );
        assert!(
            !tracked_hook.exists(),
            "retired codex gwt hook must be removed even when tracked: {}",
            tracked_hook.display()
        );
    }

    #[test]
    fn distribute_preserves_tracked_stale_gwt_skill_directories() {
        let dir = tempfile::tempdir().unwrap();
        init_git_repo(dir.path());

        let tracked_claude_skill = dir.path().join(".claude/skills/gwt-future-search/SKILL.md");
        let tracked_codex_skill = dir.path().join(".codex/skills/gwt-future-search/SKILL.md");

        fs::create_dir_all(tracked_claude_skill.parent().unwrap()).unwrap();
        fs::create_dir_all(tracked_codex_skill.parent().unwrap()).unwrap();
        fs::write(&tracked_claude_skill, "tracked future claude skill").unwrap();
        fs::write(&tracked_codex_skill, "tracked future codex skill").unwrap();

        track_path(dir.path(), ".claude/skills/gwt-future-search/SKILL.md");
        track_path(dir.path(), ".codex/skills/gwt-future-search/SKILL.md");

        distribute_to_worktree(dir.path()).unwrap();

        assert!(
            tracked_claude_skill.exists(),
            "tracked gwt skill dir must not be pruned before the running binary bundles it: {}",
            tracked_claude_skill.display()
        );
        assert!(
            tracked_codex_skill.exists(),
            "tracked codex gwt skill dir must not be pruned before the running binary bundles it: {}",
            tracked_codex_skill.display()
        );
    }

    // #3374: an ephemeral intake worktree must surface the embedded bundle
    // even where the project tracks gwt skills (the gwt repo itself). Tracked
    // gwt-* copies are refreshed; non-gwt tracked files stay untouched; a
    // tracked gwt dir absent from the bundle is still preserved (prune
    // protection is unchanged).
    #[test]
    fn distribute_override_policy_refreshes_stale_tracked_gwt_assets_only() {
        let dir = tempfile::tempdir().unwrap();
        init_git_repo(dir.path());

        let tracked_skill = dir.path().join(".claude/skills/gwt-manage-pr/SKILL.md");
        let tracked_future_skill = dir.path().join(".claude/skills/gwt-future-search/SKILL.md");
        let tracked_user_command = dir.path().join(".claude/commands/release.md");
        fs::create_dir_all(tracked_skill.parent().unwrap()).unwrap();
        fs::create_dir_all(tracked_future_skill.parent().unwrap()).unwrap();
        fs::create_dir_all(tracked_user_command.parent().unwrap()).unwrap();
        fs::write(&tracked_skill, "stale tracked skill").unwrap();
        fs::write(&tracked_future_skill, "tracked future skill").unwrap();
        fs::write(&tracked_user_command, "user release command").unwrap();
        track_path(dir.path(), ".claude/skills/gwt-manage-pr/SKILL.md");
        track_path(dir.path(), ".claude/skills/gwt-future-search/SKILL.md");
        track_path(dir.path(), ".claude/commands/release.md");

        distribute_to_worktree_for_targets_with_policy(
            dir.path(),
            &[ManagedAssetTarget::ClaudeCode],
            TrackedAssetWritePolicy::OverrideGwtManaged,
        )
        .unwrap();

        let refreshed = fs::read_to_string(&tracked_skill).unwrap();
        let bundled = CLAUDE_SKILLS
            .get_file("gwt-manage-pr/SKILL.md")
            .expect("bundled skill")
            .contents_utf8()
            .expect("utf8 bundled skill");
        assert_eq!(
            refreshed, bundled,
            "stale tracked gwt skill is refreshed from the embedded bundle"
        );
        assert_eq!(
            fs::read_to_string(&tracked_future_skill).unwrap(),
            "tracked future skill",
            "a tracked gwt skill absent from the bundle is still preserved"
        );
        assert_eq!(
            fs::read_to_string(&tracked_user_command).unwrap(),
            "user release command",
            "non-gwt tracked files are never overwritten"
        );
    }

    // Nested paths inside managed skill dirs: untracked stale files
    // are pruned, but tracked files are preserved.
    #[test]
    fn distribute_prunes_untracked_stale_nested_paths_but_preserves_tracked() {
        let dir = tempfile::tempdir().unwrap();
        init_git_repo(dir.path());

        let tracked_skill = dir.path().join(".claude/skills/gwt-manage-pr/SKILL.md");
        let untracked_nested = dir
            .path()
            .join(".claude/skills/gwt-manage-pr/references/legacy.md");
        let untracked_codex_nested = dir.path().join(".codex/skills/gwt-manage-pr/legacy.txt");

        fs::create_dir_all(tracked_skill.parent().unwrap()).unwrap();
        fs::create_dir_all(untracked_nested.parent().unwrap()).unwrap();
        fs::create_dir_all(untracked_codex_nested.parent().unwrap()).unwrap();
        fs::write(&tracked_skill, "tracked skill").unwrap();
        fs::write(&untracked_nested, "legacy nested file").unwrap();
        fs::write(&untracked_codex_nested, "legacy codex file").unwrap();

        // Only track the SKILL.md, NOT the nested legacy files.
        track_path(dir.path(), ".claude/skills/gwt-manage-pr/SKILL.md");

        distribute_to_worktree(dir.path()).unwrap();

        assert_eq!(fs::read_to_string(&tracked_skill).unwrap(), "tracked skill");
        assert!(
            !untracked_nested.exists(),
            "untracked stale nested file should be pruned: {}",
            untracked_nested.display()
        );
        assert!(
            !untracked_codex_nested.exists(),
            "untracked stale codex nested file should be pruned: {}",
            untracked_codex_nested.display()
        );
    }

    #[test]
    fn prune_stale_gwt_assets_removes_extras_without_materializing_bundle() {
        let dir = tempfile::tempdir().unwrap();

        let stale_command = dir.path().join(".claude/commands/gwt-retired-search.md");
        let stale_skill = dir.path().join(".codex/skills/gwt-agent-read/SKILL.md");
        let stale_hook = dir
            .path()
            .join(".claude/hooks/scripts/gwt-legacy-hook.retired");

        fs::create_dir_all(stale_command.parent().unwrap()).unwrap();
        fs::create_dir_all(stale_skill.parent().unwrap()).unwrap();
        fs::create_dir_all(stale_hook.parent().unwrap()).unwrap();
        fs::write(&stale_command, "legacy command").unwrap();
        fs::write(&stale_skill, "legacy skill").unwrap();
        fs::write(&stale_hook, "legacy hook").unwrap();

        let removed = prune_stale_gwt_assets(dir.path()).unwrap();

        assert_eq!(removed, 5);
        assert!(
            !stale_command.exists(),
            "unexpected {}",
            stale_command.display()
        );
        assert!(
            !stale_skill.exists(),
            "unexpected {}",
            stale_skill.display()
        );
        assert!(!stale_hook.exists(), "unexpected {}", stale_hook.display());
        assert!(
            !dir.path().join(".claude/hooks").exists(),
            "unexpected stale .claude/hooks directory"
        );
        assert!(
            !dir.path()
                .join(".claude/skills/gwt-manage-pr/SKILL.md")
                .exists(),
            "prune-only sweep must not materialize bundle assets"
        );
    }

    #[test]
    fn prune_stale_gwt_assets_removes_empty_retired_hook_dirs() {
        let dir = tempfile::tempdir().unwrap();

        fs::create_dir_all(dir.path().join(".claude/hooks")).unwrap();
        fs::create_dir_all(dir.path().join(".codex/hooks")).unwrap();

        let removed = prune_stale_gwt_assets(dir.path()).unwrap();

        assert_eq!(removed, 2);
        assert!(
            !dir.path().join(".claude/hooks").exists(),
            "unexpected stale .claude/hooks directory"
        );
        assert!(
            !dir.path().join(".codex/hooks").exists(),
            "unexpected stale .codex/hooks directory"
        );
    }

    #[test]
    fn distribute_does_not_create_retired_claude_hook_scripts() {
        let dir = tempfile::tempdir().unwrap();
        distribute_to_worktree(dir.path()).unwrap();
        assert!(
            !dir.path().join(".claude/hooks").exists(),
            "unexpected stale .claude/hooks directory"
        );
    }

    #[test]
    fn distribute_overwrites_existing_files() {
        let dir = tempfile::tempdir().unwrap();
        let skill_md = dir.path().join(".claude/skills/gwt-manage-pr/SKILL.md");
        fs::create_dir_all(skill_md.parent().unwrap()).unwrap();
        fs::write(&skill_md, "old content").unwrap();

        distribute_to_worktree(dir.path()).unwrap();

        let content = fs::read_to_string(&skill_md).unwrap();
        assert_ne!(content, "old content");
        assert!(content.contains("gwt-manage-pr"));
    }

    #[test]
    fn distribute_preserves_tracked_managed_assets() {
        let dir = tempfile::tempdir().unwrap();
        init_git_repo(dir.path());

        let tracked_skill = dir.path().join(".claude/skills/gwt-manage-pr/SKILL.md");
        let tracked_command = dir.path().join(".claude/commands/gwt-manage-pr.md");
        let tracked_codex_skill = dir.path().join(".codex/skills/gwt-manage-pr/SKILL.md");

        fs::create_dir_all(tracked_skill.parent().unwrap()).unwrap();
        fs::create_dir_all(tracked_command.parent().unwrap()).unwrap();
        fs::create_dir_all(tracked_codex_skill.parent().unwrap()).unwrap();
        fs::write(&tracked_skill, "tracked skill").unwrap();
        fs::write(&tracked_command, "tracked command").unwrap();
        fs::write(&tracked_codex_skill, "tracked codex skill").unwrap();

        track_path(dir.path(), ".claude/skills/gwt-manage-pr/SKILL.md");
        track_path(dir.path(), ".claude/commands/gwt-manage-pr.md");
        track_path(dir.path(), ".codex/skills/gwt-manage-pr/SKILL.md");

        distribute_to_worktree(dir.path()).unwrap();

        assert_eq!(fs::read_to_string(&tracked_skill).unwrap(), "tracked skill");
        assert_eq!(
            fs::read_to_string(&tracked_command).unwrap(),
            "tracked command"
        );
        assert_eq!(
            fs::read_to_string(&tracked_codex_skill).unwrap(),
            "tracked codex skill"
        );
    }

    #[test]
    fn distribute_preserves_tracked_bundled_discussion_command() {
        let dir = tempfile::tempdir().unwrap();
        init_git_repo(dir.path());

        let tracked_command = dir.path().join(".claude/commands/gwt-discussion.md");
        fs::create_dir_all(tracked_command.parent().unwrap()).unwrap();
        fs::write(&tracked_command, "tracked discussion command").unwrap();

        track_path(dir.path(), ".claude/commands/gwt-discussion.md");

        distribute_to_worktree(dir.path()).unwrap();

        assert_eq!(
            fs::read_to_string(&tracked_command).unwrap(),
            "tracked discussion command"
        );
    }

    #[test]
    fn distribute_restores_missing_tracked_bundled_discussion_command() {
        let dir = tempfile::tempdir().unwrap();
        init_git_repo(dir.path());

        let tracked_command = dir.path().join(".claude/commands/gwt-discussion.md");
        fs::create_dir_all(tracked_command.parent().unwrap()).unwrap();
        fs::write(&tracked_command, "tracked discussion command").unwrap();

        track_path(dir.path(), ".claude/commands/gwt-discussion.md");
        fs::remove_file(&tracked_command).unwrap();

        distribute_to_worktree(dir.path()).unwrap();

        let content = fs::read_to_string(&tracked_command).unwrap();
        assert!(
            content.contains("gwt Discussion Command"),
            "missing tracked bundled command should be restored from the current bundle"
        );
    }

    #[test]
    fn root_level_protection_skips_nested_assets() {
        let worktree = Path::new("/tmp/repo");
        let protected_roots = HashSet::from([
            PathBuf::from(".claude/skills"),
            PathBuf::from(".codex/skills"),
        ]);

        assert!(should_skip_tracked_path(
            worktree,
            &worktree.join(".claude/skills/gwt-manage-pr/SKILL.md"),
            &protected_roots,
        ));
        assert!(should_skip_tracked_path(
            worktree,
            &worktree.join(".codex/skills/gwt-agent/SKILL.md"),
            &protected_roots,
        ));
    }

    fn init_git_repo(worktree: &Path) {
        assert!(hidden_command("git")
            .arg("init")
            .arg(worktree)
            .status()
            .unwrap()
            .success());
    }

    fn track_path(worktree: &Path, relative_path: &str) {
        assert!(hidden_command("git")
            .arg("-C")
            .arg(worktree)
            .arg("add")
            .arg(relative_path)
            .status()
            .unwrap()
            .success());
    }
}
