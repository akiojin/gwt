//! Manage `.git/info/exclude` entries for gwt-distributed assets.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use gwt_core::process::hidden_command;

use crate::distribute::ManagedAssetTarget;

const WORK_EVENT_BUCKET_GLOB: &str = "!.gwt/work/events/[0-9a-f][0-9a-f]/";
const WORK_EVENT_BUCKET_CONTENTS_GLOB: &str = ".gwt/work/events/[0-9a-f][0-9a-f]/*";

fn canonical_bucketed_work_event_shard_glob() -> String {
    format!(
        "!.gwt/work/events/[0-9a-f][0-9a-f]/{}.jsonl",
        "[0-9a-f]".repeat(64)
    )
}

const BEGIN_MARKER: &str = "# gwt-managed-begin";
const END_MARKER: &str = "# gwt-managed-end";
const LEGACY_BEGIN_MARKER: &str = "# BEGIN gwt managed local assets";
const LEGACY_END_MARKER: &str = "# END gwt managed local assets";
#[cfg(test)]
const FLAT_WORK_EVENT_SHARD_GLOB: &str =
    "!.gwt/work/events/[0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f].jsonl";

/// Update `.git/info/exclude` to include gwt-managed asset exclusions.
///
/// Preserves existing user entries. gwt-managed entries are delimited by
/// `# gwt-managed-begin` / `# gwt-managed-end` markers and replaced on
/// each call.
pub fn update_git_exclude(worktree: &Path) -> io::Result<()> {
    write_git_exclude(worktree, replace_managed_block)
}

pub fn update_git_exclude_for_targets(
    worktree: &Path,
    targets: &[ManagedAssetTarget],
) -> io::Result<()> {
    write_git_exclude(worktree, |existing| {
        replace_managed_block_for_targets(existing, targets)
    })
}

fn write_git_exclude(
    worktree: &Path,
    replace: impl FnOnce(&str) -> io::Result<String>,
) -> io::Result<()> {
    let exclude_path = resolve_git_exclude_path(worktree)?;

    // Create parent directory if needed
    if let Some(parent) = exclude_path.parent() {
        crate::asset_io::create_dir_all(parent)?;
    }

    let existing = if exclude_path.exists() {
        fs::read_to_string(&exclude_path)?
    } else {
        String::new()
    };

    let updated = replace(&existing)?;
    crate::asset_io::write(&exclude_path, updated)?;

    Ok(())
}

fn resolve_git_exclude_path(worktree: &Path) -> io::Result<PathBuf> {
    let output = hidden_command("git")
        .arg("-C")
        .arg(worktree)
        .args(["rev-parse", "--git-path", "info/exclude"])
        .output()?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(io::Error::other(format!(
            "failed to resolve git exclude path: {}",
            stderr.trim()
        )));
    }

    let resolved = String::from_utf8_lossy(&output.stdout);
    let resolved = resolved.trim();
    if resolved.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "git rev-parse --git-path info/exclude returned an empty path",
        ));
    }

    let path = PathBuf::from(resolved);
    if path.is_absolute() {
        Ok(path)
    } else {
        Ok(worktree.join(path))
    }
}

fn replace_managed_block(content: &str) -> io::Result<String> {
    let mut patterns = exclude_patterns_for_targets(&ManagedAssetTarget::ALL);
    push_unique(&mut patterns, "docker-compose.override.yml");
    replace_managed_block_with_patterns(content, &patterns)
}

fn replace_managed_block_for_targets(
    content: &str,
    targets: &[ManagedAssetTarget],
) -> io::Result<String> {
    // Every worktree of a repository shares this file, and another one may
    // still hold assets of a provider that this one does not use.
    let mut targets = targets.to_vec();
    targets.extend(targets_in_managed_block(content));
    let patterns = exclude_patterns_for_targets(&targets);
    replace_managed_block_with_patterns(content, &patterns)
}

/// The targets the current managed block excludes. The legacy block is not
/// read: its patterns covered every provider, used or not.
fn targets_in_managed_block(content: &str) -> Vec<ManagedAssetTarget> {
    content
        .lines()
        .map(str::trim)
        .skip_while(|line| *line != BEGIN_MARKER)
        .take_while(|line| *line != END_MARKER)
        .filter_map(|line| match line {
            ".claude/skills/gwt-*" => Some(ManagedAssetTarget::ClaudeCode),
            ".codex/skills/gwt-*" => Some(ManagedAssetTarget::Codex),
            ".agents/plugins/gwt/" => Some(ManagedAssetTarget::Antigravity),
            // Any target adds this one; Hermes adds nothing else.
            ".gwt/*" => Some(ManagedAssetTarget::Hermes),
            _ => None,
        })
        .collect()
}

fn replace_managed_block_with_patterns(content: &str, patterns: &[String]) -> io::Result<String> {
    let mut result = String::new();
    let mut in_managed_block = false;
    let mut in_legacy_managed_block = false;

    for line in content.lines() {
        if line.trim() == BEGIN_MARKER {
            if in_managed_block {
                return Err(malformed_marker_error(
                    "nested begin marker in gwt-managed exclude block",
                ));
            }
            in_managed_block = true;
            continue;
        }
        if line.trim() == LEGACY_BEGIN_MARKER {
            if in_legacy_managed_block {
                return Err(malformed_marker_error(
                    "nested begin marker in legacy gwt-managed exclude block",
                ));
            }
            in_legacy_managed_block = true;
            continue;
        }
        if line.trim() == END_MARKER {
            if !in_managed_block {
                return Err(malformed_marker_error(
                    "end marker without matching begin marker in gwt-managed exclude block",
                ));
            }
            in_managed_block = false;
            continue;
        }
        if line.trim() == LEGACY_END_MARKER {
            if !in_legacy_managed_block {
                return Err(malformed_marker_error(
                    "legacy end marker without matching begin marker in gwt-managed exclude block",
                ));
            }
            in_legacy_managed_block = false;
            continue;
        }
        if !in_managed_block && !in_legacy_managed_block {
            result.push_str(line);
            result.push('\n');
        }
    }

    if in_managed_block {
        return Err(malformed_marker_error(
            "unterminated gwt-managed exclude block",
        ));
    }
    if in_legacy_managed_block {
        return Err(malformed_marker_error(
            "unterminated legacy gwt-managed exclude block",
        ));
    }

    // Remove trailing blank lines before appending managed block
    let trimmed = result.trim_end();
    let mut final_content = if trimmed.is_empty() {
        String::new()
    } else {
        format!("{trimmed}\n")
    };

    if !patterns.is_empty() {
        // Append managed block
        final_content.push('\n');
        final_content.push_str(BEGIN_MARKER);
        final_content.push('\n');
        for pattern in patterns {
            final_content.push_str(pattern);
            final_content.push('\n');
        }
        final_content.push_str(END_MARKER);
        final_content.push('\n');
    }

    Ok(final_content)
}

fn exclude_patterns_for_targets(targets: &[ManagedAssetTarget]) -> Vec<String> {
    let mut patterns = Vec::new();
    // Gemini is retired, but older gwt versions materialized assets under
    // `.gemini/` that still sit untracked in existing worktrees, whichever
    // targets remain there (Issue #2790).
    push_unique(&mut patterns, ".gemini/skills/gwt-*");
    push_unique(&mut patterns, ".gemini/commands/gwt-*");
    // A Docker launch writes this file whichever agent it starts.
    push_unique(&mut patterns, "docker-compose.gwt.override.yml");
    if targets.is_empty() {
        return patterns;
    }
    // project-local `.gwt/` holds gwt-managed files (project.toml,
    // discussion.md, agent homes). Exclude its contents broadly, then carve out
    // only the tracked Work persistent core: the frozen legacy event history,
    // immutable per-event shards, and the board remote-root registry
    // (SPEC-2359 W-33b). Only canonical bucketed shards are carved out for new
    // writes; flat W-33 shards remain ignored read compatibility. Writer temp
    // residue stays ignored. memory.md /
    // discussions.md moved to the
    // machine-local home work-notes dir (SPEC-3214); a legacy repo-local copy
    // remains a read fallback. `.gwt/*` excludes the children without
    // excluding the `.gwt/` directory itself, so the later `!.gwt/work/`
    // negation can re-include the Work directory (re-inclusion is impossible
    // only when a parent directory is excluded).
    push_unique(&mut patterns, ".gwt/*");
    push_unique(&mut patterns, "!.gwt/work/");
    push_unique(&mut patterns, ".gwt/work/*");
    push_unique(&mut patterns, "!.gwt/work/events.jsonl");
    push_unique(&mut patterns, "!.gwt/work/events/");
    push_unique(&mut patterns, ".gwt/work/events/*");
    push_unique(&mut patterns, WORK_EVENT_BUCKET_GLOB);
    push_unique(&mut patterns, WORK_EVENT_BUCKET_CONTENTS_GLOB);
    push_unique(&mut patterns, &canonical_bucketed_work_event_shard_glob());
    push_unique(&mut patterns, ".gwt/work/events/.*.jsonl.create-*");
    push_unique(
        &mut patterns,
        ".gwt/work/events/[0-9a-f][0-9a-f]/.*.jsonl.create-*",
    );
    push_unique(&mut patterns, "!.gwt/work/board-remote-roots.jsonl");
    if targets.contains(&ManagedAssetTarget::ClaudeCode) {
        push_unique(&mut patterns, ".claude/skills/gwt-*");
        push_unique(&mut patterns, ".claude/commands/gwt-*");
        push_unique(&mut patterns, ".claude/settings.local.json");
    }
    if targets.contains(&ManagedAssetTarget::Codex) {
        push_unique(&mut patterns, ".codex/skills/gwt-*");
    }
    if targets.contains(&ManagedAssetTarget::Antigravity) {
        push_unique(&mut patterns, ".agents/plugins/gwt/");
    }
    // OpenCode / OpenClaw / Hermes need no additional pattern: their agent
    // homes (`.gwt/opencode/`, `.gwt/openclaw/`, `.gwt/hermes/`) are
    // subsumed by the broad `.gwt/` pattern above.
    patterns
}

fn push_unique(patterns: &mut Vec<String>, pattern: &str) {
    if !patterns.iter().any(|candidate| candidate == pattern) {
        patterns.push(pattern.to_string());
    }
}

fn malformed_marker_error(detail: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("malformed gwt-managed exclude markers: {detail}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(any(unix, windows))]
    #[test]
    fn update_git_exclude_rejects_symlink_mutation() {
        let repo = tempfile::tempdir().unwrap();
        let status = hidden_command("git")
            .arg("-C")
            .arg(repo.path())
            .arg("init")
            .status()
            .unwrap();
        assert!(status.success());
        let external = tempfile::tempdir().unwrap();
        let sentinel = external.path().join("exclude");
        fs::write(&sentinel, "sentinel\n").unwrap();
        let exclude = resolve_git_exclude_path(repo.path()).unwrap();
        let target = exclude.parent().unwrap();
        fs::remove_file(&exclude).unwrap();
        fs::remove_dir(target).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(external.path(), target).unwrap();
        #[cfg(windows)]
        {
            let output = hidden_command("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(target.components().collect::<PathBuf>())
                .arg(external.path().components().collect::<PathBuf>())
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
        }

        let error = update_git_exclude(repo.path()).unwrap_err();
        assert!(error.to_string().contains("write"), "{error}");
        assert!(
            error.to_string().contains(&target.display().to_string()),
            "{error}"
        );
        assert_eq!(fs::read_to_string(sentinel).unwrap(), "sentinel\n");
    }

    #[test]
    fn adds_managed_block_to_empty_file() {
        let result = replace_managed_block("").unwrap();
        assert!(result.contains(BEGIN_MARKER));
        assert!(result.contains(END_MARKER));
        assert!(result.contains(".claude/skills/gwt-*"));
        assert!(result.contains(".codex/skills/gwt-*"));
        assert!(result.contains("\n.gwt/*\n"));
        assert!(result.contains("\n!.gwt/work/\n"));
        assert!(result.contains("docker-compose.override.yml"));
        assert!(!result.contains(".gwt/discussion.md"));
        assert!(!result.contains(".gwt/opencode/"));
        assert!(!result.contains(".gwt/openclaw/"));
        assert!(!result.contains(".gwt/hermes/"));
        assert!(!result.contains(".codex/hooks.json"));
        assert!(!result.contains(".codex/hooks/scripts/gwt-*"));
        assert!(!result.contains(".agents/skills/gwt-*"));
    }

    /// Issue #2790: Gemini is retired, but worktrees still hold the
    /// `.gemini/` assets older gwt versions materialized there.
    #[test]
    fn excludes_retired_gemini_residue_for_any_target() {
        for result in [
            replace_managed_block("").unwrap(),
            replace_managed_block_for_targets("", &[ManagedAssetTarget::Hermes]).unwrap(),
            replace_managed_block_for_targets("", &[]).unwrap(),
        ] {
            for pattern in [".gemini/skills/gwt-*", ".gemini/commands/gwt-*"] {
                assert!(
                    result.lines().any(|line| line == pattern),
                    "managed block must contain {pattern:?}: {result}"
                );
            }
        }
    }

    /// The override that gwt writes for Docker names a path of this machine
    /// and must not look like a change of the agent.
    #[test]
    fn excludes_the_generated_docker_override_for_any_target() {
        for result in [
            replace_managed_block("").unwrap(),
            replace_managed_block_for_targets("", &[ManagedAssetTarget::Codex]).unwrap(),
            replace_managed_block_for_targets("", &[]).unwrap(),
        ] {
            assert!(
                result
                    .lines()
                    .any(|line| line == "docker-compose.gwt.override.yml"),
                "{result}"
            );
        }
    }

    /// The file is shared by all worktrees of a repository: a refresh for one
    /// provider keeps the exclusions another worktree needs.
    #[test]
    fn scoped_refresh_keeps_the_patterns_of_other_providers() {
        let codex = replace_managed_block_for_targets("", &[ManagedAssetTarget::Codex]).unwrap();
        let both =
            replace_managed_block_for_targets(&codex, &[ManagedAssetTarget::ClaudeCode]).unwrap();
        for pattern in [
            ".claude/skills/gwt-*",
            ".claude/commands/gwt-*",
            ".claude/settings.local.json",
            ".codex/skills/gwt-*",
        ] {
            assert_eq!(
                both.lines().filter(|line| *line == pattern).count(),
                1,
                "{pattern}: {both}"
            );
        }
        let no_provider: &[ManagedAssetTarget] = &[];
        for targets in [no_provider, &[ManagedAssetTarget::Codex]] {
            assert_eq!(
                replace_managed_block_for_targets(&both, targets).unwrap(),
                both
            );
        }

        let hermes = replace_managed_block_for_targets("", &[ManagedAssetTarget::Hermes]).unwrap();
        assert_eq!(
            replace_managed_block_for_targets(&hermes, &[]).unwrap(),
            hermes,
            "a worktree without a provider must not expose the `.gwt/` of others"
        );
    }

    #[test]
    fn refreshing_one_worktree_keeps_the_assets_of_another_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_git_repo(&repo);
        git_commit_allow_empty(&repo, "initial commit");
        let codex = dir.path().join("wt-codex");
        let claude = dir.path().join("wt-claude");
        git_add_worktree(&repo, &codex, "feature/codex");
        git_add_worktree(&repo, &claude, "feature/claude");
        let skill = codex.join(".codex/skills/gwt-execute/SKILL.md");
        fs::create_dir_all(skill.parent().unwrap()).unwrap();
        fs::write(&skill, "managed").unwrap();

        update_git_exclude_for_targets(&codex, &[ManagedAssetTarget::Codex]).unwrap();
        update_git_exclude_for_targets(&claude, &[ManagedAssetTarget::ClaudeCode]).unwrap();

        let status = hidden_command("git")
            .args(["status", "--porcelain", "--untracked-files=all"])
            .current_dir(&codex)
            .output()
            .unwrap();
        assert!(status.status.success(), "{status:?}");
        assert_eq!(String::from_utf8_lossy(&status.stdout), "");
    }

    #[test]
    fn adds_only_requested_provider_patterns() {
        let result = replace_managed_block_for_targets("", &[ManagedAssetTarget::Hermes]).unwrap();

        assert!(result.contains(BEGIN_MARKER));
        assert!(result.contains("\n.gwt/*\n"));
        assert!(result.contains("\n!.gwt/work/\n"));
        assert!(!result.contains(".claude/skills/gwt-*"));
        assert!(!result.contains(".codex/skills/gwt-*"));
        assert!(!result.contains(".gwt/discussion.md"));
        assert!(!result.contains(".gwt/hermes/"));
        assert!(!result.contains(".gwt/opencode/"));
        assert!(!result.contains(".gwt/openclaw/"));
    }

    #[test]
    fn excludes_gwt_contents_but_carves_out_tracked_work_dir() {
        let result = replace_managed_block("").unwrap();
        assert!(
            result.contains("\n.gwt/*\n"),
            "managed block should exclude `.gwt/` contents via `.gwt/*`: {result}"
        );
        assert!(
            result.contains("\n!.gwt/work/\n"),
            "managed block should carve out the tracked `.gwt/work/` dir: {result}"
        );
        // The negation must follow the broad exclusion so the Work dir is
        // re-included (gitignore evaluates patterns top-to-bottom).
        let exclude_idx = result.find("\n.gwt/*\n").unwrap();
        let carveout_idx = result.find("\n!.gwt/work/\n").unwrap();
        assert!(
            exclude_idx < carveout_idx,
            "`.gwt/*` must precede `!.gwt/work/` so the carve-out re-includes: {result}"
        );

        let canonical_shard_glob = canonical_bucketed_work_event_shard_glob();
        for pattern in [
            ".gwt/work/*",
            "!.gwt/work/events.jsonl",
            "!.gwt/work/events/",
            WORK_EVENT_BUCKET_GLOB,
            WORK_EVENT_BUCKET_CONTENTS_GLOB,
            canonical_shard_glob.as_str(),
            ".gwt/work/events/.*.jsonl.create-*",
            ".gwt/work/events/[0-9a-f][0-9a-f]/.*.jsonl.create-*",
            "!.gwt/work/board-remote-roots.jsonl",
        ] {
            assert!(
                result.lines().any(|line| line == pattern),
                "managed block must contain canonical Work tracking pattern {pattern:?}: {result}"
            );
        }

        let work_exclude_idx = result.find("\n.gwt/work/*\n").unwrap();
        let shard_dir_idx = result.find("\n!.gwt/work/events/\n").unwrap();
        let bucket_dir_idx = result
            .find(&format!("\n{WORK_EVENT_BUCKET_GLOB}\n"))
            .unwrap();
        let shard_idx = result.find(&format!("\n{canonical_shard_glob}\n")).unwrap();
        let writer_temp_idx = result
            .find("\n.gwt/work/events/[0-9a-f][0-9a-f]/.*.jsonl.create-*\n")
            .unwrap();
        assert!(
            carveout_idx < work_exclude_idx
                && work_exclude_idx < shard_dir_idx
                && shard_dir_idx < bucket_dir_idx
                && bucket_dir_idx < shard_idx
                && shard_idx < writer_temp_idx,
            "Work exclusions must track immutable shards while the later writer-temp pattern stays ignored: {result}"
        );
        assert!(
            !result.lines().any(|line| line == FLAT_WORK_EVENT_SHARD_GLOB),
            "flat W-33 shards must remain read-only compatibility, not a new-write carve-out: {result}"
        );
    }

    #[test]
    fn does_not_emit_individual_gwt_subpaths_when_broad_pattern_included() {
        let result = replace_managed_block("").unwrap();
        assert!(
            !result.contains(".gwt/discussion.md"),
            "individual .gwt/discussion.md must be subsumed by broad .gwt/ pattern: {result}"
        );
        assert!(
            !result.contains(".gwt/hermes/"),
            "individual .gwt/hermes/ must be subsumed by broad .gwt/ pattern: {result}"
        );
        assert!(
            !result.contains(".gwt/opencode/"),
            "individual .gwt/opencode/ must be subsumed by broad .gwt/ pattern: {result}"
        );
        assert!(
            !result.contains(".gwt/openclaw/"),
            "individual .gwt/openclaw/ must be subsumed by broad .gwt/ pattern: {result}"
        );
    }

    #[test]
    fn broad_gwt_dir_pattern_present_for_single_provider_target() {
        let result = replace_managed_block_for_targets("", &[ManagedAssetTarget::Codex]).unwrap();
        assert!(
            result.contains("\n.gwt/*\n") && result.contains("\n!.gwt/work/\n"),
            "single-target managed block should exclude `.gwt/` contents but carve out `.gwt/work/`: {result}"
        );
        assert!(
            !result.contains(".gwt/discussion.md"),
            "single-target managed block should not emit .gwt/discussion.md separately: {result}"
        );
    }

    #[test]
    fn replaces_legacy_broad_managed_block_with_scoped_patterns() {
        let existing = "\
user-entry
# BEGIN gwt managed local assets
/.gwt/
/.codex/skills/gwt-*/
/.claude/skills/gwt-*/
# END gwt managed local assets
";

        let result =
            replace_managed_block_for_targets(existing, &[ManagedAssetTarget::Codex]).unwrap();

        assert!(result.contains("user-entry"));
        assert!(result.contains(".codex/skills/gwt-*"));
        assert!(!result.contains("/.gwt/"));
        assert!(!result.contains(".claude/skills/gwt-*"));
        assert!(!result.contains("# BEGIN gwt managed local assets"));
    }

    #[test]
    fn preserves_user_entries() {
        let existing = "my-custom-pattern\nanother-pattern\n";
        let result = replace_managed_block(existing).unwrap();
        assert!(result.contains("my-custom-pattern"));
        assert!(result.contains("another-pattern"));
        assert!(result.contains(BEGIN_MARKER));
    }

    #[test]
    fn replaces_existing_managed_block() {
        let existing = format!(
            "user-entry\n{}\nold-gwt-pattern\n{}\nuser-entry-2\n",
            BEGIN_MARKER, END_MARKER
        );
        let result = replace_managed_block(&existing).unwrap();
        assert!(!result.contains("old-gwt-pattern"));
        assert!(result.contains("user-entry"));
        assert!(result.contains("user-entry-2"));
        assert!(result.contains(".claude/skills/gwt-*"));
    }

    #[test]
    fn update_git_exclude_creates_file_if_missing() {
        let dir = tempfile::tempdir().unwrap();
        let worktree = dir.path();
        init_git_repo(worktree);

        update_git_exclude(worktree).unwrap();

        let content = fs::read_to_string(git_resolved_exclude_path(worktree)).unwrap();
        assert!(content.contains(BEGIN_MARKER));
        assert!(content.contains(".claude/skills/gwt-*"));
        assert!(content.contains("docker-compose.override.yml"));
    }

    #[test]
    fn update_git_exclude_updates_git_resolved_path_for_linked_worktree() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_git_repo(&repo);
        git_commit_allow_empty(&repo, "initial commit");

        let worktree = dir.path().join("wt-linked");
        git_add_worktree(&repo, &worktree, "feature/linked");
        assert!(
            worktree.join(".git").is_file(),
            "linked worktree should have a .git file"
        );

        update_git_exclude(&worktree).unwrap();

        let exclude_path = git_resolved_exclude_path(&worktree);
        let content = fs::read_to_string(&exclude_path).unwrap();
        assert!(content.contains(BEGIN_MARKER));
        assert!(content.contains("docker-compose.override.yml"));
        assert!(!content.contains(".codex/hooks.json"));
        assert!(
            !worktree.join(".git/info/exclude").exists(),
            "linked worktree should not create a nested path under the .git file"
        );
    }

    #[test]
    fn update_git_exclude_returns_error_without_modifying_file_when_markers_are_malformed() {
        let dir = tempfile::tempdir().unwrap();
        let worktree = dir.path();
        init_git_repo(worktree);

        let exclude_path = git_resolved_exclude_path(worktree);
        fs::create_dir_all(exclude_path.parent().unwrap()).unwrap();
        let malformed = format!("user-entry\n{BEGIN_MARKER}\nstale-pattern\n");
        fs::write(&exclude_path, &malformed).unwrap();

        let error = update_git_exclude(worktree).expect_err("malformed managed block should fail");
        assert_eq!(
            fs::read_to_string(&exclude_path).unwrap(),
            malformed,
            "malformed managed block should be left untouched"
        );
        assert!(
            error.to_string().contains("malformed"),
            "error should explain the malformed marker state: {error}"
        );
    }

    fn init_git_repo(path: &Path) {
        let init = hidden_command("git")
            .arg("init")
            .arg(path)
            .output()
            .unwrap();
        assert!(init.status.success(), "git init failed: {:?}", init);

        let email = hidden_command("git")
            .args(["config", "user.email", "test@example.com"])
            .current_dir(path)
            .output()
            .unwrap();
        assert!(email.status.success(), "git config user.email failed");

        let name = hidden_command("git")
            .args(["config", "user.name", "Test User"])
            .current_dir(path)
            .output()
            .unwrap();
        assert!(name.status.success(), "git config user.name failed");
    }

    fn git_commit_allow_empty(path: &Path, message: &str) {
        let output = hidden_command("git")
            .args(["commit", "--allow-empty", "-m", message])
            .current_dir(path)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git commit failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn git_add_worktree(repo: &Path, worktree: &Path, branch: &str) {
        let output = hidden_command("git")
            .args(["worktree", "add", "-b", branch, worktree.to_str().unwrap()])
            .current_dir(repo)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git worktree add failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn git_resolved_exclude_path(worktree: &Path) -> std::path::PathBuf {
        let output = hidden_command("git")
            .args(["rev-parse", "--git-path", "info/exclude"])
            .current_dir(worktree)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git rev-parse --git-path info/exclude failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let resolved = String::from_utf8(output.stdout).unwrap();
        let path = std::path::PathBuf::from(resolved.trim());
        if path.is_absolute() {
            path
        } else {
            worktree.join(path)
        }
    }
}
