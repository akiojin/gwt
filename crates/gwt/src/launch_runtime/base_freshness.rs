//! Issue #4624: inspect a reused Issue checkout before launching its next agent.

use std::path::Path;

use gwt_core::coordination::{
    AuthorKind, BoardEntryDraft, BoardEntryKind, BoardMention, BoardMentionTargetKind,
};

/// `japanese` or `english`, whichever gwt writes.
fn said<'a>(japanese: &'a str, english: &'a str) -> &'a str {
    if crate::narrative::in_japanese() {
        japanese
    } else {
        english
    }
}

/// Called under the branch materialization lock, including preset working dirs.
/// A freshness failure is diagnostic, never a reason to reset/stash or to hide
/// an otherwise usable checkout from its agent.
pub(super) fn refresh_and_record(repo: &Path, branch: &str, worktree: &Path) {
    let (body, board_root) = match inspect_and_refresh(repo, branch, worktree) {
        Ok(body) => (body, worktree),
        Err(error) => (
            format!(
                "{}: branch={branch} base={}\n{}: {error}\n{}",
                said("起動時の base 確認", "Base check at the start"),
                gwt_git::integration_base_ref(repo),
                said("確認失敗", "The check failed"),
                said(
                    "鮮度は保証できません。担当が確認してください。",
                    "The checkout may be out of date. Check it before you work.",
                ),
            ),
            repo,
        ),
    };
    tracing::info!(branch, worktree = %worktree.display(), report = %body, "launch base freshness");
    let mut draft = BoardEntryDraft::new(AuthorKind::System, "gwt", BoardEntryKind::Status, body);
    draft.origin.branch = branch.to_string();
    draft.mentions = vec![BoardMention::new(BoardMentionTargetKind::Branch, branch)];
    if let Ok(entry) = draft.finalize() {
        // The validated working tree is already known. Passing its common
        // directory makes Board repeatedly ask Git for a nonexistent toplevel.
        if let Err(error) = crate::board_provider::post_entry_outcome(board_root, entry) {
            tracing::warn!(%error, branch, "launch base freshness Board delivery failed; see launch log");
        }
    }
}

fn git_output(worktree: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let output = gwt_core::process::run_git_logged(args, Some(worktree))
        .map_err(|error| format!("git {args:?}: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(output.stdout)
}

fn git_text(worktree: &Path, args: &[&str]) -> Result<String, String> {
    String::from_utf8(git_output(worktree, args)?)
        .map(|text| text.trim().to_string())
        .map_err(|error| error.to_string())
}

fn inspect_and_refresh(repo: &Path, branch: &str, worktree: &Path) -> Result<String, String> {
    // A caller-provided cwd is not proof that this is the requested checkout.
    let actual_repo =
        gwt_git::worktree::main_worktree_root(worktree).map_err(|error| error.to_string())?;
    if !super::same_worktree_path(repo, &actual_repo) {
        return Err(
            "preset working directory belongs to another repository; unchanged".to_string(),
        );
    }
    // Each Git startup can cost seconds under host load. Read independent
    // metadata together, retaining Git's own repository/branch validation.
    let identity = git_text(
        worktree,
        &[
            "rev-parse",
            "--show-toplevel",
            "--symbolic-full-name",
            "HEAD",
        ],
    )?;
    let (root, actual_ref) = identity
        .split_once('\n')
        .ok_or("git did not return the worktree root and branch")?;
    if actual_ref != format!("refs/heads/{branch}")
        || !super::same_worktree_path(Path::new(root), worktree)
    {
        return Err(
            "preset working directory does not match the requested worktree/branch; unchanged"
                .to_string(),
        );
    }
    let manager = gwt_git::WorktreeManager::new(repo);
    manager.fetch_origin().map_err(|error| error.to_string())?;
    // One read settles it where `develop` exists; only a repository without it
    // needs a look at its default branch. The branch's own remote ref comes with
    // the same read: a glob prints nothing for a branch that is not published.
    let own_ref = format!("origin/{branch}");
    let own_glob = exact_ref_glob(&format!("refs/remotes/{own_ref}"));
    let read = |base_ref: &str| {
        let base = format!("{base_ref}^{{commit}}");
        let mut args = vec!["rev-parse", "HEAD", base.as_str()];
        args.extend(own_glob.as_deref());
        git_text(worktree, &args)
    };
    let mut base_ref = gwt_git::chosen_base_branch(repo).map_or_else(
        || "origin/develop".to_string(),
        |branch| format!("origin/{branch}"),
    );
    let refs = match read(&base_ref) {
        Ok(refs) => refs,
        Err(error) => {
            let other = gwt_git::integration_base_ref(repo);
            if other == base_ref {
                return Err(error);
            }
            base_ref = other;
            read(&base_ref)?
        }
    };
    let mut refs = refs.lines();
    let (Some(before), Some(base), own) = (refs.next(), refs.next(), refs.next()) else {
        return Err("git did not return both launch refs".to_string());
    };
    let mut head = before.to_string();
    // The branch may have moved on GitHub alone, as `pr.update_branch` does.
    let own_report = match own {
        Some(own) if own != head => {
            let lag =
                gwt_git::git_divergence(worktree, &head, own).map_err(|error| error.to_string())?;
            if lag.behind == 0 {
                None
            } else {
                let decision = if lag.ahead > 0 {
                    said(
                        "diverged: 手元だけの commit があるため、取り込まずに保全しました",
                        "diverged: there are commits only here, so nothing was taken in",
                    )
                    .to_string()
                } else if let Some(reason) = checkout_hold(worktree)? {
                    reason.to_string()
                } else {
                    let decision = fast_forward(
                        worktree,
                        own,
                        said("push 済みの commit", "the pushed commit"),
                    );
                    head = git_text(worktree, &["rev-parse", "HEAD"])?;
                    decision
                };
                Some(format!(
                    "\n{}: {own_ref} ahead={} behind={}\nown_sha={own}\n{}: {decision}",
                    said(
                        "この branch の push 済みの先端",
                        "The pushed head of this branch"
                    ),
                    lag.ahead,
                    lag.behind,
                    said("判断", "Decision"),
                ))
            }
        }
        _ => None,
    }
    .unwrap_or_default();
    let divergence = if head == base {
        gwt_git::DivergenceInfo {
            ahead: 0,
            behind: 0,
        }
    } else {
        gwt_git::git_divergence(worktree, &head, base).map_err(|error| error.to_string())?
    };
    let decision = if divergence.ahead > 0 {
        said(
            "unique_commits: 固有 commit を保全しました",
            "unique_commits: the commits of this branch were kept",
        )
        .to_string()
    } else if divergence.behind == 0 {
        said(
            "up_to_date: base からの遅れはありません",
            "up_to_date: it is not behind the base",
        )
        .to_string()
    } else if let Some(reason) = checkout_hold(worktree)? {
        reason.to_string()
    } else {
        // Pin the observed SHA; another worktree may fetch while we hold this
        // branch's lock. Only our merge can change HEAD under that lock.
        // Preserve the actual post-attempt observation even when merge fails.
        let decision = fast_forward(
            worktree,
            base,
            said("観測した base", "the base that was seen"),
        );
        head = git_text(worktree, &["rev-parse", "HEAD"])?;
        decision
    };
    Ok(format!(
        "{}: branch={branch} base={base_ref} ahead={} behind={}\nhead_before={before}\nhead_after={head}\nbase_sha={base}\n{}: {decision}{own_report}",
        said("起動時の base 確認", "Base check at the start"),
        divergence.ahead,
        divergence.behind,
        said("判断", "Decision"),
    ))
}

/// Why this checkout must stay as it is, if it must.
fn checkout_hold(worktree: &Path) -> Result<Option<&'static str>, String> {
    if has_agent_changes(worktree)? {
        return Ok(Some(said(
            "agent_changes: 担当の未コミット変更を保全しました",
            "agent_changes: the uncommitted changes of the agent were kept",
        )));
    }
    Ok(
        super::live_session_holding_worktree(&gwt_core::paths::gwt_sessions_dir(), worktree)
            .is_some()
            .then_some(said(
                "live_session: 稼働中の担当の checkout を保全しました",
                "live_session: the checkout of an agent at work was kept",
            )),
    )
}

fn fast_forward(worktree: &Path, target: &str, what: &str) -> String {
    match merge_fast_forward(worktree, target) {
        Ok(()) if crate::narrative::in_japanese() => format!("fast-forward: {what}へ更新しました"),
        Ok(()) => format!("fast-forward: updated to {what}"),
        Err(error) => format!("fast_forward_failed: {error}"),
    }
}

/// merge updates HEAD, index and files together and refuses collisions with
/// untracked shards without removing them. It normally permits overwriting
/// ignored files, where an agent may have put work before the target began
/// tracking that path.
fn merge_fast_forward(worktree: &Path, target: &str) -> Result<(), String> {
    git_output(
        worktree,
        &[
            "-c",
            // The launch must not wait for the repository's own hooks.
            "core.hooksPath=/dev/null",
            "merge",
            "--ff-only",
            // `branch.<name>.mergeOptions` may ask for a squash, which
            // would stage the pushed work and leave the branch behind.
            "--no-squash",
            "--no-overwrite-ignore",
            "--quiet",
            target,
        ],
    )
    .map(drop)
}

/// A `--glob` that matches one ref alone. Git reads a pattern without a glob
/// character as a directory, so the last character becomes a one-letter set.
fn exact_ref_glob(full_ref: &str) -> Option<String> {
    let last = full_ref
        .chars()
        .last()
        .filter(char::is_ascii_alphanumeric)?;
    let rest = &full_ref[..full_ref.len() - 1];
    Some(format!("--glob={rest}[{last}]"))
}

/// Bring a checkout nobody has changes in up to `target`, when that is a
/// fast-forward. Anything else keeps it as it is; the launch goes on either way.
pub(super) fn fast_forward_clean_checkout(worktree: &Path, target: &str) {
    let result = has_agent_changes(worktree).and_then(|changed| {
        if changed {
            return Err("it has uncommitted changes".to_string());
        }
        merge_fast_forward(worktree, target)
    });
    if let Err(error) = result {
        tracing::info!(worktree = %worktree.display(), target, %error, "launch did not bring the checkout up to date");
    }
}

fn has_agent_changes(worktree: &Path) -> Result<bool, String> {
    let status = git_output(
        worktree,
        &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
    )?;
    // Only untracked immutable event shards are gwt-owned exceptions. Never
    // exempt tracked edits/deletions or the whole .gwt namespace. With -z a
    // tracked rename already makes this true before its second path is read.
    Ok(status
        .split(|byte| *byte == 0)
        .filter(|entry| !entry.is_empty())
        .any(|entry| !entry.strip_prefix(b"?? ").is_some_and(is_event_shard)))
}

fn is_event_shard(path: &[u8]) -> bool {
    let Some(relative) = path.strip_prefix(b".gwt/work/events/") else {
        return false;
    };
    let Some(separator) = relative.iter().position(|byte| *byte == b'/') else {
        return false;
    };
    let (bucket, rest) = relative.split_at(separator);
    let file = &rest[1..];
    let Some(digest) = file.strip_suffix(b".jsonl") else {
        return false;
    };
    bucket.len() == 2
        && digest.len() == 64
        && digest.starts_with(bucket)
        && digest
            .iter()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

#[cfg(test)]
mod tests {
    use super::refresh_and_record;
    use std::{
        collections::HashMap,
        fs,
        path::{Path, PathBuf},
    };

    use crate::launch_runtime::{
        resolve_launch_worktree_request,
        tests::{init_launch_test_repo, run_git},
    };
    use gwt_core::test_support::ScopedGwtHome;

    const BRANCH: &str = "work/issue-4624";

    fn stale_worktree(root: &Path) -> (PathBuf, PathBuf) {
        let repo = init_launch_test_repo(root);
        let worktree = root.join("issue");
        run_git(
            &repo,
            &[
                "worktree",
                "add",
                "-b",
                BRANCH,
                worktree.to_str().unwrap(),
                "origin/develop",
            ],
        );
        fs::write(repo.join("README.md"), "new base\n").unwrap();
        run_git(&repo, &["commit", "-am", "advance base"]);
        run_git(&repo, &["push", "origin", "develop"]);
        (repo, worktree)
    }

    fn launch(repo: &Path, mut preset: Option<PathBuf>) {
        resolve_launch_worktree_request(
            repo,
            Some(BRANCH),
            &mut None,
            &mut preset,
            &mut HashMap::new(),
        )
        .unwrap();
    }

    /// The folder of a worktree on a drive that is not connected is gone too.
    #[test]
    fn a_launch_drops_only_the_entry_of_its_own_branch() {
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path().join("home"));
        let (repo, worktree) = stale_worktree(temp.path());
        let drive = temp.path().join("drive");
        run_git(
            &repo,
            &[
                "worktree",
                "add",
                "-b",
                "work/elsewhere",
                drive.join("other").to_str().unwrap(),
                "origin/develop",
            ],
        );
        fs::rename(&drive, temp.path().join("unplugged")).unwrap();
        fs::remove_dir_all(&worktree).unwrap();

        let mut started = None;
        resolve_launch_worktree_request(
            &repo,
            Some(BRANCH),
            &mut None,
            &mut started,
            &mut HashMap::new(),
        )
        .unwrap();
        assert!(started.unwrap().join("README.md").exists());
        fs::rename(temp.path().join("unplugged"), &drive).unwrap();
        run_git(&drive.join("other"), &["status"]);
    }

    fn report(worktree: &Path) -> String {
        let snapshot = crate::board_provider::load_snapshot(worktree).unwrap();
        let entry = snapshot
            .board
            .entries
            .last()
            .expect("launch records base freshness even at zero lag");
        assert!(entry
            .mentions
            .iter()
            .any(|mention| mention.target == BRANCH));
        entry.body.clone()
    }

    fn head(worktree: &Path) -> String {
        let output = gwt_core::process::hidden_command("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(worktree)
            .output()
            .unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    }

    #[test]
    fn unchanged_base_freshness_and_board_delivery_use_only_three_git_observations() {
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let source = init_launch_test_repo(temp.path());
        let repo = temp.path().join("origin.git");
        run_git(
            &repo,
            &["remote", "add", "origin", source.to_str().unwrap()],
        );
        run_git(&repo, &["fetch", "origin"]);
        let worktree = temp.path().join("issue");
        run_git(
            &repo,
            &[
                "worktree",
                "add",
                "-b",
                BRANCH,
                worktree.to_str().unwrap(),
                "origin/develop",
            ],
        );

        let before = gwt_core::process::thread_git_spawn_count();
        refresh_and_record(&repo, BRANCH, &worktree);
        let observations = gwt_core::process::thread_git_spawn_count() - before;

        let evidence = report(&worktree);
        assert!(evidence.contains("ahead=0 behind=0"), "{evidence}");
        assert_eq!(
            observations, 3,
            "validate root/branch, fetch, and read both refs once; Board uses the known worktree"
        );
    }

    #[test]
    fn a_repository_without_develop_is_compared_with_its_default_branch() {
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let (repo, worktree) = stale_worktree(temp.path());
        run_git(&repo, &["push", "origin", "develop:trunk"]);
        let origin = String::from_utf8(
            gwt_core::process::hidden_command("git")
                .args(["remote", "get-url", "origin"])
                .current_dir(&repo)
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap();
        let origin = Path::new(origin.trim());
        run_git(origin, &["symbolic-ref", "HEAD", "refs/heads/trunk"]);
        run_git(origin, &["branch", "-D", "develop"]);
        run_git(&repo, &["fetch", "--prune", "origin"]);
        run_git(&repo, &["remote", "set-head", "origin", "-a"]);

        refresh_and_record(&repo, BRANCH, &worktree);

        let evidence = report(&worktree);
        assert!(evidence.contains("base=origin/trunk"), "{evidence}");
        assert_eq!(head(&worktree), head(&repo));
    }

    #[test]
    fn clean_ancestor_refreshes_head_index_and_files_and_records_zero_lag_on_next_launch() {
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let (repo, worktree) = stale_worktree(temp.path());
        let before = head(&worktree);
        launch(&repo, None);
        assert_eq!(
            head(&worktree),
            head(&repo),
            "clean ancestor must fast-forward before launch"
        );
        assert_eq!(
            fs::read_to_string(worktree.join("README.md")).unwrap(),
            "new base\n"
        );
        run_git(&worktree, &["diff", "--exit-code", "HEAD"]);
        let evidence = report(&worktree);
        assert!(evidence.contains("behind=1"), "{evidence}");
        assert!(
            evidence.contains(&before) && evidence.contains(&head(&repo)),
            "{evidence}"
        );
        assert!(evidence.contains("fast-forward"), "{evidence}");
        launch(&repo, None);
        assert!(report(&worktree).contains("behind=0"));
    }

    #[test]
    fn unique_commits_are_preserved_and_lag_is_delivered() {
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let (repo, worktree) = stale_worktree(temp.path());
        fs::write(worktree.join("agent.txt"), "keep\n").unwrap();
        run_git(&worktree, &["add", "agent.txt"]);
        run_git(&worktree, &["commit", "-m", "agent work"]);
        let before = head(&worktree);
        launch(&repo, None);
        assert_eq!(head(&worktree), before);
        let evidence = report(&worktree);
        assert!(
            evidence.contains("ahead=1") && evidence.contains("behind=1"),
            "{evidence}"
        );
        assert!(evidence.contains("unique_commits"), "{evidence}");
    }

    /// What `pr.update_branch` leaves: the branch moved on GitHub alone.
    fn advance_on_origin(repo: &Path, worktree: &Path) -> String {
        fs::write(worktree.join("agent.txt"), "one\n").unwrap();
        run_git(worktree, &["add", "agent.txt"]);
        run_git(worktree, &["commit", "-m", "agent work"]);
        run_git(worktree, &["push", "origin", BRANCH]);
        let local = head(worktree);
        run_git(
            worktree,
            &[
                "merge",
                "--no-edit",
                "-m",
                "update branch",
                "origin/develop",
            ],
        );
        run_git(worktree, &["push", "origin", BRANCH]);
        let pushed = head(worktree);
        run_git(worktree, &["reset", "--keep", &local]);
        run_git(
            repo,
            &[
                "update-ref",
                &format!("refs/remotes/origin/{BRANCH}"),
                &local,
            ],
        );
        pushed
    }

    #[test]
    fn a_branch_that_moved_on_github_alone_is_brought_up_before_the_launch() {
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let (repo, worktree) = stale_worktree(temp.path());
        let pushed = advance_on_origin(&repo, &worktree);
        assert_ne!(head(&worktree), pushed);

        launch(&repo, None);

        assert_eq!(head(&worktree), pushed);
        run_git(&worktree, &["diff", "--exit-code", "HEAD"]);
        let evidence = report(&worktree);
        assert!(
            evidence.contains(&format!("origin/{BRANCH} ahead=0 behind="))
                && evidence.contains("fast-forward"),
            "{evidence}"
        );
        assert!(evidence.contains("behind=0"), "{evidence}");
    }

    #[test]
    fn a_checkout_that_cannot_take_its_pushed_commits_tells_the_agent() {
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let (repo, worktree) = stale_worktree(temp.path());
        advance_on_origin(&repo, &worktree);
        fs::write(worktree.join("agent.txt"), "uncommitted\n").unwrap();
        let before = head(&worktree);

        launch(&repo, None);

        assert_eq!(head(&worktree), before);
        assert_eq!(
            fs::read_to_string(worktree.join("agent.txt")).unwrap(),
            "uncommitted\n"
        );
        let evidence = report(&worktree);
        assert!(
            evidence.contains(&format!("origin/{BRANCH} ahead=0 behind="))
                && evidence.contains("agent_changes"),
            "{evidence}"
        );
    }

    #[test]
    fn uncommitted_agent_work_is_preserved_even_when_merge_would_not_conflict() {
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let (repo, worktree) = stale_worktree(temp.path());
        fs::write(worktree.join("agent.txt"), "keep\n").unwrap();
        let before = head(&worktree);
        launch(&repo, None);
        assert_eq!(head(&worktree), before);
        assert_eq!(
            fs::read_to_string(worktree.join("agent.txt")).unwrap(),
            "keep\n"
        );
        let evidence = report(&worktree);
        assert!(
            evidence.contains("behind=1") && evidence.contains("agent_changes"),
            "{evidence}"
        );
    }

    #[test]
    fn gwt_event_shards_do_not_prevent_preset_worktree_refresh() {
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let (repo, worktree) = stale_worktree(temp.path());
        let shard = worktree.join(format!(".gwt/work/events/aa/{}.jsonl", "a".repeat(64)));
        fs::create_dir_all(shard.parent().unwrap()).unwrap();
        fs::write(&shard, "{}\n").unwrap();
        launch(&repo, Some(worktree.clone()));
        assert_eq!(head(&worktree), head(&repo));
        assert_eq!(fs::read_to_string(shard).unwrap(), "{}\n");
        assert!(report(&worktree).contains("fast-forward"));
    }

    #[test]
    fn generated_docker_override_does_not_prevent_refresh() {
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let (repo, worktree) = stale_worktree(temp.path());
        gwt_skills::update_git_exclude_for_targets(
            &worktree,
            &[gwt_skills::ManagedAssetTarget::Codex],
        )
        .unwrap();
        fs::write(
            worktree.join("docker-compose.gwt.override.yml"),
            "services: {}\n",
        )
        .unwrap();
        launch(&repo, None);
        assert_eq!(head(&worktree), head(&repo));
        assert!(report(&worktree).contains("fast-forward"));
    }

    #[test]
    fn preset_from_another_repository_with_the_same_branch_is_untouched() {
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let primary = temp.path().join("primary");
        let foreign = temp.path().join("foreign");
        fs::create_dir_all(&primary).unwrap();
        fs::create_dir_all(&foreign).unwrap();
        let (repo, primary_worktree) = stale_worktree(&primary);
        let (_, other_worktree) = stale_worktree(&foreign);
        let before = head(&other_worktree);
        launch(&repo, Some(other_worktree.clone()));
        assert_eq!(
            head(&other_worktree),
            before,
            "preset cwd must belong to the requested repository"
        );
        assert!(report(&primary_worktree).contains("another repository"));
    }

    #[test]
    fn ignored_agent_file_is_not_overwritten_when_base_starts_tracking_it() {
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let (repo, worktree) = stale_worktree(temp.path());
        fs::write(repo.join(".git/info/exclude"), "agent.txt\n").unwrap();
        fs::write(worktree.join("agent.txt"), "uncommitted agent work\n").unwrap();
        fs::write(repo.join("agent.txt"), "base content\n").unwrap();
        run_git(&repo, &["add", "-f", "agent.txt"]);
        run_git(&repo, &["commit", "-m", "start tracking ignored path"]);
        run_git(&repo, &["push", "origin", "develop"]);
        let before = head(&worktree);
        launch(&repo, None);
        assert_eq!(
            fs::read_to_string(worktree.join("agent.txt")).unwrap(),
            "uncommitted agent work\n"
        );
        assert_eq!(head(&worktree), before);
        assert!(report(&worktree).contains("fast_forward_failed"));
    }

    #[test]
    fn tracked_and_staged_agent_changes_prevent_refresh() {
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let (repo, worktree) = stale_worktree(temp.path());
        let before = head(&worktree);
        fs::write(worktree.join("README.md"), "agent change\n").unwrap();
        launch(&repo, None);
        assert_eq!(head(&worktree), before);
        assert!(report(&worktree).contains("agent_changes"));
        run_git(&worktree, &["add", "README.md"]);
        launch(&repo, None);
        assert_eq!(head(&worktree), before);
        assert_eq!(
            fs::read_to_string(worktree.join("README.md")).unwrap(),
            "agent change\n"
        );
        assert!(report(&worktree).contains("agent_changes"));
    }

    #[test]
    fn non_shard_files_in_gwt_namespace_are_agent_changes() {
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let (repo, worktree) = stale_worktree(temp.path());
        let before = head(&worktree);
        fs::create_dir_all(worktree.join(".gwt/work/events")).unwrap();
        fs::write(worktree.join(".gwt/work/events/agent-note.txt"), "keep\n").unwrap();
        launch(&repo, None);
        assert_eq!(head(&worktree), before);
        assert!(report(&worktree).contains("agent_changes"));
    }

    #[test]
    fn live_holder_keeps_its_clean_checkout() {
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let (repo, worktree) = stale_worktree(temp.path());
        let before = head(&worktree);
        let sessions = gwt_core::paths::gwt_sessions_dir();
        fs::create_dir_all(&sessions).unwrap();
        let session = gwt_agent::Session::new(&worktree, BRANCH, gwt_agent::AgentId::ClaudeCode);
        session.save(&sessions).unwrap();
        let runtime =
            gwt_agent::runtime_state_path_for_pid(&sessions, std::process::id(), &session.id);
        fs::create_dir_all(runtime.parent().unwrap()).unwrap();
        gwt_agent::SessionRuntimeState::new(gwt_agent::AgentStatus::Running)
            .save(&runtime)
            .unwrap();
        launch(&repo, Some(worktree.clone()));
        assert_eq!(head(&worktree), before);
        assert!(report(&worktree).contains("live_session"));
    }
}
