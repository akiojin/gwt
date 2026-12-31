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
use gwt_config::Settings;
use gwt_core::{
    coordination::{self, BoardEntry},
    timestamp::UtcTimestamp,
};
use gwt_github::{client::http::HttpIssueClient, ApiError};
use serde::{Deserialize, Serialize};

use crate::direct_talk::store::{self as direct_talk, Whose};
use engine::{Engine, Remote, Round};
use outbox::{Outbox, OutboxState};
use state::{Ledger, Store, SyncState};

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
/// GitHub's word for a repository everybody on the internet can read.
const PUBLIC: &str = "PUBLIC";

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
    /// GitHub answered something unexpected; retried by itself.
    RemoteError,
    /// This machine could not store the Board.
    LocalError,
    /// The repository was not public when posts were last sent, and is now.
    /// Nothing moves until the person agrees (FR-036).
    BecamePublic,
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
            Self::RemoteError => "remote_error",
            Self::LocalError => "local_error",
            Self::BecamePublic => "became_public",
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitingPost {
    pub entry_id: String,
    pub state: OutboxState,
    /// `too_long`, `other_repository`, or the [`Reason`] of the last refusal.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// [`WaitingPost::error`] of a post written for another repository.
const OTHER_REPOSITORY: &str = "other_repository";

impl WaitingPost {
    fn is_elsewhere(&self) -> bool {
        self.error.as_deref() == Some(OTHER_REPOSITORY)
    }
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

/// The switch of [`BoardSharing`] and what it does to one project.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardSharingSettings {
    pub enabled: bool,
    pub category: String,
    /// The project's repository, also while the switch is off: it is where the
    /// posts would go.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// `PUBLIC`, `PRIVATE` or `INTERNAL`; absent until GitHub was asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visibility: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<Reason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_at: Option<UtcTimestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_checked: Option<UtcTimestamp>,
    /// Posts that are on their way, and those GitHub refused for good.
    pub unsent: usize,
    pub refused: usize,
    /// Posts written for another repository than today's. They stay here.
    #[serde(default)]
    pub elsewhere: usize,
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

impl Target {
    /// GitHub reads owner and name without regard to case.
    fn repository(&self) -> String {
        format!("{}/{}", self.owner, self.repo).to_ascii_lowercase()
    }
}

/// `None` while the switch is off.
fn target(root: &Path) -> Option<Result<Target, Reason>> {
    let settings = Settings::load().ok()?.board.discussions;
    settings
        .enabled
        .then(|| destination(root, settings.category))
}

/// Where this project's Board goes, or would go, whatever the switch says.
fn destination(root: &Path, category: String) -> Result<Target, Reason> {
    gwt_core::repo_hash::repository_local_origin(root)
        .and_then(|origin| crate::scheduler_worker::parse_github_remote_url(&origin))
        .map(|(owner, repo)| Target {
            owner,
            repo,
            category,
        })
        .ok_or(Reason::NoRepository)
}

/// Whether this project's Board is meant to live on GitHub Discussions.
pub fn is_enabled(root: &Path) -> bool {
    target(root).is_some()
}

fn base_dir(root: &Path) -> PathBuf {
    coordination::coordination_dir(root).join("discussions")
}

fn outbox_for(root: &Path, target: &Target) -> Outbox {
    Outbox::at(outbox::directory(root)).bound_for(target.repository())
}

fn store_for(root: &Path, target: &Target) -> Store {
    Store::at(store_dir(root, target))
}

/// Positions and comment ids mean nothing in another repository.
fn store_dir(root: &Path, target: &Target) -> PathBuf {
    base_dir(root).join(target.repository().replace('/', "__"))
}

/// Copy a post this machine just wrote to the outbox. A failure is reported
/// and never reaches the author: the local post already succeeded.
pub(crate) fn post_committed(root: &Path, entry: &BoardEntry) {
    let Some(Ok(target)) = target(root) else {
        return;
    };
    if let Err(error) = outbox_for(root, &target).file_post(entry) {
        tracing::warn!(%error, entry_id = %entry.id, "cannot queue a Board post for GitHub");
    }
}

/// Put a post into the outbox, for one that is of no use before GitHub has it.
pub(crate) fn queue(root: &Path, entry: &BoardEntry) -> std::io::Result<()> {
    let target = target(root)
        .and_then(Result::ok)
        .ok_or_else(|| std::io::Error::other("the Board is not shared on GitHub now"))?;
    outbox_for(root, &target)
        .file_post(entry)?
        .then_some(())
        .ok_or_else(|| std::io::Error::other("the post would not go to GitHub"))
}

/// Current sharing state for a screen, from local files only. `None` while the
/// switch is off.
pub fn sharing(root: &Path) -> Option<BoardSharing> {
    Some(sharing_of(root, &target(root)?))
}

/// GitHub's id of the repository whose Discussions hold this Board. `None`
/// until GitHub was asked, and while the switch is off.
pub(crate) fn repository_id(root: &Path) -> Option<String> {
    store_for(root, &target(root)?.ok()?).state().repository_id
}

/// The ones of `entries` that GitHub does not hold yet (FR-013). Nothing while
/// the switch is off.
pub fn unsent(root: &Path, entries: &[BoardEntry]) -> Vec<WaitingPost> {
    let mut waiting = sharing(root).map_or_else(Vec::new, |sharing| sharing.waiting);
    waiting.retain(|post| entries.iter().any(|entry| entry.id == post.entry_id));
    waiting
}

/// What Settings shows about the switch, on or off (FR-034). Local files only.
pub fn settings_view(root: &Path) -> BoardSharingSettings {
    let settings = Settings::load().unwrap_or_default().board.discussions;
    let sharing = sharing_of(root, &destination(root, settings.category.clone()));
    let count = |states: &[OutboxState]| {
        sharing
            .waiting
            .iter()
            .filter(|post| !post.is_elsewhere() && states.contains(&post.state))
            .count()
    };
    let problem = sharing.problem.as_ref().filter(|_| settings.enabled);
    BoardSharingSettings {
        enabled: settings.enabled,
        category: settings.category,
        unsent: count(&[OutboxState::Queued, OutboxState::Unconfirmed]),
        refused: count(&[OutboxState::Failed]),
        elsewhere: sharing
            .waiting
            .iter()
            .filter(|post| post.is_elsewhere())
            .count(),
        problem: problem.map(|failure| failure.reason),
        detail: problem.and_then(|failure| failure.detail.clone()),
        retry_at: sharing.retry_at.filter(|_| settings.enabled),
        repository: sharing.repository,
        url: sharing.url,
        visibility: sharing.visibility,
        last_checked: sharing.last_checked,
    }
}

fn sharing_of(root: &Path, target: &Result<Target, Reason>) -> BoardSharing {
    let current = target.as_ref().ok().map(Target::repository);
    let mut sharing = BoardSharing {
        repository: None,
        url: None,
        visibility: None,
        problem: None,
        retry_at: None,
        last_checked: None,
        waiting: Outbox::at(outbox::directory(root))
            .load_all()
            .into_iter()
            .map(|item| WaitingPost {
                entry_id: item.entry.id,
                state: item.state,
                error: if item.repository == current {
                    item.error
                } else {
                    Some(OTHER_REPOSITORY.to_string())
                },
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

/// What [`accounts`] says of a post nobody can be named for. A space keeps it
/// apart from every account.
const UNKNOWN_ACCOUNT: &str = "an unknown account";

/// The GitHub account behind a post. `None` only for a post that is known to
/// be of this machine. Read from what is on this machine, so it still holds
/// after the switch was turned off.
pub(crate) fn accounts(root: &Path) -> impl Fn(&str) -> Option<String> + '_ {
    let here = destination(root, String::new())
        .ok()
        .map(|target| (store_for(root, &target).ledger(), outbox_for(root, &target)));
    // Before the other records: nobody on GitHub can claim a post that came
    // over a direct connection.
    let direct = std::cell::OnceCell::new();
    move |entry_id| {
        let direct = direct.get_or_init(|| direct_talk::whose(root).ok());
        match direct.as_ref().and_then(|whose| whose(entry_id)) {
            Some(Whose::Theirs { account }) => return Some(account),
            Some(Whose::Mine { .. }) => return None,
            None => {}
        }
        match &here {
            Some((ledger, outbox)) => account_of(root, ledger, outbox, entry_id),
            None => account_of_unshared(root, entry_id),
        }
    }
}

fn account_of(root: &Path, ledger: &Ledger, outbox: &Outbox, entry_id: &str) -> Option<String> {
    match ledger.get(entry_id) {
        Some(shared) => shared.account.clone(),
        None if outbox.holds(entry_id) => None,
        None => account_of_unshared(root, entry_id),
    }
}

/// Neither sent nor taken in as far as this repository's records say. They are
/// others after `origin` changed, so only the post itself can tell.
fn account_of_unshared(root: &Path, entry_id: &str) -> Option<String> {
    let entry = coordination::load_board_entry(root, entry_id)
        .ok()
        .flatten();
    let written_here = entry.is_some_and(|entry| {
        // No session leaves its machine with a post.
        entry.origin_session_id.is_some()
            || (entry.person_question.is_none() && !wire::is_a_comment(&entry.id))
    });
    (!written_here).then(|| UNKNOWN_ACCOUNT.to_string())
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
    // (github-identity-separation FR-007).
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
        .map_err(Failure::from)
    };
    Some(sync_with(root, category, retry, connect))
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
    let outbox = outbox_for(root, target);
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
            was_private_elsewhere: &|| shared_privately_elsewhere(root, target),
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

/// The person agreed that the posts of this project go to a repository that
/// became public (FR-036). `repository` is the one the screen named; a project
/// that points somewhere else by now is asked again.
pub fn allow_public(root: &Path, repository: &str) -> Result<(), String> {
    let target = match target(root) {
        Some(Ok(target)) => target,
        _ => return Err("Sharing is off, or the project has no GitHub repository.".into()),
    };
    if !target.repository().eq_ignore_ascii_case(repository) {
        return Err(
            "The project points to another repository now. Check it and choose again.".into(),
        );
    }
    // A round saves its state when it ends, so it must not be under way.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let _turn = loop {
        match Turn::take(root) {
            Ok(Some(turn)) => break turn,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            Ok(None) => return Err("gwt is asking GitHub right now. Try again in a moment.".into()),
            Err(error) => return Err(format!("This was not saved: {error}")),
        }
    };
    let store = store_for(root, &target);
    let mut state = store.state();
    state.became_public = false;
    if state
        .failure
        .as_ref()
        .is_some_and(|failure| failure.reason == Reason::BecamePublic)
    {
        state.failure = None;
        state.next_attempt = None;
    }
    store
        .save_state(&state)
        .map_err(|error| format!("This was not saved: {error}"))
}

/// Whether this project's posts went to another repository that was not public.
fn shared_privately_elsewhere(root: &Path, target: &Target) -> bool {
    let current = store_dir(root, target);
    std::fs::read_dir(base_dir(root)).is_ok_and(|entries| {
        entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_dir() && *path != current)
            .filter_map(|path| Store::at(path).state().visibility)
            .any(|visibility| visibility != PUBLIC)
    })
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

/// Send again what was given up on, from a `gwtd`, which alone can write as
/// the App, and wait for its round to end. The round has its own time limit.
pub fn retry_in_gwtd(root: &Path) {
    if let Some(mut child) = crate::board_discussion_sync::start_sync(root, true) {
        let _ = child.wait();
    }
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

/// Turn the Board of this test's home on, in a repository at `root`.
#[cfg(test)]
pub(crate) fn turn_on_for_test(root: &Path) {
    std::fs::create_dir_all(root.join(".git")).unwrap();
    std::fs::write(root.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    std::fs::write(
        root.join(".git/config"),
        "[remote \"origin\"]\n\turl = https://github.com/octo/app.git\n",
    )
    .unwrap();
    let config = Settings::global_config_path().unwrap();
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(&config, "[board.discussions]\nenabled = true\n").unwrap();
}

/// Say who can read the repository, as a round would.
#[cfg(test)]
pub(crate) fn seen_by_for_test(root: &Path, visibility: &str) {
    let store = store_for(root, &target(root).unwrap().unwrap());
    let mut state = store.state();
    state.visibility = Some(visibility.into());
    state.repository_id = Some("R_7".into());
    store.save_state(&state).unwrap();
}

/// Take `entry` in as a round would, written by `account` on GitHub.
#[cfg(test)]
pub(crate) fn receive_for_test(
    root: &Path,
    entry: &gwt_core::coordination::BoardEntry,
    account: &str,
) {
    let target = target(root).unwrap().unwrap();
    let comment = format!("comment-{}", entry.id);
    let shared = state::Shared {
        entry: entry.id.clone(),
        topic: "topic".into(),
        thread: comment.clone(),
        comment,
        account: Some(account.into()),
    };
    let mut ledger = store_for(root, &target).ledger();
    ledger.record(vec![shared]).unwrap();
    coordination::import_remote_entries(root, vec![entry.clone()]).unwrap();
}
