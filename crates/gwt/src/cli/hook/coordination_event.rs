//! `gwtd hook coordination-event <event>` — append meaningful coordination
//! summaries to the shared Board timeline.

use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
};

use gwt_agent::{Session, GWT_SESSION_ID_ENV};
use gwt_core::{
    coordination::{
        load_entries_since, post_entry, post_entry_deterministic, AuthorKind,
        BoardDeterministicOutcome, BoardEntry, BoardEntryKind,
    },
    paths::gwt_cache_dir,
};
use gwt_github::{Cache, IssueNumber};
use serde::{Deserialize, Serialize};

use super::HookError;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct IssueBranchLinkStore {
    branches: HashMap<String, u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct IssueContext {
    number: u64,
    title: String,
    is_spec: bool,
}

pub fn handle(event: &str) -> Result<(), HookError> {
    let sessions_dir = gwt_core::paths::gwt_sessions_dir();
    let Some(session) = current_session_from_env(&sessions_dir) else {
        return Ok(());
    };

    let cache_root =
        crate::issue_cache::issue_cache_root_for_repo_path_or_detached(&session.worktree_path);
    let linkage_store_path = default_issue_linkage_store_path(&session.worktree_path);
    sync_coordination_for_session_with_paths(
        &session,
        event,
        &cache_root,
        linkage_store_path.as_deref(),
    )
}

fn current_session_from_env(sessions_dir: &Path) -> Option<Session> {
    let session_id = gwt_core::env::var_os(GWT_SESSION_ID_ENV)?;
    let path = sessions_dir.join(format!("{}.toml", session_id.to_string_lossy()));
    if !path.exists() {
        return None;
    }
    match Session::load_and_migrate(&path) {
        Ok(session) => Some(session),
        Err(error) => {
            crate::cli::hook::diagnostics::stderr_line(format_args!(
                "gwtd hook coordination-event: failed to load session metadata {}: {error}",
                path.display()
            ));
            None
        }
    }
}

fn sync_coordination_for_session_with_paths(
    session: &Session,
    event: &str,
    cache_root: &Path,
    linkage_store_path: Option<&Path>,
) -> Result<(), HookError> {
    let Some(mut entry) =
        board_entry_for_event_with_paths(session, event, cache_root, linkage_store_path)?
    else {
        return Ok(());
    };

    // Issue #3655 AC-3: while an unblock request is standing, the routine
    // lifecycle summary is worse than silence. "ready for the next
    // instruction" is a `status` post, and a `status` post moves the Work back
    // to Active — so the generic Stop notice literally overwrote the blocked
    // state, and on the Board it buried the request under a line that reads
    // like everything is fine. The escalation stays the last word about this
    // owner until somebody resolves it.
    if suppress_lifecycle_summary_for_open_escalation(session, &entry) {
        tracing::debug!(
            session_id = %session.id,
            owners = ?entry.related_owners,
            "lifecycle summary suppressed: an unblock request is still open"
        );
        return Ok(());
    }

    if suppress_ready_for_saved_switch(session, &entry) {
        // ACK already saved a Paused Work and pushed its event shards. The
        // native Idle observation is still emitted; this source is waiting
        // for the Host, not asking a human for another task.
        return Ok(());
    }

    if entry.state.as_deref() == Some("started") {
        // Provider compaction can replay SessionStart within the same gwt
        // Session. Recognize pre-upgrade random-id starts in archived history
        // as well as new deterministic starts, without another sidecar.
        if load_entries_since(&session.worktree_path, session.created_at)
            .map_err(coordination_as_hook_error)?
            .iter()
            .any(|prior| {
                prior.origin_session_id.as_deref() == Some(session.id.as_str())
                    && prior.state.as_deref() == Some("started")
            })
        {
            return Ok(());
        }
        entry.id = format!("hook-session-start:{}", session.id);
        // The deterministic append arbitrates concurrent first starts. The
        // first payload wins even if Issue metadata changes between replays.
        if let BoardDeterministicOutcome::Appended(outcome) =
            post_entry_deterministic(&session.worktree_path, entry)
                .map_err(coordination_as_hook_error)?
        {
            outcome
                .into_snapshot()
                .map_err(coordination_as_hook_error)?;
        }
    } else {
        post_entry(&session.worktree_path, entry).map_err(coordination_as_hook_error)?;
    }
    Ok(())
}

fn suppress_ready_for_saved_switch(session: &Session, entry: &BoardEntry) -> bool {
    use crate::issue_monitor::AgentSwitchStage;
    if entry.kind != BoardEntryKind::Status || entry.state.as_deref() != Some("ready") {
        return false;
    }
    let Ok(Some(identity)) = gwt_agent::SessionExecutionIdentity::from_session(session) else {
        return false;
    };
    let root = session
        .project_state_root
        .as_deref()
        .unwrap_or(&session.worktree_path);
    let prefs = match crate::load_issue_monitor_prefs(
        &crate::issue_monitor_prefs_path_for_repo_path(root),
    ) {
        Ok(prefs) => prefs,
        Err(error) => {
            tracing::warn!(%error, "saved switch observation unavailable; retaining normal Stop notice");
            return false;
        }
    };
    prefs.agent_switch_intents.values().any(|intent| {
        intent.checkpoint.is_some()
            && matches!(
                intent.stage,
                AgentSwitchStage::CheckpointVerified
                    | AgentSwitchStage::StoppingCurrent
                    | AgentSwitchStage::LaunchingNext
                    | AgentSwitchStage::Returned
                    | AgentSwitchStage::Resuming
                    | AgentSwitchStage::Unknown
            )
            && intent.source.assignment.session_id.as_deref() == Some(session.id.as_str())
            && intent
                .runtime_stop
                .as_ref()
                .is_some_and(|proof| proof.execution_identity == identity)
    })
}

fn suppress_lifecycle_summary_for_open_escalation(session: &Session, entry: &BoardEntry) -> bool {
    // Only the Stop notice. `SessionStart` on a blocked owner is the opposite
    // signal — it is how the Board shows that the fresh launch the escalation
    // asked for actually happened — so withholding it would hide the PM's own
    // answer to the request.
    if entry.kind != BoardEntryKind::Status || entry.state.as_deref() != Some("ready") {
        return false;
    }
    let store = match gwt_core::coordination::load_escalation_store(&session.worktree_path) {
        Ok(store) => store,
        Err(error) => {
            // Fail open: a readable Board post is better than a dropped one.
            tracing::warn!(
                %error,
                "could not read the escalation index; posting the lifecycle summary anyway"
            );
            return false;
        }
    };
    entry
        .related_owners
        .iter()
        .any(|owner| !store.open_for_owner(owner).is_empty())
}

fn board_entry_for_event_with_paths(
    session: &Session,
    event: &str,
    cache_root: &Path,
    linkage_store_path: Option<&Path>,
) -> Result<Option<BoardEntry>, HookError> {
    if crate::pm_registry::pane_is_pm(
        session
            .project_state_root
            .as_deref()
            .unwrap_or(&session.worktree_path),
        Some(&session.worktree_path),
        Some(&session.id),
    ) {
        return Ok(None);
    }
    let context = resolve_issue_context_with_paths(session, cache_root, linkage_store_path);
    let owner_label = match context.as_ref() {
        Some(context) => issue_context_label(context),
        None if session.review_dispatch => "changes".to_string(),
        None => return Ok(None),
    };
    let display_name = if session.review_dispatch {
        format!("Review: {}", session.display_name)
    } else {
        session.display_name.clone()
    };
    let activity = if session.review_dispatch {
        "review"
    } else {
        "work"
    };
    let branch_suffix = if session.branch.trim().is_empty() {
        String::new()
    } else {
        format!(" ({})", session.branch)
    };
    let (state, body) = match event {
        "SessionStart" => (
            Some("started".to_string()),
            format!(
                "{} started {} on {}{}",
                display_name, activity, owner_label, branch_suffix
            ),
        ),
        "Stop" => (
            Some("ready".to_string()),
            format!(
                "{} is ready for the next instruction on {}{}",
                display_name, owner_label, branch_suffix
            ),
        ),
        _ => return Ok(None),
    };

    let mut entry = BoardEntry::new(
        AuthorKind::Agent,
        session.display_name.clone(),
        BoardEntryKind::Status,
        body,
        state,
        None,
        Vec::new(),
        context
            .as_ref()
            .filter(|_| !session.review_dispatch)
            .map(|context| vec![context.number.to_string()])
            .unwrap_or_default(),
    );
    if !session.branch.trim().is_empty() {
        entry = entry.with_origin_branch(session.branch.clone());
    }
    if !session.id.trim().is_empty() {
        entry = entry.with_origin_session_id(session.id.clone());
    }
    if !session.display_name.trim().is_empty() {
        entry = entry.with_origin_agent_id(session.display_name.clone());
    }
    if let Some(name) = session.agent_name.as_ref() {
        entry = entry.with_origin_agent_name(name.clone());
    }
    Ok(Some(entry))
}

fn resolve_issue_context_with_paths(
    session: &Session,
    cache_root: &Path,
    linkage_store_path: Option<&Path>,
) -> Option<IssueContext> {
    let issue_number = session
        .linked_issue_number
        .or_else(|| linked_issue_number_for_branch(session, linkage_store_path))?;

    let cache = Cache::new(cache_root.to_path_buf());
    let entry = cache.load_entry(IssueNumber(issue_number));
    let title = entry
        .as_ref()
        .map(|entry| entry.snapshot.title.trim())
        .filter(|title| !title.is_empty())
        .map(str::to_string)
        .unwrap_or_default();
    let is_spec = entry
        .as_ref()
        .is_some_and(|entry| gwt_github::body::is_spec_body(&entry.snapshot.body));

    Some(IssueContext {
        number: issue_number,
        title,
        is_spec,
    })
}

/// The Issue a session owns: its explicit link, or the branch linkage store
/// gwt writes at launch.
///
/// Shared with `board.post` (Issue #3655) so an escalation is filed against the
/// same owner the lifecycle summaries name. Two independent answers here would
/// mean a blocked post that never reaches the Issue it is about.
pub(crate) fn linked_issue_number(session: &Session) -> Option<u64> {
    session.linked_issue_number.or_else(|| {
        let path = default_issue_linkage_store_path(&session.worktree_path)?;
        linked_issue_number_for_branch(session, Some(path.as_path()))
    })
}

fn linked_issue_number_for_branch(
    session: &Session,
    linkage_store_path: Option<&Path>,
) -> Option<u64> {
    let branch = session.branch.trim();
    if branch.is_empty()
        || session.launch_origin == gwt_agent::SessionLaunchOrigin::AutomaticRestore
    {
        return None;
    }
    let path = linkage_store_path?;
    let bytes = std::fs::read(path).ok()?;
    let store: IssueBranchLinkStore = serde_json::from_slice(&bytes).ok()?;
    store.branches.get(branch).copied()
}

fn issue_context_label(context: &IssueContext) -> String {
    let prefix = if context.is_spec {
        format!("SPEC #{}", context.number)
    } else {
        format!("Issue #{}", context.number)
    };

    if context.title.is_empty() {
        prefix
    } else {
        format!("{prefix} {}", context.title)
    }
}

fn default_issue_linkage_store_path(repo_path: &Path) -> Option<PathBuf> {
    let repo_hash = crate::index_worker::detect_repo_hash(repo_path)?;
    Some(
        gwt_cache_dir()
            .join("issue-links")
            .join(format!("{}.json", repo_hash.as_str())),
    )
}

fn coordination_as_hook_error(err: gwt_core::GwtError) -> HookError {
    HookError::Io(io::Error::other(err.to_string()))
}

#[cfg(test)]
mod tests {
    use gwt_agent::{AgentId, Session};
    use gwt_core::coordination::{
        coordination_events_path, load_snapshot, BoardEntry, BoardEntryKind,
    };
    use gwt_github::{CommentSnapshot, IssueSnapshot, IssueState, UpdatedAt};

    use super::*;

    fn sample_issue_snapshot(number: u64, title: &str, labels: Vec<&str>) -> IssueSnapshot {
        IssueSnapshot {
            author_login: None,
            number: IssueNumber(number),
            title: title.to_string(),
            body: String::new(),
            labels: labels.into_iter().map(str::to_string).collect(),
            state: IssueState::Open,
            updated_at: UpdatedAt::new("2026-04-14T00:00:00Z".to_string()),
            comments: Vec::<CommentSnapshot>::new(),
        }
    }

    #[test]
    fn pm_lifecycle_never_posts_implementation_status_with_stale_issue_links() {
        let dir = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(dir.path());
        let worktree = crate::pm_registry::pm_worktree_path_for_repo_path(dir.path());
        std::fs::create_dir_all(&worktree).unwrap();
        let cache_root = dir.path().join("issue-cache");
        let linkage = dir.path().join("issue-links.json");
        std::fs::write(&linkage, r#"{"branches":{"work":5286}}"#).unwrap();
        let mut session = Session::new(&worktree, "work", AgentId::ClaudeCode);
        session.launch_origin = gwt_agent::SessionLaunchOrigin::AutomaticRestore;

        for linked in [Some(5286), None] {
            session.linked_issue_number = linked;
            for event in ["SessionStart", "Stop"] {
                sync_coordination_for_session_with_paths(
                    &session,
                    event,
                    &cache_root,
                    Some(&linkage),
                )
                .unwrap();
            }
        }
        assert!(load_snapshot(&worktree).unwrap().board.entries.is_empty());
    }

    #[test]
    fn sync_coordination_for_session_appends_spec_summary_when_issue_context_exists() {
        let dir = tempfile::tempdir().unwrap();
        let cache_root = dir.path().join("issue-cache");
        let cache = Cache::new(cache_root.clone());
        let mut entry = sample_issue_snapshot(1974, "Coordination Domain — Shared Board", vec![]);
        entry.body = "<!-- gwt-spec id=1974 version=1 -->".into();
        cache.write_snapshot(&entry).unwrap();

        let mut session = Session::new(dir.path(), "feature/spec-1974", AgentId::Codex);
        session.linked_issue_number = Some(1974);
        session.agent_name = Some("ミオ".into());

        sync_coordination_for_session_with_paths(&session, "SessionStart", &cache_root, None)
            .unwrap();

        let snapshot = load_snapshot(dir.path()).unwrap();
        assert_eq!(snapshot.board.entries.len(), 1);
        let entry = &snapshot.board.entries[0];
        assert_eq!(entry.kind, BoardEntryKind::Status);
        assert_eq!(entry.author, "Codex");
        assert_eq!(entry.state.as_deref(), Some("started"));
        assert!(entry.body.contains("SPEC #1974"));
        assert!(entry.body.contains("Coordination Domain"));
        assert!(entry.body.contains("feature/spec-1974"));
        assert_eq!(entry.related_owners, vec!["1974".to_string()]);
        assert_eq!(entry.origin_branch.as_deref(), Some("feature/spec-1974"));
        assert_eq!(entry.origin_agent_id.as_deref(), Some("Codex"));
        assert_eq!(entry.origin_agent_name.as_deref(), Some("ミオ"));
        assert!(entry.origin_session_id.is_some());
    }

    #[test]
    fn session_start_is_once_per_session_after_repeated_provider_starts() {
        let dir = tempfile::tempdir().unwrap();
        let cache_root = dir.path().join("issue-cache");
        let mut session = Session::new(dir.path(), "work/issue-6906", AgentId::Codex);
        session.linked_issue_number = Some(6906);

        // A pre-upgrade start has a random Board id. It still counts as this
        // Session's start when compaction replays SessionStart after upgrade.
        let original =
            board_entry_for_event_with_paths(&session, "SessionStart", &cache_root, None)
                .unwrap()
                .unwrap();
        post_entry(dir.path(), original).unwrap();
        sync_coordination_for_session_with_paths(&session, "SessionStart", &cache_root, None)
            .unwrap();
        assert_eq!(load_snapshot(dir.path()).unwrap().board.entries.len(), 1);

        let mut next = Session::new(dir.path(), "work/issue-6906", AgentId::Codex);
        next.linked_issue_number = Some(6906);
        sync_coordination_for_session_with_paths(&next, "SessionStart", &cache_root, None).unwrap();
        sync_coordination_for_session_with_paths(&next, "Stop", &cache_root, None).unwrap();
        sync_coordination_for_session_with_paths(&next, "UserPromptSubmit", &cache_root, None)
            .unwrap();
        sync_coordination_for_session_with_paths(&next, "SessionStart", &cache_root, None).unwrap();

        let entries = load_snapshot(dir.path()).unwrap().board.entries;
        assert_eq!(entries.len(), 3, "one start per Session and one Stop");
        assert_eq!(
            entries[0].origin_session_id.as_deref(),
            Some(session.id.as_str())
        );
        assert_eq!(
            entries[1].origin_session_id.as_deref(),
            Some(next.id.as_str())
        );
        assert_eq!(entries[2].state.as_deref(), Some("ready"));
        for entry in entries {
            assert!(!entry.body.contains("# Project Manager"));
            assert!(!entry.body.contains("# Active user instructions"));
            assert!(!entry.body.contains("Unread peer PM messages"));
            assert!(!entry.body.contains("Resident PM worktree"));
        }
    }

    #[test]
    fn review_lifecycle_summary_distinguishes_review_without_claiming_owner() {
        let dir = tempfile::tempdir().unwrap();
        let cache_root = dir.path().join("issue-cache");
        let mut session = Session::new(dir.path(), "review/issue-5478", AgentId::Codex);
        session.linked_issue_number = Some(5478);
        session.review_dispatch = true;

        for event in ["SessionStart", "Stop"] {
            sync_coordination_for_session_with_paths(&session, event, &cache_root, None).unwrap();
        }

        let snapshot = load_snapshot(dir.path()).unwrap();
        assert_eq!(snapshot.board.entries.len(), 2);
        for entry in &snapshot.board.entries {
            assert!(entry.body.starts_with("Review: Codex"), "{}", entry.body);
            assert!(entry.related_owners.is_empty());
        }
        let mut unlinked = session;
        unlinked.linked_issue_number = None;
        let entry = board_entry_for_event_with_paths(&unlinked, "SessionStart", &cache_root, None)
            .unwrap()
            .expect("an unlinked review still announces its role");
        assert!(entry.body.starts_with("Review: Codex"), "{}", entry.body);
        assert!(entry.related_owners.is_empty());
    }

    #[test]
    fn sync_coordination_for_session_uses_branch_linkage_store_when_session_link_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let cache_root = dir.path().join("issue-cache");
        let cache = Cache::new(cache_root.clone());
        cache
            .write_snapshot(&sample_issue_snapshot(
                1776,
                "Launch Agent issue linkage",
                vec!["ux"],
            ))
            .unwrap();
        let linkage_store_path = dir.path().join("issue-links.json");
        std::fs::write(
            &linkage_store_path,
            serde_json::to_vec_pretty(&IssueBranchLinkStore {
                branches: HashMap::from([("feature/issue-link".to_string(), 1776)]),
            })
            .unwrap(),
        )
        .unwrap();

        let mut session = Session::new(dir.path(), "feature/issue-link", AgentId::Codex);

        sync_coordination_for_session_with_paths(
            &session,
            "Stop",
            &cache_root,
            Some(linkage_store_path.as_path()),
        )
        .unwrap();

        let snapshot = load_snapshot(dir.path()).unwrap();
        assert_eq!(snapshot.board.entries.len(), 1);
        let entry = &snapshot.board.entries[0];
        assert_eq!(entry.state.as_deref(), Some("ready"));
        assert!(entry.body.contains("Issue #1776"));
        assert!(entry.body.contains("Launch Agent issue linkage"));

        session.launch_origin = gwt_agent::SessionLaunchOrigin::AutomaticRestore;
        assert!(
            board_entry_for_event_with_paths(
                &session,
                "Stop",
                &cache_root,
                Some(&linkage_store_path),
            )
            .unwrap()
            .is_none(),
            "automatic restore must not recover a historical branch owner"
        );
        session.linked_issue_number = Some(1776);
        assert!(
            board_entry_for_event_with_paths(&session, "Stop", &cache_root, None)
                .unwrap()
                .is_some(),
            "a restored implementation with a resolved owner still reports"
        );
    }

    #[test]
    fn sync_coordination_for_session_uses_issue_number_only_when_cache_entry_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let cache_root = dir.path().join("issue-cache");
        let mut session = Session::new(dir.path(), "feature/missing-cache", AgentId::Codex);
        session.linked_issue_number = Some(2042);

        sync_coordination_for_session_with_paths(&session, "Stop", &cache_root, None).unwrap();

        let snapshot = load_snapshot(dir.path()).unwrap();
        assert_eq!(snapshot.board.entries.len(), 1);
        let entry = &snapshot.board.entries[0];
        assert!(entry.body.contains("Issue #2042"));
        assert!(!entry.body.contains("Issue #2042 Issue #2042"));
    }

    #[test]
    fn saved_switch_stop_preserves_pause_and_foreign_or_cancelled_sessions_still_report() {
        use crate::issue_monitor::{AgentSwitchDisposition, AgentSwitchStage};
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(dir.path().join("home"));
        let cache_root = dir.path().join("issue-cache");
        let mut session = Session::new(dir.path(), "work/issue-43", AgentId::Codex);
        session.linked_issue_number = Some(43);
        session.repo_hash = Some("repository".into());
        session.execution_binding = Some(gwt_agent::SessionExecutionBinding {
            schema_version: 1,
            session_id: session.id.clone(),
            repo_hash: "repository".into(),
            owner_kind: "issue".into(),
            owner_number: 43,
            capability_generation: 1,
            identity: gwt_agent::ExecutionBindingIdentity {
                generation_id: "generation".into(),
                binding_id: "binding".into(),
                ledger_head_hash: "head".into(),
            },
        });
        let identity = gwt_agent::SessionExecutionIdentity::from_session(&session)
            .unwrap()
            .unwrap();
        let operation = "95a88b8f-c437-493b-b59c-894d7469876c";
        let intent = serde_json::from_value(serde_json::json!({
            "request":{"operation_id":operation,"member_id":"member","expected_roster_revision":1,"target_issue_number":44},
            "source":{"assignment":{"reservation_id":"reservation","session_id":session.id,"issue_number":43,"host_id":"host","host_pid":1,"host_started_at":2},
                "window_id":"window","claim_id":"claim","confirmation":{"window_id":"window","claim_id":"claim","confirmed_at":"2026-10-26T00:00:00Z"}},
            "stage":"checkpoint_verified",
            "checkpoint":{"verified_head":"1111111111111111111111111111111111111111","work_id":"work","board_entry_id":"handoff"},
            "runtime_stop":{"issue_number":43,"window_id":"window","session_id":session.id,"execution_identity":identity,
                "host_pid":1,"host_started_at":2,"runtime_incarnation":3,"child_pid":4,"child_started_at":5,"requested_at":"2026-10-26T00:00:00Z"}
        })).unwrap();
        let path = crate::issue_monitor_prefs_path_for_repo_path(dir.path());
        let mut prefs = crate::IssueMonitorPrefs::default();
        prefs.agent_switch_intents.insert(operation.into(), intent);
        crate::save_issue_monitor_prefs(&path, &prefs).unwrap();

        sync_coordination_for_session_with_paths(&session, "Stop", &cache_root, None).unwrap();
        assert!(
            load_snapshot(dir.path()).unwrap().board.entries.is_empty(),
            "saved source waits for Host without a new Active Work event"
        );
        let saved = prefs.agent_switch_intents.get_mut(operation).unwrap();
        saved.request.disposition = AgentSwitchDisposition::SaveAndReturn;
        saved.request.target_issue_number = None;
        saved.stage = AgentSwitchStage::Returned;
        crate::save_issue_monitor_prefs(&path, &prefs).unwrap();
        sync_coordination_for_session_with_paths(&session, "Stop", &cache_root, None).unwrap();
        assert!(
            load_snapshot(dir.path()).unwrap().board.entries.is_empty(),
            "late ready notice cannot reactivate returned Work"
        );
        sync_coordination_for_session_with_paths(&session, "SessionStart", &cache_root, None)
            .unwrap();
        assert_eq!(load_snapshot(dir.path()).unwrap().board.entries.len(), 1);
        let mut foreign = session.clone();
        foreign
            .execution_binding
            .as_mut()
            .unwrap()
            .capability_generation += 1;
        sync_coordination_for_session_with_paths(&foreign, "Stop", &cache_root, None).unwrap();
        assert_eq!(load_snapshot(dir.path()).unwrap().board.entries.len(), 2);
        prefs.agent_switch_intents.get_mut(operation).unwrap().stage = AgentSwitchStage::Cancelled;
        crate::save_issue_monitor_prefs(&path, &prefs).unwrap();
        sync_coordination_for_session_with_paths(&session, "Stop", &cache_root, None).unwrap();
        assert_eq!(load_snapshot(dir.path()).unwrap().board.entries.len(), 3);
    }

    /// Issue #3655 AC-3: the Stop-gate summary must not overwrite or bury a
    /// standing unblock request.
    #[test]
    fn stop_lifecycle_summary_is_withheld_while_an_unblock_request_is_open() {
        let dir = tempfile::tempdir().unwrap();
        let cache_root = dir.path().join("issue-cache");
        let mut session = Session::new(dir.path(), "work/issue-2338", AgentId::ClaudeCode);
        session.linked_issue_number = Some(2338);

        let escalation = BoardEntry::new(
            AuthorKind::Agent,
            "Claude Code",
            BoardEntryKind::Blocked,
            "事象: execution.reopen が immutable\n原因: Completed ECR\n依頼: fresh launch\n再開条件: 新 pane\n待ちの種類: 環境",
            None,
            None,
            vec![],
            vec!["2338".to_string()],
        );
        gwt_core::coordination::post_entry(dir.path(), escalation).unwrap();

        sync_coordination_for_session_with_paths(&session, "Stop", &cache_root, None).unwrap();

        let snapshot = load_snapshot(dir.path()).unwrap();
        assert_eq!(
            snapshot.board.entries.len(),
            1,
            "the routine ready notice must not be appended over an open escalation"
        );
        assert_eq!(snapshot.board.entries[0].kind, BoardEntryKind::Blocked);
    }

    /// The suppression must lift the moment the escalation is resolved, or a
    /// blocked post would silence the agent's lifecycle forever.
    #[test]
    fn stop_lifecycle_summary_returns_once_the_unblock_request_is_resolved() {
        let dir = tempfile::tempdir().unwrap();
        let cache_root = dir.path().join("issue-cache");
        let mut session = Session::new(dir.path(), "work/issue-2338", AgentId::ClaudeCode);
        session.linked_issue_number = Some(2338);

        let escalation = BoardEntry::new(
            AuthorKind::Agent,
            "Claude Code",
            BoardEntryKind::Blocked,
            "事象: 拒否\n原因: immutable\n依頼: fresh launch\n再開条件: 新 pane\n待ちの種類: 環境",
            None,
            None,
            vec![],
            vec!["2338".to_string()],
        );
        let escalation_id = escalation.id.clone();
        gwt_core::coordination::post_entry(dir.path(), escalation).unwrap();

        let mut resolution = BoardEntry::new(
            AuthorKind::User,
            "You",
            BoardEntryKind::Decision,
            "fresh launch を手配しました",
            None,
            None,
            vec![],
            vec!["2338".to_string()],
        );
        resolution.resolves_entry_ids = vec![escalation_id];
        gwt_core::coordination::post_entry(dir.path(), resolution).unwrap();

        sync_coordination_for_session_with_paths(&session, "Stop", &cache_root, None).unwrap();

        let snapshot = load_snapshot(dir.path()).unwrap();
        assert_eq!(snapshot.board.entries.len(), 3);
        assert!(snapshot.board.entries[2].body.contains("next instruction"));
    }

    /// The fresh launch an escalation asked for must still announce itself:
    /// `SessionStart` on a blocked owner is the PM's answer becoming visible,
    /// not more noise on top of the request.
    #[test]
    fn session_start_still_posts_while_an_unblock_request_is_open() {
        let dir = tempfile::tempdir().unwrap();
        let cache_root = dir.path().join("issue-cache");
        let mut session = Session::new(dir.path(), "work/issue-2338", AgentId::ClaudeCode);
        session.linked_issue_number = Some(2338);

        let escalation = BoardEntry::new(
            AuthorKind::Agent,
            "Claude Code",
            BoardEntryKind::Blocked,
            "事象: 拒否\n原因: immutable\n依頼: fresh launch\n再開条件: 新 pane\n待ちの種類: 環境",
            None,
            None,
            vec![],
            vec!["2338".to_string()],
        );
        gwt_core::coordination::post_entry(dir.path(), escalation).unwrap();

        sync_coordination_for_session_with_paths(&session, "SessionStart", &cache_root, None)
            .unwrap();

        let snapshot = load_snapshot(dir.path()).unwrap();
        assert_eq!(snapshot.board.entries.len(), 2);
        assert_eq!(snapshot.board.entries[1].state.as_deref(), Some("started"));
    }

    /// A block on one Issue must not silence the lifecycle of another.
    #[test]
    fn stop_lifecycle_summary_is_unaffected_by_another_owners_escalation() {
        let dir = tempfile::tempdir().unwrap();
        let cache_root = dir.path().join("issue-cache");
        let mut session = Session::new(dir.path(), "work/issue-3645", AgentId::ClaudeCode);
        session.linked_issue_number = Some(3645);

        let escalation = BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Blocked,
            "事象: 拒否\n原因: immutable\n依頼: fresh launch\n再開条件: 新 pane\n待ちの種類: 環境",
            None,
            None,
            vec![],
            vec!["2338".to_string()],
        );
        gwt_core::coordination::post_entry(dir.path(), escalation).unwrap();

        sync_coordination_for_session_with_paths(&session, "Stop", &cache_root, None).unwrap();

        let snapshot = load_snapshot(dir.path()).unwrap();
        assert_eq!(snapshot.board.entries.len(), 2);
        assert!(snapshot.board.entries[1].body.contains("Issue #3645"));
    }

    #[test]
    fn sync_coordination_for_session_skips_lifecycle_summary_without_issue_context() {
        let dir = tempfile::tempdir().unwrap();
        let cache_root = dir.path().join("issue-cache");
        let session = Session::new(dir.path(), "feature/demo", AgentId::Codex);

        sync_coordination_for_session_with_paths(&session, "SessionStart", &cache_root, None)
            .unwrap();

        let snapshot = load_snapshot(dir.path()).unwrap();
        assert!(snapshot.board.entries.is_empty());
    }

    #[test]
    fn sync_coordination_for_session_accepts_legacy_board_post_entries() {
        let dir = tempfile::tempdir().unwrap();
        let cache_root = dir.path().join("issue-cache");
        let cache = Cache::new(cache_root.clone());
        cache
            .write_snapshot(&sample_issue_snapshot(
                1989,
                "Legacy coordination migration",
                vec![],
            ))
            .unwrap();

        let mut legacy_entry = BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Status,
            "legacy waiting",
            Some("waiting_input".into()),
            None,
            vec![],
            vec![],
        );
        legacy_entry.created_at = "2026-04-14T00:00:00Z"
            .parse::<gwt_core::timestamp::UtcTimestamp>()
            .unwrap();
        legacy_entry.updated_at = legacy_entry.created_at;
        std::fs::create_dir_all(dir.path().join(".gwt/coordination")).unwrap();
        std::fs::write(
            coordination_events_path(dir.path()),
            format!(
                "{}\n",
                serde_json::json!({
                    "type": "board_post",
                    "entry": legacy_entry,
                })
            ),
        )
        .unwrap();

        let mut session = Session::new(dir.path(), "bugfix/issue-1989", AgentId::Codex);
        session.linked_issue_number = Some(1989);

        sync_coordination_for_session_with_paths(&session, "SessionStart", &cache_root, None)
            .unwrap();

        let snapshot = load_snapshot(dir.path()).unwrap();
        assert_eq!(snapshot.board.entries.len(), 2);
        assert_eq!(snapshot.board.entries[0].body, "legacy waiting");
        assert!(snapshot.board.entries[1].body.contains("Issue #1989"));
    }

    #[test]
    fn sync_coordination_for_stop_accepts_legacy_board_post_entries() {
        let dir = tempfile::tempdir().unwrap();
        let cache_root = dir.path().join("issue-cache");
        let cache = Cache::new(cache_root.clone());
        cache
            .write_snapshot(&sample_issue_snapshot(
                1989,
                "Legacy coordination migration",
                vec![],
            ))
            .unwrap();

        let mut legacy_entry = BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Status,
            "legacy waiting",
            Some("waiting_input".into()),
            None,
            vec![],
            vec![],
        );
        legacy_entry.created_at = "2026-04-14T00:00:00Z"
            .parse::<gwt_core::timestamp::UtcTimestamp>()
            .unwrap();
        legacy_entry.updated_at = legacy_entry.created_at;
        std::fs::create_dir_all(dir.path().join(".gwt/coordination")).unwrap();
        std::fs::write(
            coordination_events_path(dir.path()),
            format!(
                "{}\n",
                serde_json::json!({
                    "type": "board_post",
                    "entry": legacy_entry,
                })
            ),
        )
        .unwrap();

        let mut session = Session::new(dir.path(), "bugfix/issue-1989", AgentId::Codex);
        session.linked_issue_number = Some(1989);

        sync_coordination_for_session_with_paths(&session, "Stop", &cache_root, None).unwrap();

        let snapshot = load_snapshot(dir.path()).unwrap();
        assert_eq!(snapshot.board.entries.len(), 2);
        assert_eq!(snapshot.board.entries[0].body, "legacy waiting");
        assert_eq!(snapshot.board.entries[1].state.as_deref(), Some("ready"));
        assert!(snapshot.board.entries[1].body.contains("Issue #1989"));
        assert!(snapshot.board.entries[1].body.contains("next instruction"));
    }
}
