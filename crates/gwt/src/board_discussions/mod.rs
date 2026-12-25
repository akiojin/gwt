//! The canonical Board on the project's GitHub Discussions
//! (board-remote-discussion-sync).
//!
//! The Board everyone reads stays local: posts are appended to the event log
//! as before, copied to an [`outbox`], and confirmed on GitHub by one short
//! round at a time ([`engine`]). Posts of other machines arrive the same way
//! and are appended to the same log, so no reader ever waits for GitHub.
//!
//! Off unless `[board.discussions] enabled = true`. While it is off nothing is
//! filed, so turning it on never publishes a post written before that.

mod engine;
mod outbox;
mod state;
mod wire;

#[cfg(test)]
mod tests;

use std::{
    fs::OpenOptions,
    path::{Path, PathBuf},
};

use fs2::FileExt;
use gwt_config::{BoardProviderKind, ProjectBoardConfig, Settings};
use gwt_core::{
    coordination::{self, BoardEntry},
    timestamp::UtcTimestamp,
};
use gwt_github::{
    client::http::{
        BoardProbe, BoardReplies, BoardTopicDelta, CreatedDiscussion, HttpIssueClient,
        HttpTransport, ReqwestTransport,
    },
    ApiError,
};
use serde::{Deserialize, Serialize};

use engine::{Engine, Remote, Round};
use outbox::{Outbox, OutboxState};
use state::{Store, SyncState};

/// How often a project is looked at (FR-021): once a minute while posts move,
/// every five minutes once nothing moved for a while. A look in which nothing
/// moved is one GraphQL query, plus one while a topic was active lately, so an
/// idle project costs at most 24 of the 5,000 points an hour.
const ACTIVE_SECONDS: i64 = 60;
const IDLE_SECONDS: i64 = 300;
const ACTIVE_FOR_SECONDS: i64 = 15 * 60;
/// A new post does not wait for the next look, and rounds with work left
/// follow each other, but never closer than this.
const MIN_GAP_SECONDS: i64 = 10;
/// Causes that only a person can fix are looked at again this seldom.
const BLOCKED_SECONDS: i64 = 15 * 60;
const ROUND_SECONDS: u64 = 60;

/// Why posts are not reaching GitHub. The screen turns the code into the
/// sentence and the way to fix it (AC-003).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// GitHub did not answer; retried by itself.
    Offline,
    /// The GitHub sign-in is missing or expired.
    SignedOut,
    /// The hourly allowance is used up or kept for launches; `retry_at` says
    /// when sending goes on.
    RateLimited,
    /// The signed-in account cannot write to the repository.
    NoPermission,
    /// Discussions are turned off in the repository's settings.
    DiscussionsDisabled,
    /// The configured category does not exist; `detail` names it.
    CategoryMissing,
    /// The project has no GitHub repository, so its Board stays local.
    NoRepository,
    /// The Board is still served by Slack or Teams.
    OtherProvider,
    /// GitHub answered something unexpected; retried by itself.
    RemoteError,
    /// This machine could not store the Board.
    LocalError,
}

impl Reason {
    fn as_str(self) -> &'static str {
        match self {
            Self::Offline => "offline",
            Self::SignedOut => "signed_out",
            Self::RateLimited => "rate_limited",
            Self::NoPermission => "no_permission",
            Self::DiscussionsDisabled => "discussions_disabled",
            Self::CategoryMissing => "category_missing",
            Self::NoRepository => "no_repository",
            Self::OtherProvider => "other_provider",
            Self::RemoteError => "remote_error",
            Self::LocalError => "local_error",
        }
    }

    fn retries_by_itself(self) -> bool {
        matches!(self, Self::Offline | Self::RemoteError | Self::LocalError)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    pub reason: Reason,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    retry_after: Option<u64>,
    /// Failed rounds in a row, for the growing pause between them.
    #[serde(default)]
    repeated: u32,
}

impl Failure {
    fn of(reason: Reason) -> Self {
        Self {
            reason,
            detail: None,
            retry_after: None,
            repeated: 0,
        }
    }

    fn new(reason: Reason, detail: impl ToString) -> Self {
        Self {
            detail: Some(detail.to_string()),
            ..Self::of(reason)
        }
    }

    fn pause_seconds(&self) -> i64 {
        match (self.reason, self.retry_after) {
            (Reason::RateLimited, Some(after)) => i64::try_from(after)
                .unwrap_or(BLOCKED_SECONDS)
                .clamp(ACTIVE_SECONDS, 3600),
            (reason, _) if reason.retries_by_itself() => {
                (ACTIVE_SECONDS << self.repeated.min(4)).min(BLOCKED_SECONDS)
            }
            _ => BLOCKED_SECONDS,
        }
    }
}

impl From<ApiError> for Failure {
    fn from(error: ApiError) -> Self {
        let reason = match &error {
            ApiError::RateLimited { retry_after } => {
                return Self {
                    retry_after: *retry_after,
                    ..Self::of(Reason::RateLimited)
                }
            }
            ApiError::Unauthorized => Reason::SignedOut,
            ApiError::PermissionDenied { .. } => Reason::NoPermission,
            ApiError::Network(_) | ApiError::Timeout { .. } => Reason::Offline,
            _ => Reason::RemoteError,
        };
        Self::new(reason, error)
    }
}

impl From<std::io::Error> for Failure {
    fn from(error: std::io::Error) -> Self {
        Self::new(Reason::LocalError, error)
    }
}

/// A post that is not on GitHub yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WaitingPost {
    pub entry_id: String,
    pub state: OutboxState,
    /// `too_long`, or the [`Reason`] of the last refusal.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// What a Board screen shows about its GitHub side.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BoardSharing {
    /// `owner/name` of the repository whose Discussions hold this Board.
    pub repository: Option<String>,
    pub url: Option<String>,
    /// `PUBLIC`, `PRIVATE` or `INTERNAL`; absent until GitHub was asked.
    pub visibility: Option<String>,
    pub problem: Option<Failure>,
    pub retry_at: Option<UtcTimestamp>,
    pub last_checked: Option<UtcTimestamp>,
    pub waiting: Vec<WaitingPost>,
}

/// Result of `board.sync`.
#[derive(Debug, Serialize)]
pub struct SyncReport {
    /// `synced`, `more`, `blocked`, `waiting` (not due yet) or `busy`.
    pub status: &'static str,
    pub received: usize,
    pub sent: usize,
    #[serde(flatten)]
    pub sharing: BoardSharing,
    /// The Board or what waits changed, so open screens should reload.
    #[serde(skip)]
    pub changed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    owner: String,
    repo: String,
    category: String,
}

/// `None` while the switch is off.
fn target(root: &Path) -> Option<Result<Target, Reason>> {
    let settings = Settings::load().ok()?;
    if !settings.board.discussions.enabled {
        return None;
    }
    let project =
        ProjectBoardConfig::load_from_work_dir(&gwt_core::paths::gwt_repo_local_work_dir(root));
    if project.provider.unwrap_or(settings.board.provider) != BoardProviderKind::Local {
        return Some(Err(Reason::OtherProvider));
    }
    let repository = gwt_core::repo_hash::repository_local_origin(root)
        .and_then(|origin| crate::issue_monitor_worker::parse_github_remote_url(&origin));
    Some(match repository {
        Some((owner, repo)) => Ok(Target {
            owner,
            repo,
            category: settings.board.discussions.category,
        }),
        None => Err(Reason::NoRepository),
    })
}

/// Whether this project's Board is meant to live on GitHub Discussions.
pub fn is_enabled(root: &Path) -> bool {
    target(root).is_some()
}

fn base_dir(root: &Path) -> PathBuf {
    coordination::coordination_dir(root).join("discussions")
}

fn store_for(root: &Path, target: &Target) -> Store {
    // Positions and comment ids mean nothing in another repository.
    let name = format!("{}__{}", target.owner, target.repo).to_ascii_lowercase();
    Store::at(base_dir(root).join(name))
}

/// Copy a post this machine just wrote to the outbox. A failure is reported
/// and never reaches the author: the local post already succeeded.
pub(crate) fn post_committed(root: &Path, entry: &BoardEntry) {
    if !matches!(target(root), Some(Ok(_))) {
        return;
    }
    if let Err(error) = Outbox::at(outbox::directory(root)).file_post(entry) {
        tracing::warn!(%error, entry_id = %entry.id, "cannot queue a Board post for GitHub");
    }
}

/// Current sharing state for a screen, from local files only. `None` while the
/// switch is off.
pub fn sharing(root: &Path) -> Option<BoardSharing> {
    Some(sharing_of(root, &target(root)?))
}

fn sharing_of(root: &Path, target: &Result<Target, Reason>) -> BoardSharing {
    let mut sharing = BoardSharing {
        repository: None,
        url: None,
        visibility: None,
        problem: None,
        retry_at: None,
        last_checked: None,
        waiting: Outbox::at(outbox::directory(root))
            .load()
            .into_iter()
            .map(|item| WaitingPost {
                entry_id: item.entry.id,
                state: item.state,
                error: item.error,
            })
            .collect(),
    };
    match target {
        Err(reason) => sharing.problem = Some(Failure::of(*reason)),
        Ok(target) => {
            let state = store_for(root, target).state();
            let repository = format!("{}/{}", target.owner, target.repo);
            sharing.url = Some(format!("https://github.com/{repository}/discussions"));
            sharing.repository = Some(repository);
            sharing.visibility = state.visibility;
            sharing.retry_at = state.next_attempt.filter(|_| state.failure.is_some());
            sharing.problem = state.failure;
            sharing.last_checked = state.last_checked;
        }
    }
    sharing
}

/// Whether a round may start now.
fn is_due(root: &Path, state: &SyncState, now: UtcTimestamp) -> bool {
    if state.next_attempt.is_none_or(|at| now >= at) {
        return true;
    }
    // A post filed since the last round goes out without waiting for the next
    // look, unless that round failed.
    state.failure.is_none()
        && state.last_attempt.is_some_and(|last| {
            now >= last + time::Duration::seconds(MIN_GAP_SECONDS)
                && outbox::last_filed(root).is_some_and(|filed| filed > last)
        })
        && !Outbox::at(outbox::directory(root)).is_empty()
}

/// Run one round if one is due. `retry` also takes up posts that were given up
/// and skips the pause after a failure, except a rate limit.
pub fn sync_now(root: &Path, retry: bool) -> Option<SyncReport> {
    let target = target(root)?;
    // Whoever asked for the round, gwt itself reads and files it
    // (github-identity-separation FR-007, FR-027).
    crate::github_apps::identity::act_as_gwtd();
    let category = match &target {
        Ok(target) => target,
        Err(_) => {
            return Some(SyncReport {
                status: "blocked",
                received: 0,
                sent: 0,
                sharing: sharing_of(root, &target),
                changed: false,
            })
        }
    };
    let connect = || {
        if let Some(reason) = gwt_core::github_budget::throttle_reason(
            &gwt_core::github_budget::BudgetLedger::global().snapshot(UtcTimestamp::now()),
            gwt_core::github_quota::GitHubQuota::GraphQl,
            &gwt_core::github_budget::ThrottlePolicy::current(),
            UtcTimestamp::now(),
        ) {
            // Launches and merges need the rest of the allowance more.
            return Err(Failure::new(Reason::RateLimited, reason));
        }
        let timeout = std::time::Duration::from_secs(30);
        HttpIssueClient::from_gh_auth_with_deadline(
            &category.owner,
            &category.repo,
            &gwt_github::client::ResolutionDeadline::new(
                std::time::Duration::from_secs(5),
                timeout,
            ),
        )
        .map(|own| Voices {
            own,
            speaker: |session: Option<&str>| {
                let Some(voice) = crate::github_apps::identity::speaker(root, session)? else {
                    return Ok(None);
                };
                let transport = ReqwestTransport::new().map_err(|error| error.to_string())?;
                let client = HttpIssueClient::with_transport(
                    transport,
                    voice.token,
                    &category.owner,
                    &category.repo,
                )
                .with_budget(voice.budget, gwt_core::github_quota::global());
                Ok(Some(client))
            },
        })
        .map_err(Failure::from)
    };
    Some(sync_with(root, category, retry, connect))
}

/// gwt reads and files as itself, and each post goes out under the name of the
/// agent that wrote it (github-identity-separation FR-007).
struct Voices<R, F> {
    own: R,
    /// The client of a session's agent, `None` when the project has one login
    /// for all, or why the agent cannot write.
    speaker: F,
}

impl<T: HttpTransport, F> Remote for Voices<HttpIssueClient<T>, F>
where
    F: Fn(Option<&str>) -> Result<Option<HttpIssueClient<T>>, String>,
{
    fn probe(&self, after: Option<&str>) -> Result<BoardProbe, ApiError> {
        self.own.probe(after)
    }
    fn topic_delta(
        &self,
        number: u64,
        after: Option<&str>,
        before: Option<&str>,
    ) -> Result<Option<BoardTopicDelta>, ApiError> {
        self.own.topic_delta(number, after, before)
    }
    fn replies(&self, thread: &str, after: Option<&str>) -> Result<BoardReplies, ApiError> {
        self.own.replies(thread, after)
    }
    fn category(&self, category: &str) -> Result<Option<String>, ApiError> {
        self.own.category(category)
    }
    fn create_topic(
        &self,
        repository_id: &str,
        category_id: &str,
        title: &str,
        body: &str,
    ) -> Result<CreatedDiscussion, ApiError> {
        self.own
            .create_topic(repository_id, category_id, title, body)
    }
    fn can_speak(&self, speaker: Option<&str>) -> bool {
        match (self.speaker)(speaker) {
            Ok(_) => true,
            Err(reason) => {
                tracing::warn!(%reason, "a Board post waits for its agent's GitHub App");
                false
            }
        }
    }
    fn comment(
        &self,
        speaker: Option<&str>,
        topic: &str,
        reply_to: Option<&str>,
        body: &str,
    ) -> Result<String, ApiError> {
        let voice =
            (self.speaker)(speaker).map_err(|message| ApiError::PermissionDenied { message })?;
        voice
            .as_ref()
            .unwrap_or(&self.own)
            .comment(speaker, topic, reply_to, body)
    }
}

/// The right to run a round, held by one process at a time.
struct Turn(std::fs::File);

impl Turn {
    /// `None` while another process holds it.
    fn take(root: &Path) -> std::io::Result<Option<Self>> {
        std::fs::create_dir_all(base_dir(root))?;
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(base_dir(root).join("sync.lock"))?;
        Ok(file.try_lock_exclusive().is_ok().then(|| Self(file)))
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        // Closing alone is not enough: a child that is just being started
        // holds a copy of the descriptor, and the lock with it.
        let _ = FileExt::unlock(&self.0);
    }
}

fn sync_with<R: Remote>(
    root: &Path,
    target: &Target,
    retry: bool,
    connect: impl FnOnce() -> Result<R, Failure>,
) -> SyncReport {
    let store = store_for(root, target);
    let outbox = Outbox::at(outbox::directory(root));
    let report = |status, round: Round, changed| SyncReport {
        status,
        received: round.received,
        sent: round.sent,
        sharing: sharing_of(root, &Ok(target.clone())),
        changed,
    };
    // The only place that reads or writes Discussions holds this lock (FR-019).
    let _turn = match Turn::take(root) {
        Ok(Some(turn)) => turn,
        Ok(None) => return report("busy", Round::default(), false),
        Err(error) => {
            let mut report = report("blocked", Round::default(), false);
            report.sharing.problem = Some(error.into());
            return report;
        }
    };
    let mut state = store.state();
    let before = (state.failure.clone(), state.visibility.clone());
    let now = UtcTimestamp::now();
    let limited = state
        .failure
        .as_ref()
        .is_some_and(|failure| failure.reason == Reason::RateLimited);
    if !(is_due(root, &state, now) || (retry && !limited)) {
        return report("waiting", Round::default(), false);
    }
    let failures = state.failure.as_ref().map_or(0, |failure| failure.repeated);
    let result = (|| {
        if retry {
            outbox.retry_failed()?;
        }
        // Reserve the round first, so a crash is followed by a pause.
        state.next_attempt = Some(now + time::Duration::seconds(ACTIVE_SECONDS));
        store.save_state(&state)?;
        let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
            gwt_core::operation_deadline::now() + std::time::Duration::from_secs(ROUND_SECONDS),
        );
        let remote = connect()?;
        Engine {
            root,
            store: &store,
            outbox: &outbox,
            remote: &remote,
            category: &target.category,
            issue_title: &|number| {
                crate::project_runtime::installation::issue_title_from_cache(root, number)
            },
        }
        .round(&mut state, now)
    })();
    let ended = UtcTimestamp::now();
    state.last_attempt = Some(ended);
    let (status, round, pause) = match result {
        Ok(round) => {
            state.failure = None;
            state.last_checked = Some(ended);
            let active = state
                .last_change
                .is_some_and(|at| ended - at < time::Duration::seconds(ACTIVE_FOR_SECONDS));
            match (round.more, active) {
                (true, _) => ("more", round, MIN_GAP_SECONDS),
                (false, true) => ("synced", round, ACTIVE_SECONDS),
                (false, false) => ("synced", round, IDLE_SECONDS),
            }
        }
        Err(mut failure) => {
            failure.repeated = failures + 1;
            let pause = failure.pause_seconds();
            tracing::debug!(reason = failure.reason.as_str(), detail = ?failure.detail, "Board sync round failed");
            state.failure = Some(failure);
            ("blocked", Round::default(), pause)
        }
    };
    state.next_attempt = Some(ended + time::Duration::seconds(pause));
    if let Err(error) = store.save_state(&state) {
        tracing::warn!(%error, "cannot save the Board sync state");
    }
    let changed = round.received + round.sent > 0
        || before.0.map(|failure| failure.reason)
            != state.failure.as_ref().map(|failure| failure.reason)
        || before.1 != state.visibility;
    report(status, round, changed)
}

/// Start a round in a separate short-lived process when one is due. Cheap
/// enough for every Board operation: with the switch off it reads one setting.
/// Returns whether the switch is on.
#[cfg(not(test))]
pub(crate) fn schedule(root: &Path) -> bool {
    match target(root) {
        None => false,
        Some(Err(_)) => true,
        Some(Ok(target)) => {
            if is_due(root, &store_for(root, &target).state(), UtcTimestamp::now()) {
                crate::board_discussion_sync::spawn_sync(root, false);
            }
            true
        }
    }
}

#[cfg(test)]
pub(crate) fn schedule(root: &Path) -> bool {
    is_enabled(root)
}

/// Send again what was given up on, from a `gwtd` that can write as each agent.
pub fn retry_in_gwtd(root: &Path) {
    crate::board_discussion_sync::spawn_sync(root, true);
}

/// Periodic trigger for projects that are open but quiet, so that waiting
/// posts leave after an outage and posts of other machines arrive.
pub fn tick(roots: &[PathBuf]) {
    for root in roots {
        if !schedule(root) {
            // The switch is per machine: off for one project is off for all.
            return;
        }
    }
}
