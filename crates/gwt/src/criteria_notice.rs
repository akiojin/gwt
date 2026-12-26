//! Whether the agent at work was told of criteria that changed, and whether it
//! read them (Issue #9153, managed-hooks-v2 FR-065).
//!
//! One small file per Issue beside the Issues settings holds the times of the
//! latest change. It is for the Project Manager to look at: nothing waits for
//! it, and what cannot be written is only logged.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::cli::execution_state::{
    execution_binding_authorizes_current_generation, ExecutionOwnerKey, ExecutionOwnerKind,
};
use crate::scheduler_gate::CriteriaChange;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Notice {
    /// The change it is about, [`CriteriaChange::revision`].
    revision: String,
    /// The session it belongs to: another one was not told and did not read.
    session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    told_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    read_at: Option<String>,
}

fn path(project_root: &Path, issue_number: u64) -> PathBuf {
    crate::scheduler_prefs_path_for_repo_path(project_root)
        .with_file_name("criteria-notices")
        .join(format!("{issue_number}.json"))
}

fn load(project_root: &Path, issue_number: u64) -> Option<Notice> {
    serde_json::from_slice(&std::fs::read(path(project_root, issue_number)).ok()?).ok()
}

/// The notice of this session about this change, or a new one.
fn of(root: &Path, issue_number: u64, session_id: &str, change: &CriteriaChange) -> Notice {
    load(root, issue_number)
        .filter(|saved| saved.revision == change.revision && saved.session_id == session_id)
        .unwrap_or_else(|| Notice {
            revision: change.revision.clone(),
            session_id: session_id.to_string(),
            told_at: None,
            read_at: None,
        })
}

fn save(root: &Path, issue_number: u64, notice: &Notice) {
    let path = path(root, issue_number);
    let saved = serde_json::to_vec(notice)
        .map_err(std::io::Error::other)
        .and_then(|bytes| {
            std::fs::create_dir_all(path.parent().unwrap_or(root))?;
            gwt_core::atomic_file::write_atomic(&path, &bytes)
        });
    if let Err(error) = saved {
        tracing::warn!(%error, issue_number, "criteria notice could not be recorded");
    }
}

fn now() -> String {
    gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds()
}

/// The binding of `session` when it is the one that leads its Issue now. A
/// reviewer, a session that was replaced and one in another worktree do not.
pub(crate) fn leading_binding(
    session: &gwt_agent::Session,
) -> Option<gwt_agent::ExecutionBindingIdentity> {
    if session.review_dispatch {
        return None;
    }
    let identity = gwt_agent::SessionExecutionIdentity::from_session(session).ok()??;
    let kind = match identity.execution_binding.owner_kind.as_str() {
        "issue" => ExecutionOwnerKind::Issue,
        "spec" => ExecutionOwnerKind::Spec,
        _ => return None,
    };
    let owner = ExecutionOwnerKey {
        kind,
        number: session.linked_issue_number?,
    };
    let binding = identity.execution_binding.identity;
    execution_binding_authorizes_current_generation(
        &session.worktree_path,
        owner,
        &session.id,
        &binding,
    )
    .unwrap_or(false)
    .then_some(binding)
}

pub(crate) fn load_session(session_id: &str) -> Option<gwt_agent::Session> {
    gwt_agent::validate_session_id_path_component(session_id).ok()?;
    gwt_agent::Session::load(
        &gwt_core::paths::gwt_sessions_dir().join(format!("{session_id}.toml")),
    )
    .ok()
    .filter(|session| session.id == session_id)
}

/// The notice was put before the agent of `session`.
pub(crate) fn told(root: &Path, issue_number: u64, session_id: &str, change: &CriteriaChange) {
    let mut notice = of(root, issue_number, session_id, change);
    if notice.told_at.is_none() {
        notice.told_at = Some(now());
        save(root, issue_number, &notice);
    }
}

/// `entry` was just shown to whoever asked for it. It counts as read when the
/// session that asked leads this Issue and what it saw holds the criteria as
/// they changed: an older copy does not.
pub(crate) fn shown(root: &Path, entry: &gwt_github::CacheEntry) {
    let issue_number = entry.snapshot.number.0;
    let Some(session) = gwt_core::env::var(gwt_agent::GWT_SESSION_ID_ENV)
        .ok()
        .and_then(|session_id| load_session(&session_id))
        .filter(|session| session.linked_issue_number == Some(issue_number))
    else {
        return;
    };
    let Ok(prefs) = crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(root))
    else {
        return;
    };
    let Some((change, snapshot)) = prefs
        .autonomous_records
        .iter()
        .find(|record| record.issue_number == issue_number)
        .and_then(|record| {
            Some((
                record.criteria_change.as_ref()?,
                record.acceptance_snapshot.as_ref()?,
            ))
        })
    else {
        return;
    };
    let mut notice = of(root, issue_number, &session.id, change);
    if notice.read_at.is_some() {
        return;
    }
    let text =
        crate::scheduler_worker::acceptance_source_text(&entry.snapshot.body, &entry.spec_body);
    let seen = snapshot.change_to(
        &crate::scheduler_gate::classify_acceptance_criteria(&text),
        &change.noticed_at,
    );
    if seen.is_none_or(|seen| seen.revision != change.revision)
        || leading_binding(&session).is_none()
    {
        return;
    }
    notice.read_at = Some(now());
    save(root, issue_number, &notice);
}

/// Add the times to the rows of the status that carry a change.
pub(crate) fn attach(project_root: &Path, status: &mut crate::SchedulerAgentStatus) {
    for row in &mut status.inbox {
        if let Some(change) = row.criteria_change.as_mut() {
            add_times(project_root, row.issue_number, change);
        }
    }
}

/// Only what the session that leads the Issue now was told and read.
pub(crate) fn add_times(project_root: &Path, issue_number: u64, change: &mut CriteriaChange) {
    let notice = load(project_root, issue_number).filter(|notice| {
        notice.revision == change.revision
            && load_session(&notice.session_id)
                .is_some_and(|session| leading_binding(&session).is_some())
    });
    if let Some(notice) = notice {
        change.told_at = notice.told_at;
        change.read_at = notice.read_at;
    }
}
