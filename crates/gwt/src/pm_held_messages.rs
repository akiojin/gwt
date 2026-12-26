//! PM messages kept for an Issue nobody works on (Issue #9163, pm-agent
//! FR-217).
//!
//! [`crate::pm_registry::messages`] owns the record. This is where it meets
//! the project: which Issues ended, and which agent may take what was kept.

use std::path::Path;

use gwt_core::timestamp::UtcTimestamp;
use gwt_github::client::{IssueNumber, IssueState};

use crate::pm_registry::messages;

/// The state of an Issue as this computer last read it.
pub(crate) fn issue_state(project_root: &Path, issue: u64) -> Option<IssueState> {
    let root = crate::issue_cache::issue_cache_root_for_repo_path_or_detached(project_root);
    gwt_github::Cache::new(root)
        .load_entry(IssueNumber(issue))
        .map(|entry| entry.snapshot.state)
}

/// Give up what is kept for Issues that ended. The Issues scan calls it, and
/// so does the hand-over.
pub(crate) fn drop_ended(project_root: &Path) {
    let dropped = messages::drop_held_pm_messages(
        &crate::cli::pm::message_receipts_path(project_root),
        |issue| issue_state(project_root, issue) == Some(IssueState::Closed),
        UtcTimestamp::now(),
    );
    if let Err(error) = dropped {
        tracing::warn!(%error, "PM messages kept for ended Issues could not be given up");
    }
}

/// What the PM said to this session's Issue while nobody was at work on it.
/// Only the session that leads the Issue now takes it, and taking it spends
/// it: ask only where the text will be shown.
pub(crate) fn hand_over(worktree_root: &Path) -> Option<String> {
    let session_id = gwt_core::env::var(gwt_agent::GWT_SESSION_ID_ENV).ok()?;
    let receipts = crate::cli::pm::message_receipts_path(worktree_root);
    // Nearly every hook finds nothing kept: it reads one folder.
    let kept = messages::issues_with_held_pm_messages(&receipts).unwrap_or_default();
    if kept.is_empty() {
        return None;
    }
    let session = crate::criteria_notice::load_session(&session_id)?;
    let issue = session
        .linked_issue_number
        .filter(|issue| kept.contains(issue))?;
    crate::criteria_notice::leading_binding(&session)?;
    drop_ended(worktree_root);
    let taken = messages::take_held_pm_messages(&receipts, issue, &session.id, UtcTimestamp::now())
        .unwrap_or_else(|error| {
            tracing::warn!(%error, issue, "kept PM messages could not be handed over");
            Vec::new()
        });
    if taken.is_empty() {
        return None;
    }
    let mut text = format!(
        "The Project Manager sent this for Issue #{issue} while no agent was at work on it. It is shown once. Follow it together with the current Issue; where the two differ, ask the Project Manager.\n"
    );
    for message in taken {
        text.push_str(&format!(
            "\n[sent {}, operation {}]\n{}{}\n",
            message.sent_at.to_rfc3339_seconds(),
            message.operation_id,
            message.text.trim_end(),
            message
                .reply_timeout_secs
                .map(|seconds| {
                    messages::pm_message_reply_instruction(&message.operation_id, seconds)
                })
                .unwrap_or_default(),
        ));
    }
    Some(text)
}
