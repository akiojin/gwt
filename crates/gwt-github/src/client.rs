//! Abstract GitHub Issue client trait and supporting types.
//!
//! The [`IssueClient`] trait encapsulates every network operation gwt-github
//! needs for SPEC-12 hybrid storage:
//!
//! - conditional `fetch` of an Issue + comments by `updatedAt` (returns
//!   `NotModified` when the server copy has not changed),
//! - `patch_body` / `patch_comment` for section-level writes,
//! - `create_comment` / `create_issue` for new SPEC creation and section
//!   promotion,
//! - `set_labels` for phase transitions,
//! - `list_spec_issues` for the Specs tab listing, implemented as a single
//!   GraphQL query in the HTTPS backend.
//!
//! This module defines the trait, its input/output types, and an in-memory
//! [`fake::FakeIssueClient`] used by contract tests. A real HTTPS backend
//! backed by `reqwest` is implemented in [`crate::client::http`] (coming in
//! the next TDD cycle).

pub mod fake;
pub mod http;

use std::{
    fmt,
    time::{Duration, Instant},
};

/// Newtype for an Issue number as returned by the GitHub REST API.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct IssueNumber(pub u64);

impl fmt::Display for IssueNumber {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{}", self.0)
    }
}

/// Newtype for a comment id (GitHub `databaseId`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CommentId(pub u64);

impl fmt::Display for CommentId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "comment:{}", self.0)
    }
}

/// Monotonic timestamp returned by the API. We store it as a string to avoid
/// pulling in a date/time dependency at this layer — higher levels treat it as
/// an opaque cache key.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct UpdatedAt(pub String);

impl UpdatedAt {
    /// Convenience constructor for tests.
    pub fn new<S: Into<String>>(s: S) -> Self {
        UpdatedAt(s.into())
    }
}

/// State of a GitHub Issue (open vs. closed).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IssueState {
    Open,
    Closed,
}

/// Why an Issue is being closed (SPEC #4249 FR-001). Mirrors the GitHub REST
/// `state_reason` field; `None` leaves the reason to GitHub's default, and the
/// field is meaningless when reopening.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IssueCloseReason {
    Completed,
    NotPlanned,
    Duplicate(IssueNumber),
}

impl IssueCloseReason {
    /// The literal GitHub REST `state_reason` value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::NotPlanned => "not_planned",
            Self::Duplicate(_) => "duplicate",
        }
    }

    /// Parse a reason that needs no other arguments. A duplicate requires a
    /// target Issue number and must be constructed with that number.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "completed" => Some(Self::Completed),
            "not_planned" => Some(Self::NotPlanned),
            _ => None,
        }
    }

    /// Every accepted spelling, for refusal messages.
    pub const ACCEPTED: [&'static str; 3] = ["completed", "not_planned", "duplicate"];
}

/// Snapshot of a single Issue including its body and every artifact comment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueSnapshot {
    pub number: IssueNumber,
    /// Original creator reported by GitHub; absent in legacy caches.
    pub author_login: Option<String>,
    pub title: String,
    pub body: String,
    pub labels: Vec<String>,
    pub state: IssueState,
    pub updated_at: UpdatedAt,
    pub comments: Vec<CommentSnapshot>,
}

/// GitHub's latest assignment of a label to an Issue.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LabelAssignment {
    pub actor: Option<String>,
    pub created_at: String,
}

/// Snapshot of a single Issue comment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommentSnapshot {
    pub id: CommentId,
    pub body: String,
    pub updated_at: UpdatedAt,
    /// Who wrote the comment and when; absent in caches written before gwt
    /// kept it.
    pub origin: Option<CommentOrigin>,
}

/// The author and creation time GitHub reports for a comment.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CommentOrigin {
    /// Absent when the account was deleted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_login: Option<String>,
    pub created_at: String,
    /// What GitHub says the author is to the repository. Absent when the
    /// answer did not carry it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_association: Option<String>,
}

impl CommentOrigin {
    /// Read the origin from a REST or GraphQL comment. `None` when the answer
    /// carries no creation time.
    pub fn from_json(comment: &serde_json::Value) -> Option<Self> {
        let created_at = comment
            .get("createdAt")
            .or_else(|| comment.get("created_at"))?
            .as_str()
            .filter(|value| !value.is_empty())?;
        Some(Self {
            author_login: comment
                .pointer("/user/login")
                .and_then(serde_json::Value::as_str)
                .filter(|login| !login.is_empty())
                .map(str::to_string)
                .or_else(|| graphql_author_login(comment)),
            created_at: created_at.to_string(),
            author_association: comment
                .get("authorAssociation")
                .or_else(|| comment.get("author_association"))
                .and_then(serde_json::Value::as_str)
                .filter(|association| !association.is_empty())
                .map(str::to_string),
        })
    }

    /// Whether a claim by this author counts: someone who can write to the
    /// repository, or an App, which GitHub lets comment only where a person
    /// with that right installed it.
    pub(crate) fn may_claim(&self) -> bool {
        self.author_association
            .as_deref()
            .is_none_or(|association| matches!(association, "OWNER" | "MEMBER" | "COLLABORATOR"))
            || self
                .author_login
                .as_deref()
                .is_some_and(|login| login.ends_with("[bot]"))
    }
}

/// The `author` of a GraphQL node. GraphQL names a bot without the `[bot]`
/// suffix REST gives the same account. Author trust compares one spelling, so
/// this returns the REST one.
pub(crate) fn graphql_author_login(node: &serde_json::Value) -> Option<String> {
    let login = node
        .pointer("/author/login")
        .and_then(serde_json::Value::as_str)
        .filter(|login| !login.is_empty())?;
    let bot = node
        .pointer("/author/__typename")
        .and_then(serde_json::Value::as_str)
        == Some("Bot");
    Some(if bot && !login.ends_with("[bot]") {
        format!("{login}[bot]")
    } else {
        login.to_string()
    })
}

/// Whether the author of a GraphQL node may change what gwt does: a person
/// who can write to the repository, or an App of this computer's agents
/// (github-identity-separation FR-021).
pub(crate) fn graphql_author_is_trusted(node: &serde_json::Value) -> bool {
    matches!(
        node.get("authorAssociation")
            .and_then(serde_json::Value::as_str),
        Some("OWNER" | "MEMBER" | "COLLABORATOR")
    ) || graphql_author_login(node)
        .is_some_and(|login| gwt_core::github_identity::is_own_app(&login))
}

/// Result of a conditional [`IssueClient::fetch`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchResult {
    /// The server copy has not changed since the requested `UpdatedAt`.
    NotModified,
    /// The server copy has changed — here is the fresh snapshot.
    Updated(IssueSnapshot),
}

/// Filter supplied to [`IssueClient::list_spec_issues`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpecListFilter {
    /// If `Some`, only include Issues in the given state.
    pub state: Option<IssueState>,
}

/// Compact summary of a SPEC-labeled Issue used by the Specs tab listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpecSummary {
    pub number: IssueNumber,
    pub title: String,
    pub state: IssueState,
    pub labels: Vec<String>,
    pub updated_at: UpdatedAt,
}

/// Errors returned by [`IssueClient`] operations.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ApiError {
    #[error("Issue {0} not found")]
    NotFound(IssueNumber),
    #[error("PR {0} is a pull request, not an issue. Use `pr.view` instead.")]
    PullRequestInsteadOfIssue(IssueNumber),
    #[error("comment {0} not found")]
    CommentNotFound(CommentId),
    #[error("body exceeds GitHub 65536 byte limit")]
    BodyTooLarge,
    #[error("rate limited (retry_after = {retry_after:?})")]
    RateLimited { retry_after: Option<u64> },
    /// SPEC-3214 FR-011: non-rate-limit 403. Preserves the GitHub-provided
    /// reason (e.g. "Issues are disabled for this repo") so callers can show
    /// the specific cause instead of a generic failure.
    #[error("permission denied: {message}")]
    PermissionDenied { message: String },
    #[error("network error: {0}")]
    Network(String),
    #[error("operation timed out: {operation}")]
    Timeout { operation: String },
    #[error("failed to parse {operation}: {message}")]
    Parse { operation: String, message: String },
    #[error("partial page while reading {operation} after {completed_pages} complete page(s)")]
    PartialPage {
        operation: String,
        completed_pages: usize,
    },
    #[error("test transport override rejected: {reason}")]
    TestOverrideRejected { reason: String },
    #[error("owner repository mismatch: expected {expected}, got {actual}")]
    RepositoryMismatch { expected: String, actual: String },
    #[error("authentication required")]
    Unauthorized,
    #[error("unexpected server response: {0}")]
    Unexpected(String),
}

/// Failure classification for a remote owner mutation.
///
/// Callers must not retry [`Self::RemoteOutcomeUnknown`] until an
/// authoritative marker refresh proves whether the submitted request took
/// effect.
#[derive(Debug, thiserror::Error)]
pub enum OwnerMutationError {
    #[error("owner mutation was not submitted: {0}")]
    PreSubmit(#[source] ApiError),
    #[error("owner mutation outcome is unknown after submission: {0}")]
    RemoteOutcomeUnknown(#[source] ApiError),
}

pub type OwnerMutationResult<T> = Result<T, OwnerMutationError>;

/// The abstract GitHub Issue client. All mutating operations return the
/// post-write server snapshot so callers can atomically update their local
/// cache.
/// Fields of a single-request Issue update (Issue #3865). `None` leaves the
/// field untouched; `Some(vec![])` for `labels` clears them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IssueFieldsPatch {
    pub title: Option<String>,
    pub body: Option<String>,
    pub labels: Option<Vec<String>>,
}

impl IssueFieldsPatch {
    pub fn is_empty(&self) -> bool {
        self.title.is_none() && self.body.is_none() && self.labels.is_none()
    }
}

pub trait IssueClient: Send + Sync {
    fn fetch(
        &self,
        number: IssueNumber,
        since: Option<&UpdatedAt>,
    ) -> Result<FetchResult, ApiError>;

    /// Read the Issue and comments for rollback cleanup. Clients that join
    /// multiple pages verify the Issue revision across the pages before
    /// the result can be used as evidence for deleting a staged comment.
    fn fetch_for_staged_cleanup(&self, _number: IssueNumber) -> Result<IssueSnapshot, ApiError> {
        Err(ApiError::Unexpected(
            "this Issue client cannot verify a snapshot for staged comment cleanup".into(),
        ))
    }

    /// The account GitHub knows this client as, in the spelling an author has.
    /// `None` where the transport cannot say.
    fn authenticated_login(&self) -> Result<Option<String>, ApiError> {
        Ok(None)
    }

    /// Return the latest assignment, or `None` if absent or subsequently removed.
    fn fetch_label_assignment(
        &self,
        _number: IssueNumber,
        _label: &str,
    ) -> Result<Option<LabelAssignment>, ApiError> {
        Ok(None)
    }

    /// Whether this connection can update the Issue's body. Unknown authority denies correction.
    fn viewer_can_update_issue(&self, _number: IssueNumber) -> Result<bool, ApiError> {
        Ok(false)
    }

    fn patch_body(&self, number: IssueNumber, new_body: &str) -> Result<IssueSnapshot, ApiError>;

    fn patch_title(&self, number: IssueNumber, new_title: &str) -> Result<IssueSnapshot, ApiError>;

    /// Update title / body / labels in one remote request so a partial
    /// failure cannot leave a half-applied Issue (Issue #3865). Transports
    /// with a combined update endpoint override this; the default composes
    /// the single-field patches for test doubles and is not atomic.
    fn patch_issue_fields(
        &self,
        number: IssueNumber,
        fields: &IssueFieldsPatch,
    ) -> Result<IssueSnapshot, ApiError> {
        let mut latest = None;
        if let Some(title) = &fields.title {
            latest = Some(self.patch_title(number, title)?);
        }
        if let Some(body) = &fields.body {
            latest = Some(self.patch_body(number, body)?);
        }
        if let Some(labels) = &fields.labels {
            latest = Some(self.set_labels(number, labels)?);
        }
        match latest {
            Some(snapshot) => Ok(snapshot),
            None => match self.fetch(number, None)? {
                FetchResult::Updated(snapshot) => Ok(snapshot),
                FetchResult::NotModified => Err(ApiError::Unexpected(
                    "unconditional fetch reported not modified".to_string(),
                )),
            },
        }
    }

    fn patch_comment(
        &self,
        comment_id: CommentId,
        new_body: &str,
    ) -> Result<CommentSnapshot, ApiError>;

    /// Mutation-aware comment patch. Generic clients conservatively classify
    /// their ordinary API error as pre-submit; transports that can distinguish
    /// response loss must override this method.
    fn patch_comment_mutation(
        &self,
        comment_id: CommentId,
        new_body: &str,
    ) -> OwnerMutationResult<CommentSnapshot> {
        self.patch_comment(comment_id, new_body)
            .map_err(OwnerMutationError::PreSubmit)
    }

    fn create_comment(&self, number: IssueNumber, body: &str) -> Result<CommentSnapshot, ApiError>;

    /// Mutation-aware comment creation. The stable claim id in `body` makes an
    /// unknown result reconcilable by a later authoritative fetch.
    fn create_comment_mutation(
        &self,
        number: IssueNumber,
        body: &str,
    ) -> OwnerMutationResult<CommentSnapshot> {
        self.create_comment(number, body)
            .map_err(OwnerMutationError::PreSubmit)
    }

    /// Delete an Issue comment. Used by the multipart section writer
    /// (SPEC-3248 P7C / #3284) to clean up stale part comments after a
    /// successful index swap.
    fn delete_comment(&self, comment_id: CommentId) -> Result<(), ApiError>;

    fn create_issue(
        &self,
        title: &str,
        body: &str,
        labels: &[String],
    ) -> Result<IssueSnapshot, ApiError>;

    fn set_labels(&self, number: IssueNumber, labels: &[String])
        -> Result<IssueSnapshot, ApiError>;

    /// Add labels without replacing unrelated labels. Never automatically retry.
    fn add_labels_mutation(
        &self,
        _number: IssueNumber,
        _labels: &[String],
    ) -> OwnerMutationResult<()> {
        Err(OwnerMutationError::PreSubmit(ApiError::Unexpected(
            "add labels unsupported".into(),
        )))
    }

    /// Remove one label without replacing unrelated labels. Never automatically retry.
    fn remove_label_mutation(&self, _number: IssueNumber, _label: &str) -> OwnerMutationResult<()> {
        Err(OwnerMutationError::PreSubmit(ApiError::Unexpected(
            "remove label unsupported".into(),
        )))
    }

    /// Move an Issue between open and closed. `reason` is the GitHub
    /// `state_reason` and is only meaningful when closing (SPEC #4249 FR-001).
    fn set_state(
        &self,
        number: IssueNumber,
        state: IssueState,
        reason: Option<IssueCloseReason>,
    ) -> Result<IssueSnapshot, ApiError>;

    fn list_spec_issues(&self, filter: &SpecListFilter) -> Result<Vec<SpecSummary>, ApiError>;

    /// List the themes of the repository: open Issues that have sub-issues or
    /// carry [`THEME_LABEL`], with GitHub's own sub-issue totals (Issue #7643,
    /// Issue #7644).
    fn list_themes(&self) -> Result<ThemeListing, ApiError> {
        Err(ApiError::Unexpected("list themes unsupported".into()))
    }

    /// Have the theme reads of this client go `times` further than one listing
    /// usually does, because the person asked for the rest.
    fn read_themes_further(&self, _times: usize) {}

    /// From now on a failure in what goes further leaves the listing cut off:
    /// GitHub already took the change that the listing only shows.
    fn accept_fewer_themes(&self) {}

    /// Read where one Issue sits between a theme and the issues under it.
    fn fetch_issue_placement(&self, _number: IssueNumber) -> Result<IssuePlacement, ApiError> {
        Err(ApiError::Unexpected(
            "read issue placement unsupported".into(),
        ))
    }

    /// The open sub-issues of `parent`, one page.
    fn list_open_sub_issues(&self, _parent: IssueNumber) -> Result<Vec<IssueNumber>, ApiError> {
        Err(ApiError::Unexpected("list sub-issues unsupported".into()))
    }

    /// Put `issue` under `parent` as a sub-issue. An Issue has one parent, so
    /// moving it from another one needs `replace_parent`. Never automatically
    /// retried.
    fn add_sub_issue(
        &self,
        _parent: IssueNumber,
        _issue: IssueNumber,
        _replace_parent: bool,
    ) -> Result<(), ApiError> {
        Err(ApiError::Unexpected("add sub-issue unsupported".into()))
    }

    /// Take `issue` out from under `parent`. The Issue itself stays as it is.
    fn remove_sub_issue(&self, _parent: IssueNumber, _issue: IssueNumber) -> Result<(), ApiError> {
        Err(ApiError::Unexpected("remove sub-issue unsupported".into()))
    }

    /// The most recently created open Issues, newest first, one page. Comments
    /// are not read.
    fn list_recent_open_issues(&self) -> Result<Vec<IssueSnapshot>, ApiError> {
        Err(ApiError::Unexpected(
            "list recent issues unsupported".into(),
        ))
    }
}

/// The label of a theme the PM recorded from the conversation (Issue #7644).
/// Such an Issue is a theme before any issue sits under it.
pub const THEME_LABEL: &str = "gwt-theme";

/// One theme: an open Issue that has sub-issues or carries [`THEME_LABEL`]
/// (Issue #7643, Issue #7644).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeIssue {
    pub number: IssueNumber,
    pub title: String,
    pub body: String,
    pub url: String,
    /// GitHub's sub-issue summary: every sub-issue, and the completed ones.
    pub sub_issues_total: u64,
    pub sub_issues_completed: u64,
    pub sub_issues: Vec<ThemeSubIssue>,
}

/// One Issue under a theme.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeSubIssue {
    pub number: IssueNumber,
    pub title: String,
    pub state: IssueState,
    /// Closed as not planned or as a duplicate, so nothing was completed.
    pub cancelled: bool,
    pub closed_at: Option<gwt_core::timestamp::UtcTimestamp>,
    pub url: String,
    /// Whether the sub-issue lives in the theme's own repository. A sub-issue
    /// of another repository shares no number space with this one.
    pub in_repository: bool,
}

/// Where an Issue sits: its parent, and whether it is a theme itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssuePlacement {
    pub number: IssueNumber,
    pub state: IssueState,
    /// It carries [`THEME_LABEL`].
    pub theme_label: bool,
    pub sub_issues_total: u64,
    pub parent: Option<IssueParent>,
}

impl IssuePlacement {
    /// The same rule as [`IssueClient::list_themes`].
    pub fn is_theme(&self) -> bool {
        self.theme_label || self.sub_issues_total > 0
    }
}

/// The Issue another one is a sub-issue of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueParent {
    pub number: IssueNumber,
    /// `owner/name`.
    pub repository: String,
    /// Whether the parent lives in the repository that was asked.
    pub in_repository: bool,
}

/// The themes of a repository.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ThemeListing {
    pub themes: Vec<ThemeIssue>,
    /// The newest closed Issues that carry [`THEME_LABEL`]. Whether one was
    /// stopped, finished or deleted is for the caller to read from its body.
    pub ended: Vec<ThemeIssue>,
    /// The repository has more open Issues than one listing reads.
    pub truncated: bool,
}

/// Explicit GitHub repository identity used by owner-resolution operations.
///
/// Owner resolution never infers its mutation destination from the source
/// checkout. Every operation receives one of these values instead.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RepositoryIdentity {
    owner: String,
    name: String,
}

impl RepositoryIdentity {
    pub fn new(owner: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            owner: owner.into(),
            name: name.into(),
        }
    }

    pub fn gwt_upstream() -> Self {
        Self::new("akiojin", "gwt")
    }

    pub fn owner(&self) -> &str {
        &self.owner
    }

    pub fn name(&self) -> &str {
        &self.name
    }
}

impl fmt::Display for RepositoryIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.owner, self.name)
    }
}

/// One absolute deadline shared by auth acquisition and all requests/pages in
/// an owner-resolution attempt.
#[derive(Debug, Clone, Copy)]
pub struct ResolutionDeadline {
    expires_at: Instant,
    connect_timeout_cap: Duration,
}

impl ResolutionDeadline {
    pub fn new(connect_timeout_cap: Duration, total_timeout: Duration) -> Self {
        Self::at(
            Instant::now()
                .checked_add(total_timeout)
                .unwrap_or_else(Instant::now),
            connect_timeout_cap,
        )
    }

    pub fn at(expires_at: Instant, connect_timeout_cap: Duration) -> Self {
        Self {
            expires_at,
            connect_timeout_cap,
        }
    }

    pub fn expires_at(&self) -> Instant {
        self.expires_at
    }

    pub fn reserving(&self, reserve: Duration) -> Self {
        Self::at(
            self.expires_at
                .checked_sub(reserve)
                .unwrap_or_else(Instant::now),
            self.connect_timeout_cap,
        )
    }

    pub fn remaining(&self, operation: &str) -> Result<Duration, ApiError> {
        self.expires_at
            .checked_duration_since(Instant::now())
            .filter(|remaining| !remaining.is_zero())
            .ok_or_else(|| ApiError::Timeout {
                operation: operation.to_string(),
            })
    }

    pub fn connect_timeout(&self, operation: &str) -> Result<Duration, ApiError> {
        let remaining = self.remaining(operation)?;
        let timeout = remaining.min(self.connect_timeout_cap);
        if timeout.is_zero() {
            return Err(ApiError::Timeout {
                operation: operation.to_string(),
            });
        }
        Ok(timeout)
    }
}

/// Opaque token describing the completed upstream generation used for a
/// collection read.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CollectionGeneration(String);

impl CollectionGeneration {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A collection that is returned only after all remote pages completed.
///
/// Implementors must return [`ApiError::PartialPage`] instead of constructing
/// this value when any page or cursor cannot be fetched or parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompleteCollection<T> {
    items: Vec<T>,
    generation: CollectionGeneration,
}

impl<T> CompleteCollection<T> {
    pub fn from_complete(items: Vec<T>, generation: CollectionGeneration) -> Self {
        Self { items, generation }
    }

    pub fn items(&self) -> &[T] {
        &self.items
    }

    pub fn generation(&self) -> &CollectionGeneration {
        &self.generation
    }

    pub fn into_items(self) -> Vec<T> {
        self.items
    }

    pub fn into_parts(self) -> (Vec<T>, CollectionGeneration) {
        (self.items, self.generation)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RepositoryIssueKind {
    Plain,
    Spec,
}

/// Fully materialized plain Issue or SPEC from the authoritative owner corpus.
/// Pull requests are intentionally not representable in this type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryIssue {
    pub repository: RepositoryIdentity,
    pub number: IssueNumber,
    pub title: String,
    pub body: String,
    pub labels: Vec<String>,
    pub state: IssueState,
    pub kind: RepositoryIssueKind,
    pub updated_at: UpdatedAt,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryComment {
    pub id: CommentId,
    pub body: String,
    pub updated_at: UpdatedAt,
    pub author_login: Option<String>,
    pub author_type: Option<RepositoryActorType>,
    pub author_association: Option<RepositoryAuthorAssociation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RepositoryActorType {
    User,
    Bot,
    Organization,
    Mannequin,
    EnterpriseUserAccount,
    Unknown(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RepositoryAuthorAssociation {
    Owner,
    Member,
    Collaborator,
    Contributor,
    FirstTimer,
    FirstTimeContributor,
    Mannequin,
    None,
    Unknown(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateRepositoryIssue {
    pub title: String,
    pub body: String,
    pub labels: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergedPullRequest {
    pub number: IssueNumber,
    pub merge_commit_sha: String,
    pub merged_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryRelease {
    pub tag_name: String,
    pub target_commitish: String,
    pub published_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CommitComparisonStatus {
    Ahead,
    Behind,
    Identical,
    Diverged,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitComparison {
    pub base: String,
    pub head: String,
    pub base_commit_sha: String,
    pub merge_base_commit_sha: String,
    pub head_commit_sha: String,
    pub status: CommitComparisonStatus,
    pub ahead_by: u64,
    pub behind_by: u64,
}

impl CommitComparison {
    pub(crate) fn validate_response(&self, operation: &str) -> Result<(), ApiError> {
        for (field, oid) in [
            ("base_commit.sha", self.base_commit_sha.as_str()),
            ("merge_base_commit.sha", self.merge_base_commit_sha.as_str()),
            ("head commit sha", self.head_commit_sha.as_str()),
        ] {
            if !is_full_commit_oid(oid) {
                return Err(ApiError::Parse {
                    operation: operation.to_string(),
                    message: format!("{field} is not a full commit OID"),
                });
            }
        }
        if is_full_commit_oid(&self.base) && self.base_commit_sha != self.base {
            return Err(ApiError::Parse {
                operation: operation.to_string(),
                message: "resolved base commit does not match requested commit".to_string(),
            });
        }
        if is_full_commit_oid(&self.head) && self.head_commit_sha != self.head {
            return Err(ApiError::Parse {
                operation: operation.to_string(),
                message: "resolved head commit does not match requested commit".to_string(),
            });
        }
        let valid_forward_shape = match self.status {
            CommitComparisonStatus::Ahead => {
                self.ahead_by > 0
                    && self.behind_by == 0
                    && self.merge_base_commit_sha == self.base_commit_sha
                    && self.head_commit_sha != self.base_commit_sha
            }
            CommitComparisonStatus::Identical => {
                self.ahead_by == 0
                    && self.behind_by == 0
                    && self.merge_base_commit_sha == self.base_commit_sha
                    && self.head_commit_sha == self.base_commit_sha
            }
            CommitComparisonStatus::Behind | CommitComparisonStatus::Diverged => true,
        };
        if !valid_forward_shape {
            return Err(ApiError::Parse {
                operation: operation.to_string(),
                message: "commit comparison ancestry shape is inconsistent".to_string(),
            });
        }
        Ok(())
    }
}

fn is_full_commit_oid(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Deadline-aware, explicitly repository-targeted operations used by Durable
/// Owner Resolution. This is separate from [`IssueClient`] so SPEC cache
/// callers retain their existing behavior and pagination contract.
pub trait OwnerRepositoryClient: Send + Sync {
    fn list_issues(
        &self,
        repository: &RepositoryIdentity,
        deadline: &ResolutionDeadline,
    ) -> Result<CompleteCollection<RepositoryIssue>, ApiError>;

    fn list_comments(
        &self,
        repository: &RepositoryIdentity,
        number: IssueNumber,
        deadline: &ResolutionDeadline,
    ) -> Result<CompleteCollection<RepositoryComment>, ApiError>;

    fn fetch_issue(
        &self,
        repository: &RepositoryIdentity,
        number: IssueNumber,
        deadline: &ResolutionDeadline,
    ) -> Result<RepositoryIssue, ApiError>;

    fn create_owner_comment(
        &self,
        repository: &RepositoryIdentity,
        number: IssueNumber,
        body: &str,
        deadline: &ResolutionDeadline,
    ) -> OwnerMutationResult<RepositoryComment>;

    fn create_owner_issue(
        &self,
        repository: &RepositoryIdentity,
        input: &CreateRepositoryIssue,
        deadline: &ResolutionDeadline,
    ) -> OwnerMutationResult<RepositoryIssue>;

    /// Close an Issue and return a readback-verified closed snapshot.
    fn close_issue_verified(
        &self,
        repository: &RepositoryIdentity,
        number: IssueNumber,
        deadline: &ResolutionDeadline,
    ) -> OwnerMutationResult<RepositoryIssue>;

    fn fetch_merged_pull_request(
        &self,
        repository: &RepositoryIdentity,
        number: IssueNumber,
        deadline: &ResolutionDeadline,
    ) -> Result<Option<MergedPullRequest>, ApiError>;

    fn fetch_release_by_tag(
        &self,
        repository: &RepositoryIdentity,
        tag: &str,
        deadline: &ResolutionDeadline,
    ) -> Result<Option<RepositoryRelease>, ApiError>;

    fn compare_commits(
        &self,
        repository: &RepositoryIdentity,
        base: &str,
        head: &str,
        deadline: &ResolutionDeadline,
    ) -> Result<CommitComparison, ApiError>;
}
