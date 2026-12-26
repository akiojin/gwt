//! Board provider resolution and routing (SPEC-2959).
//!
//! `gwt-core` owns the [`BoardProvider`] trait and the filesystem
//! [`LocalProvider`], but it cannot read `gwt-config` (the two crates are
//! mutually independent). Provider *selection* therefore lives here, in the
//! `gwt` crate, which depends on both.
//!
//! Call sites route Board reads/writes through the free-function shims below
//! instead of calling `gwt_core::coordination` directly. Each shim resolves the
//! provider via [`provider_for`]. The Board has one source, GitHub Discussions,
//! with the local store as its outbox and read cache, so that is always
//! `LocalProvider`. Slack and Teams stopped being Board sources
//! (board-remote-discussion-sync FR-017, FR-018): a choice saved before that
//! stays in its file, and routes nothing.

use gwt_core::timestamp::UtcTimestamp;

use std::path::Path;

use gwt_config::{BoardProviderKind, ProjectBoardConfig, Settings};
use gwt_core::coordination::{
    AuthorKind, BoardAudienceScope, BoardDeterministicOutcome, BoardEntry, BoardEntryKind,
    BoardHistoryPage, BoardPostOutcome, BoardProvider, CoordinationSnapshot, LocalProvider,
    PromptBoardRead, PromptBoardReadRequest,
};
use gwt_core::paths::gwt_repo_local_work_dir;
use gwt_core::recovery::RecoveryProvider;
use gwt_core::Result;

/// Per-thread prompt-provider override used only by unit tests. Thread-local so
/// parallel tests never race on it.
#[cfg(test)]
pub(crate) mod test_provider_override {
    use gwt_core::coordination::{BoardProvider, PromptBoardRead, PromptBoardReadRequest};
    use std::{cell::RefCell, path::Path, rc::Rc};

    thread_local! {
        static PROMPT_PROVIDER: RefCell<Option<Rc<dyn BoardProvider>>> = const { RefCell::new(None) };
    }

    pub(crate) fn force_prompt_provider(provider: Rc<dyn BoardProvider>) -> PromptProviderGuard {
        let previous = PROMPT_PROVIDER.with(|cell| cell.replace(Some(provider)));
        PromptProviderGuard(previous)
    }

    pub(crate) fn has_forced_prompt_provider() -> bool {
        PROMPT_PROVIDER.with(|cell| cell.borrow().is_some())
    }

    pub(crate) fn load_prompt_reminder_for_repo_hash(
        worktree_root: &Path,
        repo_hash: Option<&str>,
        request: &PromptBoardReadRequest<'_>,
    ) -> Option<gwt_core::Result<PromptBoardRead>> {
        PROMPT_PROVIDER.with(|cell| {
            cell.borrow().as_ref().map(|provider| {
                provider.load_prompt_reminder_for_repo_hash(
                    worktree_root,
                    repo_hash,
                    PromptBoardReadRequest {
                        diff_since: request.diff_since,
                        cursor: request.cursor,
                        scope: request.scope,
                        status_author: request.status_author,
                        status_kind: request.status_kind,
                        status_since: request.status_since,
                    },
                )
            })
        })
    }

    /// RAII guard restoring the previous override on drop.
    pub(crate) struct PromptProviderGuard(Option<Rc<dyn BoardProvider>>);

    impl Drop for PromptProviderGuard {
        fn drop(&mut self) {
            PROMPT_PROVIDER.with(|cell| {
                cell.replace(self.0.take());
            });
        }
    }
}

/// The provider that serves a repo's Board. A saved Slack or Teams choice does
/// not change it.
pub fn provider_for(_worktree_root: &Path) -> Box<dyn BoardProvider> {
    Box::new(LocalProvider)
}

/// Capture the provider and its recovery capability route once. The delivery
/// coordinator performs capability preflight on this exact provider instance
/// before deriving Session authority or opening a Store.
pub(crate) fn recovery_route_for(
    worktree_root: &Path,
) -> crate::recovery_delivery::RecoveryDeliveryRoute {
    crate::recovery_delivery::RecoveryDeliveryRoute::new(
        RecoveryProvider::Local,
        provider_for(worktree_root),
    )
}

/// A JSON/human-facing view of how a repo's Board routes (SPEC-2963 FR-026),
/// for `gwtd board.config.show` and the settings screen.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct BoardRouting {
    /// Effective provider kind. Always `local`.
    pub provider: String,
    /// Where a saved choice comes from: `project` (board.toml) or `global`.
    pub provider_source: &'static str,
    /// A saved `slack` or `teams` that no longer routes anything, so that the
    /// person who chose it can see why posts stay here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unused_provider: Option<&'static str>,
    /// Absolute path of the per-project config file consulted.
    pub config_path: String,
}

/// Resolve the Board routing for a repo, for inspection / confirmation.
pub fn routing_for(worktree_root: &Path) -> BoardRouting {
    let work_dir = gwt_repo_local_work_dir(worktree_root);
    let project = ProjectBoardConfig::load_from_work_dir(&work_dir).provider;
    let saved = project.unwrap_or_else(|| Settings::load().unwrap_or_default().board.provider);
    BoardRouting {
        provider: BoardProviderKind::Local.as_str().to_string(),
        provider_source: if project.is_some() {
            "project"
        } else {
            "global"
        },
        unused_provider: (saved != BoardProviderKind::Local).then(|| saved.as_str()),
        config_path: work_dir
            .join(gwt_config::PROJECT_BOARD_FILE)
            .display()
            .to_string(),
    }
}

/// Update a repo's per-project `board.toml` (`gwtd board.config.set`). For each
/// field: `Some(value)` sets it (`Some(None)` clears → inherit global),
/// `None` leaves it unchanged. Returns the resulting routing.
pub fn update_project_board_config(
    worktree_root: &Path,
    provider: Option<Option<BoardProviderKind>>,
    channel: Option<Option<String>>,
    tenant: Option<Option<String>>,
) -> std::io::Result<BoardRouting> {
    let work_dir = gwt_repo_local_work_dir(worktree_root);
    let mut cfg = ProjectBoardConfig::try_load_from_work_dir(&work_dir).map_err(|error| {
        std::io::Error::new(
            error.kind(),
            format!(
                "{} cannot be read, so it was not changed; correct it first: {error}",
                work_dir.join(gwt_config::PROJECT_BOARD_FILE).display()
            ),
        )
    })?;
    let trim_nonempty = |value: Option<String>| {
        value
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    if let Some(provider) = provider {
        cfg.provider = provider;
    }
    if let Some(channel) = channel {
        cfg.channel = trim_nonempty(channel);
    }
    if let Some(tenant) = tenant {
        cfg.tenant = trim_nonempty(tenant);
    }
    cfg.save_to_work_dir(&work_dir)?;
    Ok(routing_for(worktree_root))
}

fn after_local_operation<T>(root: &Path, result: Result<T>) -> Result<T> {
    if result.is_ok() {
        // The canonical Board replaces the older per-post mirror while on.
        if !crate::board_discussions::schedule(root) {
            crate::board_discussion_sync::schedule(root);
        }
    }
    result
}

fn local_post_committed(root: &Path, entry: &BoardEntry) {
    crate::board_discussions::post_committed(root, entry);
    crate::board_discussion_sync::local_post_committed(root, entry);
}

// --- Free-function shims (same signatures as `gwt_core::coordination`) -------

/// Append a Board entry through the active provider.
pub fn post_entry(worktree_root: &Path, entry: BoardEntry) -> Result<CoordinationSnapshot> {
    let result = provider_for(worktree_root).post_entry(worktree_root, entry.clone());
    if result.is_ok() {
        local_post_committed(worktree_root, &entry);
    }
    after_local_operation(worktree_root, result)
}

/// Append a Board entry while distinguishing a committed post from a failed
/// snapshot refresh.
pub fn post_entry_outcome(worktree_root: &Path, entry: BoardEntry) -> Result<BoardPostOutcome> {
    let result = provider_for(worktree_root).post_entry_outcome(worktree_root, entry.clone());
    if result.is_ok() {
        local_post_committed(worktree_root, &entry);
    }
    after_local_operation(worktree_root, result)
}

/// Append a Board entry under a caller-supplied deterministic identity
/// (SPEC-1974 FR-064 / FR-069).
///
/// Routed through the repo's resolved provider like every other Board write, so
/// a project pointed at a provider that cannot preserve the identity gets a
/// refusal here rather than a silent local append.
pub fn post_entry_deterministic(
    worktree_root: &Path,
    entry: BoardEntry,
) -> Result<BoardDeterministicOutcome> {
    let result = provider_for(worktree_root).post_entry_deterministic(worktree_root, entry.clone());
    if matches!(&result, Ok(BoardDeterministicOutcome::Appended(_))) {
        local_post_committed(worktree_root, &entry);
    }
    after_local_operation(worktree_root, result)
}

/// Whether this repo's resolved Board provider can preserve a caller-supplied
/// deterministic entry id (SPEC-1974 FR-069). Callers holding a durable intent
/// check this before attempting delivery.
pub fn supports_deterministic_identity(worktree_root: &Path) -> bool {
    provider_for(worktree_root).supports_deterministic_identity()
}

/// Load the hot projection snapshot through the active provider.
pub fn load_snapshot(worktree_root: &Path) -> Result<CoordinationSnapshot> {
    after_local_operation(
        worktree_root,
        provider_for(worktree_root).load_snapshot(worktree_root),
    )
}

/// Load the snapshot filtered to an audience scope.
pub fn load_snapshot_for_scope(
    worktree_root: &Path,
    scope: &BoardAudienceScope,
) -> Result<CoordinationSnapshot> {
    after_local_operation(
        worktree_root,
        provider_for(worktree_root).load_snapshot_for_scope(worktree_root, scope),
    )
}

/// Refresh a scoped Board view through the active provider (Issue #4406).
pub fn refresh_scoped_board_view(
    worktree_root: &Path,
    scope: &BoardAudienceScope,
    previous: Option<gwt_core::coordination::ScopedBoardView>,
) -> Result<(
    gwt_core::coordination::ScopedBoardView,
    gwt_core::coordination::ScopedBoardRefresh,
)> {
    after_local_operation(
        worktree_root,
        provider_for(worktree_root).refresh_scoped_board_view(worktree_root, scope, previous),
    )
}

/// Load entries updated strictly after `since`.
pub fn load_entries_since(worktree_root: &Path, since: UtcTimestamp) -> Result<Vec<BoardEntry>> {
    after_local_operation(
        worktree_root,
        provider_for(worktree_root).load_entries_since(worktree_root, since),
    )
}

/// Load entries updated strictly after `since`, filtered to a scope.
pub fn load_entries_since_for_scope(
    worktree_root: &Path,
    since: UtcTimestamp,
    scope: &BoardAudienceScope,
) -> Result<Vec<BoardEntry>> {
    after_local_operation(
        worktree_root,
        provider_for(worktree_root).load_entries_since_for_scope(worktree_root, since, scope),
    )
}

/// Whether `author` posted a message of `kind` within `within`.
pub fn has_recent_post_by(
    worktree_root: &Path,
    author: &str,
    kind: &BoardEntryKind,
    within: time::Duration,
) -> Result<bool> {
    provider_for(worktree_root).has_recent_post_by(worktree_root, author, kind, within)
}

/// Load the prompt diff and own-status redundancy decision through one
/// provider instance and one underlying history materialization.
pub fn load_prompt_reminder_for_repo_hash(
    worktree_root: &Path,
    repo_hash: Option<&str>,
    request: PromptBoardReadRequest<'_>,
) -> Result<PromptBoardRead> {
    crate::cli::hook::diagnostics::record_prompt_board_read();
    #[cfg(test)]
    if let Some(result) = test_provider_override::load_prompt_reminder_for_repo_hash(
        worktree_root,
        repo_hash,
        &request,
    ) {
        return result;
    }
    after_local_operation(
        worktree_root,
        provider_for(worktree_root).load_prompt_reminder_for_repo_hash(
            worktree_root,
            repo_hash,
            request,
        ),
    )
}

/// Whether this post reaches the Sessions it names even while they rest: a
/// decision that binds them, or words of the user.
pub fn wakes_mentioned_sessions(entry: &BoardEntry) -> bool {
    entry.kind == BoardEntryKind::Decision || entry.author_kind == AuthorKind::User
}

/// Whether an entry with `entry_id` exists.
pub fn board_entry_exists(worktree_root: &Path, entry_id: &str) -> Result<bool> {
    provider_for(worktree_root).board_entry_exists(worktree_root, entry_id)
}

/// Load a page of older entries before `before_entry_id`.
pub fn load_entries_before(
    worktree_root: &Path,
    before_entry_id: Option<&str>,
    limit: usize,
) -> Result<BoardHistoryPage> {
    after_local_operation(
        worktree_root,
        provider_for(worktree_root).load_entries_before(worktree_root, before_entry_id, limit),
    )
}

/// Load a page of older entries before `before_entry_id`, filtered to a scope.
pub fn load_entries_before_for_scope(
    worktree_root: &Path,
    before_entry_id: Option<&str>,
    limit: usize,
    scope: &BoardAudienceScope,
) -> Result<BoardHistoryPage> {
    after_local_operation(
        worktree_root,
        provider_for(worktree_root).load_entries_before_for_scope(
            worktree_root,
            before_entry_id,
            limit,
            scope,
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board_remote::{
        http::ReqwestHttpClient, slack::SlackProvider, teams::TeamsProvider,
    };
    use gwt_core::coordination::{AuthorKind, BoardExactAppendError, BoardRecoveryCapability};
    use std::collections::BTreeMap;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    struct CountingHttp(Arc<AtomicUsize>);

    impl crate::board_remote::slack::HttpClient for CountingHttp {
        fn get(
            &self,
            _: &str,
            _: &str,
            _: &[(&str, &str)],
        ) -> std::result::Result<crate::board_remote::slack::HttpResponse, String> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err("unexpected HTTP GET".to_string())
        }

        fn post_form(
            &self,
            _: &str,
            _: &str,
            _: &[(&str, &str)],
        ) -> std::result::Result<crate::board_remote::slack::HttpResponse, String> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err("unexpected HTTP POST".to_string())
        }

        fn post_json(
            &self,
            _: &str,
            _: &str,
            _: &str,
        ) -> std::result::Result<crate::board_remote::slack::HttpResponse, String> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err("unexpected HTTP POST".to_string())
        }

        fn patch_json(
            &self,
            _: &str,
            _: &str,
            _: &str,
        ) -> std::result::Result<crate::board_remote::slack::HttpResponse, String> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err("unexpected HTTP PATCH".to_string())
        }
    }

    fn recovery_probe_entry() -> BoardEntry {
        BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Status,
            "recovery probe",
            None,
            None,
            Vec::new(),
            Vec::new(),
        )
    }

    #[test]
    fn slack_and_teams_recovery_api_is_unsupported_before_http_or_local_mutation() {
        let slack_http_calls = Arc::new(AtomicUsize::new(0));
        let teams_http_calls = Arc::new(AtomicUsize::new(0));
        for (provider_name, http_calls, provider) in [
            (
                "slack",
                slack_http_calls.clone(),
                Box::new(SlackProvider::new(
                    "token",
                    "channel",
                    BTreeMap::new(),
                    Box::new(CountingHttp(slack_http_calls)),
                    60,
                )) as Box<dyn BoardProvider>,
            ),
            (
                "teams",
                teams_http_calls.clone(),
                Box::new(TeamsProvider::new(
                    "token",
                    "team/channel",
                    BTreeMap::new(),
                    Box::new(CountingHttp(teams_http_calls)),
                    60,
                )) as Box<dyn BoardProvider>,
            ),
        ] {
            let temp = tempfile::tempdir().expect("tempdir");
            assert_eq!(
                provider.recovery_capability(),
                BoardRecoveryCapability::Unsupported
            );
            assert!(matches!(
                provider.post_recovery_entry_exact(temp.path(), recovery_probe_entry()),
                Err(BoardExactAppendError::Unsupported)
            ));
            assert!(
                !gwt_core::coordination::coordination_events_path(temp.path()).exists(),
                "unsupported remote recovery must not fall back to Local Board"
            );
            assert!(
                !gwt_core::paths::gwt_board_remote_roots_path(temp.path()).exists(),
                "unsupported remote recovery must not create thread-root mappings"
            );
            assert_eq!(
                http_calls.load(Ordering::SeqCst),
                0,
                "unsupported {provider_name} recovery must perform zero HTTP calls"
            );
        }
    }

    /// board-remote-discussion-sync FR-018, AC-017: whoever had chosen Slack or
    /// Teams keeps a working Board and the file they wrote.
    #[test]
    fn a_saved_slack_or_teams_choice_keeps_the_board_working() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        for provider in ["slack", "teams"] {
            for project_choice in [false, true] {
                let repo = tempfile::tempdir().unwrap();
                let file = if project_choice {
                    gwt_repo_local_work_dir(repo.path()).join(gwt_config::PROJECT_BOARD_FILE)
                } else {
                    Settings::global_config_path().unwrap()
                };
                let saved = if project_choice {
                    format!("provider = \"{provider}\"\nchannel = \"C-A\"\n")
                } else {
                    format!("[board]\nprovider = \"{provider}\"\n")
                };
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(&file, &saved).unwrap();

                post_entry(repo.path(), recovery_probe_entry()).unwrap();
                assert_eq!(load_snapshot(repo.path()).unwrap().board.entries.len(), 1);
                assert!(supports_deterministic_identity(repo.path()));
                let routing = routing_for(repo.path());
                assert_eq!(routing.provider, "local");
                assert_eq!(routing.unused_provider, Some(provider));
                assert_eq!(std::fs::read_to_string(&file).unwrap(), saved);
                std::fs::remove_file(&file).unwrap();
            }
        }
        let repo = tempfile::tempdir().unwrap();
        assert_eq!(routing_for(repo.path()).unused_provider, None);
    }

    /// Reading a broken file as empty is right for routing. Writing that back
    /// would erase the settings the file still holds.
    #[test]
    fn update_project_board_config_leaves_an_unreadable_file_alone() {
        let dir = tempfile::tempdir().expect("tempdir");
        let work_dir = gwt_repo_local_work_dir(dir.path());
        std::fs::create_dir_all(&work_dir).expect("work dir");
        let path = work_dir.join(gwt_config::PROJECT_BOARD_FILE);
        let broken = "provider = slack\n\n[github_discussion]\nowner = \"o\"\nrepo = \"r\"\n";
        std::fs::write(&path, broken).expect("board.toml");

        for provider in [None, Some(BoardProviderKind::Slack)] {
            let error = update_project_board_config(dir.path(), Some(provider), None, None)
                .expect_err("the file cannot be read");
            assert!(error.to_string().contains("board.toml"), "{error}");
        }

        assert_eq!(std::fs::read_to_string(&path).expect("kept"), broken);
    }

    #[test]
    fn update_project_board_config_clear_inherits_global() {
        // Setting then clearing the provider returns to global inheritance.
        let dir = tempfile::tempdir().unwrap();
        update_project_board_config(
            dir.path(),
            Some(Some(BoardProviderKind::Slack)),
            Some(Some("C".into())),
            None,
        )
        .unwrap();
        let routing = update_project_board_config(
            dir.path(),
            Some(None), // clear provider → inherit global
            Some(None), // clear channel
            None,
        )
        .unwrap();
        assert_eq!(routing.provider_source, "global");
        assert_eq!(routing.provider, "local");
    }

    // --- Deterministic identity routing (SPEC-1974 FR-064 / FR-069) ---------

    fn identified_entry(id: &str) -> BoardEntry {
        let mut entry = BoardEntry::new(
            gwt_core::coordination::AuthorKind::Agent,
            "Claude Code",
            BoardEntryKind::Status,
            "recovery intent body",
            None,
            None,
            Vec::new(),
            Vec::new(),
        );
        entry.id = id.to_string();
        entry
    }

    #[test]
    fn a_local_repo_routes_a_deterministic_append_and_stays_idempotent() {
        // FR-064 through the routing shim: the repo resolves to local, which
        // preserves the caller's id, so the replay is a no-op.
        let dir = tempfile::tempdir().unwrap();
        assert!(supports_deterministic_identity(dir.path()));

        post_entry_deterministic(dir.path(), identified_entry("intent-1")).unwrap();
        let replay = post_entry_deterministic(dir.path(), identified_entry("intent-1")).unwrap();

        assert!(matches!(
            replay,
            BoardDeterministicOutcome::AlreadyMaterialized { .. }
        ));
        assert_eq!(load_snapshot(dir.path()).unwrap().board.entries.len(), 1);
    }

    #[test]
    fn a_remote_provider_fails_closed_instead_of_appending_locally() {
        // FR-069: Slack cannot preserve a caller-supplied id yet (SPEC #2963
        // owns that contract), so the append is refused. The refusal must not
        // leave a local post behind — that would acknowledge a delivery the
        // remote Board never received.
        let dir = tempfile::tempdir().unwrap();
        let slack = SlackProvider::new(
            "xoxb-test".to_string(),
            "C-TEST".to_string(),
            BTreeMap::new(),
            Box::new(ReqwestHttpClient::new()),
            60,
        );

        assert!(!slack.supports_deterministic_identity());
        assert!(slack
            .post_entry_deterministic(dir.path(), identified_entry("intent-2"))
            .is_err());
        assert!(
            LocalProvider
                .load_snapshot(dir.path())
                .unwrap()
                .board
                .entries
                .is_empty(),
            "a refused remote append must not fall back to the local Board"
        );
    }
}
