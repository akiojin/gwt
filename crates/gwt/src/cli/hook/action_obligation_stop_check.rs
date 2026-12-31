//! Prompt-to-action Stop gate (SPEC-3248 P11 core, T-242 core).
//!
//! Execution-lane sessions with OPEN producing obligations (armed by
//! request-form prompts, `action_obligation::mark_from_prompt_of`) cannot
//! stop: settle them with the canonical operations — `issue.comment` /
//! `issue.spec.edit` for issue updates, an all-passing `verify.run` for
//! implementation/verification, `pr.create` / `pr.edit` / `pr.ready` for
//! PR work — or defer them with `execution.blocked` and a real reason.
//! Prose, Board posts, and PR body text never settle anything.
//!
//! Standard Stop contracts hold: `stop_hook_active` short-circuits,
//! read errors warn and fail open; missing/cross-session state stays silent
//! (FR-014t/u), and
//! intake lanes are excluded (their artifact gate owns them).

use std::path::Path;

use super::{envelope::stop_hook_active_from, HookOutput};
use crate::cli::{
    action_obligation::{
        self,
        user_directive::{self, UserDirective},
        ObligationKind,
    },
    execution_state,
};

/// A Completed execution cannot run a new verification matrix. Only an
/// integrity-valid record for this session establishes that boundary.
fn session_execution_completed(worktree: &Path, session: &str) -> bool {
    matches!(
        execution_state::load(worktree),
        Ok(Some(record))
            if record.primary_session_id == session
                && record.status == execution_state::ExecutionControlStatus::Completed
                && execution_state::integrity_ok(&record)
    )
}

/// The Issue whose running Execution this session holds.
fn issue_at_work(worktree: &Path, session: &str) -> Option<u64> {
    execution_state::load(worktree)
        .ok()
        .flatten()
        .filter(|record| {
            record.primary_session_id == session
                && record.status == execution_state::ExecutionControlStatus::Active
                && execution_state::integrity_ok(record)
        })
        .map(|record| record.owner_number)
}

/// Whether gwt knows that this session works on no Issue. A record that cannot
/// be read says nothing, so the gate stays as it is.
fn works_on_no_issue(worktree: &Path, session: &str) -> bool {
    let path = gwt_core::paths::gwt_sessions_dir().join(format!("{session}.toml"));
    gwt_agent::validate_session_id_path_component(session).is_ok()
        && gwt_agent::Session::load(&path)
            .is_ok_and(|session| super::coordination_event::linked_issue_number(&session).is_none())
        && matches!(execution_state::load(worktree), Ok(None))
}

fn prompt_of(input: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(input)
        .ok()?
        .get("prompt")?
        .as_str()
        .map(str::to_string)
}

/// managed-hooks-v2 FR-152: what the agent is told when the user pauses the
/// work, changes what it covers, or says something that can mean more than one
/// thing. Runs after the prompt was recorded.
pub(crate) fn directive_context(
    worktree: &Path,
    input: &str,
    session: Option<&str>,
    is_pm: bool,
) -> Option<String> {
    let prompt = prompt_of(input)?;
    let from_gwt = user_directive::sent_by_gwt(&prompt);
    let directive = user_directive::user_directive(&prompt).filter(|_| !from_gwt);
    if is_pm {
        return directive.map(user_directive::pm_context);
    }
    if crate::scheduler_review::review_dispatch_session_active() {
        return None;
    }
    let worktree = gwt_core::paths::resolve_current_worktree_root(worktree);
    let session = session?.trim();
    let paused = action_obligation::paused_since(&worktree, session);
    if let Some(issue) = issue_at_work(&worktree, session)
        .filter(|_| paused.is_some() && action_obligation::takes_all_back(&prompt))
    {
        return Some(user_directive::taken_back_context(issue));
    }
    let Some(directive) = directive else {
        return paused
            .map(|since| user_directive::still_paused_context(&since.to_rfc3339_seconds()));
    };
    let issue = issue_at_work(&worktree, session);
    let nothing_asked = issue.is_none()
        && paused.is_none()
        && action_obligation::open_kinds(&worktree, session).is_empty();
    // "Stop" with no work open is an answer in a conversation.
    (!nothing_asked).then(|| user_directive::worker_context(directive, issue))
}

/// Name the Session holding this worktree's execution control record when the
/// caller is not that Session — an orphan window (Issue #4454).
///
/// An orphan holds no authority over the Work, so every settlement path this
/// gate names (`verify.run`, `pr.*`, `issue.*`) refuses it, and so does the
/// deferral path: `execution.blocked` points at `execution.adopt`, which
/// refuses for want of the same authority. The obligation then has no exit at
/// all and the session cannot stop — measured live on 2026-09-16 (#4234),
/// five refusals in one cycle. Never arm one, and release one already on
/// record at Stop.
///
/// An unreadable record yields `None`, so the gate is unchanged whenever
/// orphanhood cannot be proven.
fn foreign_record_holder(
    worktree: &Path,
    session: &str,
) -> Option<execution_state::ForeignExecutionRecordHolder> {
    execution_state::foreign_record_holder(worktree, session)
        .ok()
        .flatten()
}

/// UserPromptSubmit entry: arm typed obligations for producing prompts. A
/// missing or unparsable prompt arms nothing — unclassifiable input must not
/// over-block (conservative bias).
pub fn handle_user_prompt_submit(worktree: &Path, input: &str) {
    handle_user_prompt_submit_with_context(
        worktree,
        input,
        crate::scheduler_review::review_dispatch_session_active(),
    );
}

pub(crate) fn handle_user_prompt_submit_with_context(
    worktree: &Path,
    input: &str,
    review_dispatch_session: bool,
) {
    // Issue #3984 (AC-3): an independent-review dispatch session is subject to
    // the same structural trap as the resident PM below. Its review prompt
    // reads as a producing request ("verify AC-3 against the PR"), but every
    // settlement path — `verify.run`, `pr.*`, `issue.spec.edit` — belongs to
    // the implementing session and is refused in a review window, so an armed
    // obligation could only ever be discharged by a false `execution.blocked`
    // and would strand the finished verdict at Stop.
    if review_dispatch_session {
        return;
    }
    let resolved = gwt_core::paths::resolve_current_worktree_root(worktree);
    let Some(session_id) = gwt_core::env::var(gwt_agent::GWT_SESSION_ID_ENV)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
    else {
        return;
    };
    let Some(prompt) = prompt_of(input) else {
        return;
    };
    let kind = action_obligation::classify_prompt(&prompt);
    // Issue #5790 / SPEC-3431 FR-064: the PM can update Issues but cannot
    // produce implementation, verification or PR artifacts. Reuse the exact
    // automatic-prompt classifier so notifications never arm even IssueUpdate.
    if super::is_resident_pm_worktree(worktree)
        && (crate::pm_conversation::internal_prompt(&prompt)
            || (kind != Some(ObligationKind::IssueUpdate)
                && action_obligation::withdrawal(&prompt).is_none()))
    {
        return;
    }
    // Issue #4454: an orphan window can settle nothing, so it must arm
    // nothing. Not arming is the primary fix; the Stop-side release below
    // covers obligations already on record.
    if foreign_record_holder(&resolved, &session_id).is_some() {
        return;
    }
    if kind == Some(ObligationKind::Verification)
        && session_execution_completed(&resolved, &session_id)
    {
        return;
    }
    let scope_changed = !super::is_resident_pm_worktree(worktree)
        && user_directive::user_directive(&prompt) == Some(UserDirective::ScopeChange)
        && issue_at_work(&resolved, &session_id).is_some();
    let recorded = if scope_changed {
        action_obligation::mark_scope_change(&resolved, &session_id, &prompt)
    } else {
        let has_issue =
            super::is_resident_pm_worktree(worktree) || !works_on_no_issue(&resolved, &session_id);
        action_obligation::mark_from_prompt_of(&resolved, &session_id, &prompt, has_issue)
            .map(|_| ())
    };
    if let Err(error) = recorded {
        tracing::warn!(?error, "action obligation arming failed");
    }
    if action_obligation::takes_all_back(&prompt) && issue_at_work(&resolved, &session_id).is_some()
    {
        if let Err(error) = action_obligation::pause(&resolved, &session_id) {
            tracing::warn!(%error, "the pause could not be recorded");
        }
    }
}

pub fn handle_with_input(
    worktree: &Path,
    input: &str,
    current_session: Option<&str>,
) -> HookOutput {
    handle_with_input_with_context(
        worktree,
        input,
        current_session,
        crate::scheduler_review::review_dispatch_session_active(),
    )
}

pub(crate) fn handle_with_input_with_context(
    worktree: &Path,
    input: &str,
    current_session: Option<&str>,
    review_dispatch_session: bool,
) -> HookOutput {
    if stop_hook_active_from(input) {
        return HookOutput::Silent;
    }
    // Issue #3984 (AC-3): not arming is the primary fix, but an obligation
    // already on record for this session id (state written before this gate
    // existed, or a session id reused after a crash) must not strand a
    // finished verdict at Stop either — the review window has no settlement
    // path other than a false `execution.blocked`.
    if review_dispatch_session {
        return HookOutput::Silent;
    }
    let resolved = gwt_core::paths::resolve_current_worktree_root(worktree);
    let Some(session) = current_session else {
        return HookOutput::Silent;
    };
    let mut open = match action_obligation::try_open_kinds(&resolved, session.trim()) {
        Ok(open) => open,
        Err(error) => {
            tracing::warn!(%error, "action obligation state is unreadable");
            return HookOutput::system_message(format!(
                "Warning: Action obligation state is unreadable ({error}). Stop is not blocked by this infrastructure failure."
            ));
        }
    };
    // Old PM sessions may already carry execution obligations. Leave their
    // history intact while enforcing only the kinds the PM can settle.
    if super::is_resident_pm_worktree(worktree) {
        open.retain(|kind| *kind == ObligationKind::IssueUpdate);
    }
    // Issue #7315: older hooks could persist a verification obligation after
    // completion. Preserve the ledger and gate only the remaining kinds.
    if open.contains(&ObligationKind::Verification)
        && session_execution_completed(&resolved, session.trim())
    {
        open.retain(|kind| *kind != ObligationKind::Verification);
    }
    if open.is_empty() {
        return HookOutput::Silent;
    }
    // A declared wait lets the watchdog observe an idle pane. The obligations
    // remain open and resume blocking Stop as soon as the wait ends.
    if super::execution_control_stop_check::may_pause(&resolved, Some(session), None) {
        return HookOutput::Silent;
    }
    // Issue #4454: an obligation armed before this window lost (or never
    // held) the Work's authority must not strand it either. Release Stop and
    // record why, naming the Session that does hold the record (AC-2).
    if let Some(holder) = foreign_record_holder(&resolved, session.trim()) {
        super::diagnostics::record_stop_gate_decision(
            &resolved,
            serde_json::json!({
                "message": "Stop released without settling producing obligations: this session holds no execution authority for the Work",
                "gate": "action-obligation-stop-check",
                "issue": 4454,
                "session_id": session.trim(),
                "record_holder_session_id": holder.holder_session_id,
                "owner": format!(
                    "{kind} #{number}",
                    kind = holder.owner_kind.as_str(),
                    number = holder.owner_number
                ),
                "open_obligations": open
                    .iter()
                    .map(|kind| kind.as_str())
                    .collect::<Vec<_>>(),
            }),
        );
        return HookOutput::Silent;
    }
    // Issue #3393 AC-20: what the same outage kept open three times in a row
    // cannot be settled by one more turn. It stays open and holds only the
    // operations that need it settled.
    let suspended = crate::cli::obligation_suspension::suspended(&resolved, session.trim(), &open);
    open.retain(|kind| !suspended.iter().any(|failure| failure.kind == *kind));
    if open.is_empty() {
        let list = suspended
            .iter()
            .map(|failure| {
                format!(
                    "{} (`{}` failed {} times in a row: {})",
                    failure.kind.as_str(),
                    failure.operation,
                    failure.count,
                    failure.cause
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        super::diagnostics::record_stop_gate_decision(
            &resolved,
            serde_json::json!({
                "message": "Stop released with suspended obligations: the same failure kept them open",
                "gate": "action-obligation-stop-check",
                "issue": 3393,
                "session_id": session.trim(),
                "suspended": suspended,
            }),
        );
        return HookOutput::system_message(format!(
            "Warning: Stop no longer waits for {list}. It is still open: run the operation again once GitHub answers. Completion and Ready wait for it."
        ));
    }
    let kinds = open
        .iter()
        .map(|kind| kind.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    HookOutput::stop_block(format!(
        "Producing obligations from this session's prompts are still open: [{kinds}] (prompt-to-action gate, SPEC-3248 P11).\n\
         Settle them with the canonical operations before stopping:\n\
         - issue_update: JSON operations `issue.comment` / `issue.spec.edit`\n\
         - implementation / verification: an all-passing JSON operation `verify.run` (register the matrix with `verify.plan` first)\n\
         - pr: JSON operation `pr.edit` (any PR state, including MERGED), `pr.ready` (open draft only), or `pr.create` (only while no PR exists); a PR readied or merged on your behalf is settled by `pr.edit` on it\n\
         Genuinely blocked? JSON operation `execution.blocked` with a non-empty `params.reason` defers the open obligations with the blocker on record — but it is terminal, and recovery costs `execution.reopen` plus a fresh derived-plan `verify.run`, so it is never the easy way out.\n\
         Prose, Board posts, and PR body text do not settle obligations."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_worktree() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".gwt")).unwrap();
        dir
    }

    // Issue #3393 AC-20/AC-21: an outage holds Stop for two failures, and
    // never what the agent can still settle.
    #[test]
    fn the_same_outage_releases_stop_the_third_time() {
        let _env = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let dir = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(dir.path());
        action_obligation::mark_from_prompt(dir.path(), "sess-1", "Issue #1 にコメントを追加して")
            .unwrap();
        for held in [true, true, false] {
            let mut answer = serde_json::json!({
                "error_category": "external", "error_code": "EXTERNAL_TIMEOUT",
            });
            crate::cli::obligation_suspension::note_failure(
                dir.path(),
                Some("sess-1"),
                "issue.comment",
                "1",
                &mut answer,
            );
            let output = handle_with_input(dir.path(), "{}", Some("sess-1"));
            assert_eq!(matches!(output, HookOutput::StopBlock { .. }), held);
            if let HookOutput::SystemMessage(text) = output {
                assert!(text.contains("issue.comment` failed 3 times"), "{text}");
                assert!(text.contains("still open"), "{text}");
            }
        }
        action_obligation::mark_from_prompt(dir.path(), "sess-1", "バグを修正して").unwrap();
        let HookOutput::StopBlock { reason } = handle_with_input(dir.path(), "{}", Some("sess-1"))
        else {
            panic!("work the agent can do still holds Stop");
        };
        assert!(reason.contains("[implementation]"), "{reason}");
    }

    // T-242 core: open producing obligations block Stop; settlement passes;
    // the block routes to canonical operations and the deferral path.
    #[test]
    fn open_obligations_block_until_settled() {
        let dir = mk_worktree();
        action_obligation::mark_from_prompt(dir.path(), "sess-1", "バグを修正して").unwrap();

        let output = handle_with_input(dir.path(), "{}", Some("sess-1"));
        let HookOutput::StopBlock { reason } = output else {
            panic!("expected StopBlock, got {output:?}");
        };
        assert!(reason.contains("implementation"), "{reason}");
        assert!(reason.contains("verify.run"), "{reason}");
        assert!(reason.contains("execution.blocked"), "{reason}");

        action_obligation::settle_kinds_best_effort(
            dir.path(),
            "sess-1",
            &[
                action_obligation::ObligationKind::Implementation,
                action_obligation::ObligationKind::Verification,
            ],
            "verify.run vr-test",
        );
        assert_eq!(
            handle_with_input(dir.path(), "{}", Some("sess-1")),
            HookOutput::Silent
        );
    }

    /// A task that only reads has nothing to verify, so nothing holds its Stop.
    /// The same session still owes what it is asked to build afterwards.
    #[test]
    fn a_task_that_only_reads_may_stop() {
        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = mk_worktree();
        let _session =
            gwt_core::test_support::ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "sess-1");
        let say = |prompt: &str| {
            handle_user_prompt_submit(
                dir.path(),
                &serde_json::json!({ "prompt": prompt }).to_string(),
            );
            handle_with_input(dir.path(), "{}", Some("sess-1"))
        };
        assert_eq!(
            say("仕様を、今のコードとテストと読み比べてください。読むだけです。ファイルの変更はしないでください。作業名を求められたら「仕様と実装の照合」で登録してください。"),
            HookOutput::Silent
        );
        let HookOutput::StopBlock { reason } = say("見つけた抜けを修正して") else {
            panic!("work that changes something is owed");
        };
        assert!(reason.contains("[implementation]"), "{reason}");

        // Neither what the agent says at the end, nor what it read, nor a later
        // word of the user takes that away.
        for input in [
            serde_json::json!({ "last_assistant_message": "読むだけです。ファイルは変更していません。" }),
            serde_json::json!({ "tool_response": { "stdout": "読むだけです。ファイルは変更しないでください。" } }),
        ] {
            let output = handle_with_input(dir.path(), &input.to_string(), Some("sess-1"));
            assert!(matches!(output, HookOutput::StopBlock { .. }), "{output:?}");
        }
        assert!(matches!(
            say("読むだけです。残りの一覧を作って"),
            HookOutput::StopBlock { .. }
        ));
    }

    /// managed-hooks-v2 FR-144: an agent on no Issue that was told to read, and
    /// what not to do, may stop. What it is really asked for still holds it.
    #[test]
    fn an_agent_on_no_issue_may_stop_after_it_only_read() {
        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let dir = mk_worktree();
        let mut session =
            gwt_agent::Session::new(dir.path(), "work/one-off", gwt_agent::AgentId::Codex);
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            &session.id,
        );
        let mut say = |issue, prompt: &str| {
            session.linked_issue_number = issue;
            session.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
            let input = serde_json::json!({ "prompt": prompt }).to_string();
            handle_user_prompt_submit(dir.path(), &input);
            let held = match handle_with_input(dir.path(), "{}", Some(&session.id)) {
                HookOutput::StopBlock { reason } => Some(reason),
                output => {
                    assert_eq!(output, HookOutput::Silent);
                    None
                }
            };
            action_obligation::defer_all_best_effort(dir.path(), &session.id, "next");
            held
        };
        let only_reads = "Read the files under specs/monitor one at a time and say what is unclear. Do not change, create or delete any file, do not commit or push, and do not write to GitHub.";
        for issue in [None, Some(42)] {
            assert_eq!(say(issue, only_reads), None, "{issue:?}");
            for prompt in [
                "Update issue #42 with the result",
                "結果を Issue に記録して",
            ] {
                let reason = say(issue, prompt).expect("the update is asked for");
                assert!(reason.contains("open: [issue_update]"), "{reason}");
            }
        }
        // The specification only says what to fix, and there is no Issue.
        let fix = "Fix the bug described in specs/gui/tasks.md";
        assert!(say(None, fix).unwrap().contains("open: [implementation]"));
        assert!(say(Some(42), fix).unwrap().contains("open: [issue_update]"));
    }

    /// Issue #5790: the PM cannot settle execution obligations, including
    /// obligations persisted before its arming exemption was installed.
    #[test]
    fn the_resident_pm_never_blocks_on_execution_obligations() {
        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home_guard = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let pm_worktree = crate::pm_registry::pm_worktree_path_for_repo_path(&repo);
        std::fs::create_dir_all(pm_worktree.join(".gwt")).unwrap();
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            "pm-session",
        );

        for prompt in [
            "劣化箇所の洗い出しからやってください",
            "テストを実行して",
            "PR を作成して",
        ] {
            handle_user_prompt_submit(
                &pm_worktree,
                &serde_json::json!({ "prompt": prompt }).to_string(),
            );
        }
        assert!(action_obligation::open_kinds(&pm_worktree, "pm-session").is_empty());

        // Reproduce a PM that already has all three kinds from older hooks.
        for prompt in ["実装して", "テストを実行して", "PR を作成して"] {
            action_obligation::mark_from_prompt(&pm_worktree, "pm-session", prompt).unwrap();
        }
        let previous = action_obligation::load(&pm_worktree).unwrap();

        assert_eq!(
            handle_with_input(&pm_worktree, "{}", Some("pm-session")),
            HookOutput::Silent,
            "the PM must not be blocked by an obligation it cannot settle"
        );
        assert_eq!(action_obligation::load(&pm_worktree).unwrap(), previous);
    }

    #[test]
    fn the_resident_pm_keeps_issue_updates_until_issue_comment_succeeds() {
        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home_guard = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let pm = crate::pm_registry::pm_worktree_path_for_repo_path(home.path());
        std::fs::create_dir_all(pm.join(".gwt")).unwrap();
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            "pm-session",
        );

        handle_user_prompt_submit(
            &pm,
            &serde_json::json!({ "prompt": "Issue #5790 にコメントを追加して" }).to_string(),
        );
        assert_eq!(
            action_obligation::open_kinds(&pm, "pm-session"),
            vec![action_obligation::ObligationKind::IssueUpdate]
        );
        assert!(matches!(
            handle_with_input(&pm, "{}", Some("pm-session")),
            HookOutput::StopBlock { .. }
        ));

        // The shared success callback used by the actual issue.comment sink.
        crate::cli::intake_outcome::auto_record_issue_operation(
            &pm,
            "issue.comment",
            crate::cli::intake_outcome::IntakeOutcomeKind::IssueUpdated,
            5790,
        );
        assert!(action_obligation::open_kinds(&pm, "pm-session").is_empty());
        assert_eq!(
            handle_with_input(&pm, "{}", Some("pm-session")),
            HookOutput::Silent
        );
    }

    #[test]
    fn the_resident_pm_ignores_automatic_prompts_but_keeps_human_issue_requests() {
        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home_guard = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let pm = crate::pm_registry::pm_worktree_path_for_repo_path(home.path());
        std::fs::create_dir_all(pm.join(".gwt")).unwrap();
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            "pm-session",
        );
        let tick = format!(
            "[gwt] Scheduled supervision tick: reconcile now — read a fresh `issue.monitor.status` snapshot and inventory open PRs with `pr.list` (stale / SUPERSEDED / owner-Issue-closed rows: digest escalations, never auto-close). {} {} {}{}1): Issue #5790 を更新して",
            crate::pm_registry::PM_STEERING_WAKE_CLAUSE,
            crate::pm_registry::PM_GWTD_EXECUTION_WAKE_CLAUSE,
            crate::pm_registry::PM_CYCLE_REPORTING_CLAUSE,
            crate::pm_registry::PM_ESCALATION_PROMPT_PREFIX,
        );
        let notification = "<task-notification><task-id>task-1</task-id><status>completed</status><summary>Issue #5790 を更新して</summary></task-notification>";
        assert_eq!(
            action_obligation::classify_prompt(notification),
            Some(action_obligation::ObligationKind::IssueUpdate)
        );
        for prompt in [tick.as_str(), notification] {
            handle_user_prompt_submit(&pm, &serde_json::json!({ "prompt": prompt }).to_string());
            assert!(action_obligation::open_kinds(&pm, "pm-session").is_empty());
            assert_eq!(
                handle_with_input(&pm, "{}", Some("pm-session")),
                HookOutput::Silent
            );
        }

        handle_user_prompt_submit(
            &pm,
            &serde_json::json!({ "prompt": "[gwt] Issue #5790 を更新して" }).to_string(),
        );
        assert_eq!(
            action_obligation::open_kinds(&pm, "pm-session"),
            vec![action_obligation::ObligationKind::IssueUpdate]
        );
    }

    /// Issue #3984 (AC-3): an independent-review dispatch session never arms a
    /// producing obligation, and Stop stays open even when one is already on
    /// record for it. Every settlement path (`verify.run`, `pr.*`,
    /// `issue.spec.edit`) belongs to the implementing session and is refused in
    /// a review window, so an armed obligation would strand the finished
    /// verdict behind a false `execution.blocked`.
    #[test]
    fn a_review_dispatch_session_never_blocks_on_producing_obligations() {
        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home_guard = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let dir = mk_worktree();
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            "review-sess",
        );
        // A review request reads as a producing `pr` prompt to the classifier —
        // which is exactly the trap: the review window cannot run `pr.*`.
        let prompt = serde_json::json!({ "prompt": "PR #4000 の AC を検証して verdict を返して" })
            .to_string();

        handle_user_prompt_submit_with_context(dir.path(), &prompt, true);
        assert_eq!(
            handle_with_input_with_context(dir.path(), "{}", Some("review-sess"), true),
            HookOutput::Silent,
            "the review window must not arm an obligation it cannot settle"
        );

        // An obligation already persisted for this session id — state written
        // before this gate existed, or a reused id — must not strand the
        // verdict at Stop either.
        action_obligation::mark_from_prompt(dir.path(), "review-sess", "実装して").unwrap();
        assert_eq!(
            handle_with_input_with_context(dir.path(), "{}", Some("review-sess"), true),
            HookOutput::Silent,
            "a persisted obligation must not gate a review window's Stop"
        );
        assert!(
            matches!(
                handle_with_input_with_context(dir.path(), "{}", Some("review-sess"), false),
                HookOutput::StopBlock { .. }
            ),
            "the same persisted obligation still gates a producing session"
        );

        // Non-regression: the exemption is keyed on the review marker alone —
        // the same prompt in an implementing session still arms and blocks.
        handle_user_prompt_submit_with_context(dir.path(), &prompt, false);
        assert!(
            matches!(
                handle_with_input_with_context(dir.path(), "{}", Some("review-sess"), false),
                HookOutput::StopBlock { .. }
            ),
            "a producing session keeps the prompt-to-action gate"
        );
    }

    // managed-hooks-v2 FR-152, FR-153.
    #[test]
    fn a_pause_keeps_the_request_and_lets_the_turn_end() {
        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let session = "sess-paused";
        let _session =
            gwt_core::test_support::ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, session);
        let dir = mk_worktree();
        let worktree = dir.path();
        crate::cli::trusted_store::init_git_repo_with_origin(worktree);
        let say = |prompt: &str| {
            let input = serde_json::json!({ "prompt": prompt }).to_string();
            handle_user_prompt_submit_with_context(worktree, &input, false);
            directive_context(worktree, &input, Some(session), false)
        };
        let held = || {
            matches!(
                handle_with_input(worktree, "{}", Some(session)),
                HookOutput::StopBlock { .. }
            )
        };
        let open = || action_obligation::open_kinds(worktree, session);

        assert_eq!(say("止めて"), None, "no work is open");
        assert_eq!(say("バグを修正して"), None);
        assert!(held());
        assert!(say("止めて").unwrap().contains("ask once"));
        assert!(
            held(),
            "words that can mean more than one thing change nothing"
        );

        let told = say("いったん止めて").unwrap();
        assert!(told.contains("undo nothing"), "{told}");
        assert!(!told.contains("scheduler.wait"), "{told}");
        assert!(!held());
        assert_eq!(open(), [ObligationKind::Implementation]);
        for prompt in ["どこまで進んだ？", "[gwt] 作業を続けて"] {
            assert!(say(prompt).unwrap().contains("asked to pause"), "{prompt}");
            assert!(!held(), "{prompt}");
        }
        assert!(!matches!(
            handle_with_input(worktree, "{}", Some("another")),
            HookOutput::StopBlock { .. }
        ));
        assert_eq!(say("続けて"), None);
        assert!(held(), "the request is owed again");

        say("いったん止めて");
        assert_eq!(say("やっぱりやめて"), None);
        assert_eq!(action_obligation::paused_since(worktree, session), None);
        assert!(open().is_empty());

        // On the work of an Issue the Issue has to say what it covers now.
        execution_state::materialize_at_launch(
            worktree,
            execution_state::ExecutionOwnerKind::Issue,
            42,
            session,
            "$gwt-execute",
            false,
        )
        .unwrap();
        let told = say("テストの追加はやらなくていい").unwrap();
        assert!(told.contains("Issue #42"), "{told}");
        assert!(
            open().is_empty(),
            "words that only may leave a part out owe nothing"
        );
        let told = say("範囲を画面だけに絞って").unwrap();
        assert!(told.contains("comment on Issue #42"), "{told}");
        assert_eq!(open(), [ObligationKind::IssueUpdate]);
        assert!(say("いったん止めて")
            .unwrap()
            .contains("`params.number` 42"));
        assert_eq!(
            super::super::execution_control_stop_check::handle_with_input(
                worktree,
                "{}",
                Some(session)
            ),
            HookOutput::Silent
        );

        // Taking the task back pauses it: the scheduler must not go on alone.
        assert_eq!(say("続けて"), None);
        assert_eq!(action_obligation::paused_since(worktree, session), None);
        let told = say("やっぱりやめて").unwrap();
        assert!(told.contains("no review, merge or new start"), "{told}");
        assert!(action_obligation::paused_since(worktree, session).is_some());
        assert_eq!(say("やっぱりやめて。バグを修正して"), None);
        assert_eq!(action_obligation::paused_since(worktree, session), None);

        let pm = |prompt: &str| {
            let input = serde_json::json!({ "prompt": prompt }).to_string();
            directive_context(worktree, &input, Some("pm-session"), true)
        };
        assert!(pm("いったん止めて").unwrap().contains("the whole project"));
        assert!(pm("やめて").unwrap().contains("Name the task"));
        assert_eq!(pm("[gwt] 止めて"), None);
        assert_eq!(pm("進み具合は？"), None);
    }

    /// The exemption is keyed on the PM worktree alone: an ordinary agent in
    /// any other worktree keeps the gate exactly as it was.
    #[test]
    fn an_ordinary_worktree_still_arms_obligations() {
        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home_guard = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let dir = mk_worktree();
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            "sess-ordinary",
        );

        for prompt in ["バグを修正して", "テストを実行して", "PR を作成して"] {
            handle_user_prompt_submit(
                dir.path(),
                &serde_json::json!({ "prompt": prompt }).to_string(),
            );
        }
        assert_eq!(
            action_obligation::open_kinds(dir.path(), "sess-ordinary"),
            vec![
                action_obligation::ObligationKind::Implementation,
                action_obligation::ObligationKind::Verification,
                action_obligation::ObligationKind::Pr,
            ]
        );

        assert!(
            matches!(
                handle_with_input(dir.path(), "{}", Some("sess-ordinary")),
                HookOutput::StopBlock { .. }
            ),
            "non-PM sessions must keep the prompt-to-action gate"
        );
    }

    #[test]
    fn completed_session_can_stop_after_pm_verification_follow_up() {
        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let session = "completed-follow-up";
        let _session =
            gwt_core::test_support::ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, session);
        let dir = mk_worktree();
        let worktree = dir.path();
        execution_state::materialize_at_launch(
            worktree,
            execution_state::ExecutionOwnerKind::Issue,
            7315,
            session,
            "$gwt-execute",
            false,
        )
        .unwrap();
        assert!(matches!(
            execution_state::settle(
                worktree,
                session,
                execution_state::ExecutionSettlement::Completed,
            )
            .unwrap(),
            execution_state::SettleResult::Settled(_)
        ));

        let prompt = crate::pm_registry::protected_pm_delivery_prompt(
            "00000000-0000-4000-8000-000000000001",
            "残りの受け入れ条件を検証して",
        )
        .unwrap();
        handle_user_prompt_submit_with_context(
            worktree,
            &serde_json::json!({ "prompt": &prompt }).to_string(),
            false,
        );
        assert!(action_obligation::open_kinds(worktree, session).is_empty());

        // Simulate a verification obligation persisted by an older hook.
        assert!(action_obligation::mark_from_prompt(worktree, session, &prompt).unwrap());
        let previous = action_obligation::load(worktree).unwrap();
        assert_eq!(
            handle_with_input_with_context(worktree, "{}", Some(session), false),
            HookOutput::Silent
        );
        assert_eq!(action_obligation::load(worktree).unwrap(), previous);
    }

    /// Issue #4454 AC-1 / AC-3: an orphan window — one whose worktree's
    /// execution control record belongs to another session — is never asked to
    /// settle a producing obligation.
    ///
    /// Observed live on 2026-09-16 (#4234): every settlement path this gate
    /// names (`verify.run`, `pr.*`, `issue.*`) and the deferral path
    /// (`execution.blocked`) refused the window for want of authority, and
    /// `execution.adopt` — the operation `execution.blocked` pointed at —
    /// refused too. Five refusals, no exit, and the session could not stop at
    /// all.
    #[test]
    fn an_orphan_window_stops_without_settling_obligations() {
        let dir = mk_worktree();
        crate::cli::execution_state::materialize_at_launch(
            dir.path(),
            crate::cli::execution_state::ExecutionOwnerKind::Issue,
            4234,
            "owner-sess",
            "$gwt-execute",
            false,
        )
        .unwrap();
        action_obligation::mark_from_prompt(dir.path(), "orphan-sess", "バグを修正して").unwrap();

        assert_eq!(
            handle_with_input(dir.path(), "{}", Some("orphan-sess")),
            HookOutput::Silent,
            "a window holding no execution authority must not be asked to settle"
        );
    }

    /// Issue #4454 AC-4: the exemption is keyed on a record that positively
    /// names another session. The session the record belongs to keeps the gate
    /// exactly as it was, and so does a worktree with no record at all (covered
    /// by `open_obligations_block_until_settled`).
    #[test]
    fn the_record_holding_session_keeps_the_obligation_gate() {
        let dir = mk_worktree();
        crate::cli::execution_state::materialize_at_launch(
            dir.path(),
            crate::cli::execution_state::ExecutionOwnerKind::Issue,
            4234,
            "sess-1",
            "$gwt-execute",
            false,
        )
        .unwrap();
        action_obligation::mark_from_prompt(dir.path(), "sess-1", "バグを修正して").unwrap();

        assert!(
            matches!(
                handle_with_input(dir.path(), "{}", Some("sess-1")),
                HookOutput::StopBlock { .. }
            ),
            "the authority-holding session must keep the unchanged settlement contract"
        );
    }

    /// SPEC #3248 FR-243 (Issue #4545 AC-4): a trusted No Action settles the
    /// obligations this action armed, so the prompt-to-action gate releases
    /// through its ordinary settlement contract rather than through a special
    /// case — and it releases only for the session that recorded it.
    #[test]
    fn a_trusted_no_action_settles_this_sessions_obligations() {
        let home = tempfile::tempdir().unwrap();
        let _home_guard = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let dir = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(dir.path());
        for args in [
            vec!["update-ref", "refs/remotes/origin/develop", "HEAD"],
            vec!["checkout", "-q", "-b", "work/issue-3290"],
        ] {
            let status = gwt_core::process::hidden_command("git")
                .arg("-C")
                .arg(dir.path())
                .args(&args)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        }
        crate::cli::execution_state::materialize_at_launch(
            dir.path(),
            crate::cli::execution_state::ExecutionOwnerKind::Issue,
            3290,
            "sess-1",
            "$gwt-execute",
            false,
        )
        .unwrap();
        action_obligation::mark_from_prompt(dir.path(), "sess-1", "残りの実装を進めて").unwrap();
        assert!(
            matches!(
                handle_with_input(dir.path(), "{}", Some("sess-1")),
                HookOutput::StopBlock { .. }
            ),
            "the armed obligation gates Stop before the No Action"
        );

        crate::cli::delivered_owner::record_no_action(
            dir.path(),
            "sess-1",
            "owner #3290 was delivered before this launch",
        )
        .unwrap();

        assert_eq!(
            handle_with_input(dir.path(), "{}", Some("sess-1")),
            HookOutput::Silent,
            "No Action settles the obligations it armed"
        );
        let settled = action_obligation::load(dir.path()).unwrap().unwrap();
        assert!(
            settled.obligations.iter().all(|entry| entry
                .settled
                .as_ref()
                .is_some_and(|settlement| settlement.evidence.starts_with("execution.no_action"))),
            "the settlement names the operation that produced it: {settled:?}"
        );
    }

    /// Issue #4454 AC-2: the grounds for the exemption survive the session in
    /// the project log — including which session actually holds the record.
    /// A refusal the agent never sees is not evidence.
    #[test]
    fn the_orphan_exemption_is_recorded_in_the_project_log() {
        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home_guard = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let dir = mk_worktree();
        let resolved = gwt_core::paths::resolve_current_worktree_root(dir.path());
        crate::cli::execution_state::materialize_at_launch(
            dir.path(),
            crate::cli::execution_state::ExecutionOwnerKind::Issue,
            4234,
            "owner-sess",
            "$gwt-execute",
            false,
        )
        .unwrap();
        action_obligation::mark_from_prompt(dir.path(), "orphan-sess", "実装して").unwrap();

        assert_eq!(
            handle_with_input(dir.path(), "{}", Some("orphan-sess")),
            HookOutput::Silent
        );

        let log_dir = gwt_core::paths::gwt_project_logs_dir_for_project_path(&resolved);
        let log = std::fs::read_to_string(gwt_core::logging::current_log_file(&log_dir))
            .expect("project log written at Stop");
        assert!(log.contains("owner-sess"), "{log}");
        assert!(log.contains("orphan-sess"), "{log}");
        assert!(log.contains("issue #4234"), "{log}");
    }

    // SPEC-3393 P4: assistant prose is not gate state. Historical summaries
    // and legitimate completion reports pass when no structured obligation is
    // open, even when they contain completion keywords.
    #[test]
    fn completion_prose_does_not_create_an_obligation() {
        let dir = mk_worktree();
        action_obligation::mark_from_prompt(dir.path(), "sess-1", "バグを修正して").unwrap();
        action_obligation::settle_kinds_best_effort(
            dir.path(),
            "sess-1",
            &[action_obligation::ObligationKind::Implementation],
            "verify.run vr-x",
        );

        let transcript = dir.path().join("transcript.jsonl");
        std::fs::write(
            &transcript,
            "{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"検証しました。全テスト成功です。\"}]}}\n",
        )
        .unwrap();
        let input =
            serde_json::json!({ "transcript_path": transcript.to_string_lossy() }).to_string();

        assert_eq!(
            handle_with_input(dir.path(), &input, Some("sess-1")),
            HookOutput::Silent
        );
    }

    // Fail-open contracts: no state, cross-session, no session id,
    // stop_hook_active, and intake lanes stay silent.
    #[test]
    fn fail_open_contracts_hold() {
        use gwt_core::test_support::{ScopedEnvVar, ScopedGwtHome};

        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _session_env = [
            gwt_agent::GWT_SESSION_ID_ENV,
            gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV,
            gwt_agent::GWT_HOOK_FORWARD_URL_ENV,
            gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV,
            "CODEX_THREAD_ID",
        ]
        .map(ScopedEnvVar::unset);
        let dir = mk_worktree();
        assert_eq!(
            handle_with_input(dir.path(), "{}", Some("sess-1")),
            HookOutput::Silent
        );
        action_obligation::mark_from_prompt(dir.path(), "sess-1", "実装して").unwrap();
        assert_eq!(
            handle_with_input(dir.path(), "{}", Some("other")),
            HookOutput::Silent
        );
        assert_eq!(
            handle_with_input(dir.path(), "{}", None),
            HookOutput::Silent
        );
        assert_eq!(
            handle_with_input(dir.path(), r#"{"stop_hook_active":true}"#, Some("sess-1")),
            HookOutput::Silent
        );

        // SPEC #3245 FR-007: the former intake-lane exemption is gone — an
        // armed obligation blocks Stop in every worktree the same way.
        let former_intake = mk_worktree();
        action_obligation::mark_from_prompt(former_intake.path(), "sess-1", "実装して").unwrap();
        assert!(
            matches!(
                handle_with_input(former_intake.path(), "{}", Some("sess-1")),
                HookOutput::StopBlock { .. }
            ),
            "obligations gate uniformly after the lane removal"
        );

        let malformed = mk_worktree();
        let path = action_obligation::state_path(malformed.path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{broken").unwrap();
        assert!(action_obligation::load(malformed.path()).is_err());
        assert!(action_obligation::open_kinds(malformed.path(), "sess-1").is_empty());
        let output = handle_with_input(malformed.path(), "{}", Some("sess-1"));
        let HookOutput::SystemMessage(message) = output else {
            panic!("unreadable obligations must warn without blocking Stop: {output:?}");
        };
        assert!(message.contains("obligation"), "{message}");
        assert!(message.contains("unreadable"), "{message}");
        assert!(message.contains("not blocked"), "{message}");
        let output = super::super::event_dispatcher::handle_with_input(
            "Stop",
            "{}",
            malformed.path(),
            Some("sess-1"),
        )
        .expect("public Stop hook");
        let HookOutput::SystemMessage(public_message) = output else {
            panic!("public Stop must retain the obligation warning: {output:?}");
        };
        assert!(public_message.contains(&message), "{public_message}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{broken");
    }
}
