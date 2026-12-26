//! Real HTTPS-backed [`IssueClient`] implementation.
//!
//! The implementation is split into two layers so we can keep TDD fast and
//! predictable while still shipping a real network client:
//!
//! - [`HttpTransport`] is an abstract request executor. A single method
//!   `execute` takes an [`HttpRequest`] and returns an [`HttpResponse`]. This
//!   is the seam that tests inject with a [`FakeTransport`] that records the
//!   request shape and returns canned responses.
//! - [`ReqwestTransport`] is the production implementation backed by the
//!   blocking `reqwest` client with rustls.
//!
//! [`HttpIssueClient`] composes a transport with repo coordinates (owner,
//! name) and an authentication token to implement every method of
//! [`IssueClient`]. Fetches and list queries go through the GraphQL endpoint
//! with paginated comments to cover "issue body + every comment"; mutations
//! go through the REST endpoints.

use std::{
    collections::{BTreeMap, HashSet},
    ffi::OsStr,
    io::Read,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};

mod board_topics;
pub use board_topics::{
    BoardProbe, BoardReplies, BoardRepository, BoardThread, BoardTopicActivity, BoardTopicDelta,
    BoardTopicHead,
};

use gwt_core::timestamp::UtcTimestamp;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::client::{
    graphql_author_is_trusted, graphql_author_login, ApiError, CollectionGeneration, CommentId,
    CommentOrigin, CommentSnapshot, CommitComparison, CommitComparisonStatus, CompleteCollection,
    CreateRepositoryIssue, FetchResult, IssueClient, IssueCloseReason, IssueFieldsPatch,
    IssueNumber, IssueParent, IssuePlacement, IssueSnapshot, IssueState, LabelAssignment,
    MergedPullRequest, OwnerMutationError, OwnerMutationResult, OwnerRepositoryClient,
    RepositoryActorType, RepositoryAuthorAssociation, RepositoryComment, RepositoryIdentity,
    RepositoryIssue, RepositoryIssueKind, RepositoryRelease, ResolutionDeadline, SpecListFilter,
    SpecSummary, ThemeIssue, ThemeListing, ThemeSubIssue, UpdatedAt,
};

/// HTTP method.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpMethod {
    Get,
    Post,
    Patch,
    Put,
    Delete,
}

impl HttpMethod {
    pub fn as_str(&self) -> &'static str {
        match self {
            HttpMethod::Get => "GET",
            HttpMethod::Post => "POST",
            HttpMethod::Patch => "PATCH",
            HttpMethod::Put => "PUT",
            HttpMethod::Delete => "DELETE",
        }
    }
}

/// Outbound HTTP request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpRequest {
    pub method: HttpMethod,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
}

/// Inbound HTTP response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

/// Bounded raw bytes for diagnostic assets and artifact downloads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BinaryHttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

const DIAGNOSTIC_BODY_LIMIT: usize = 1024 * 1024;

/// Direct acknowledgment of the fixed diagnostic workflow dispatch.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiagnosticDispatchAck {
    pub workflow_run_id: u64,
    pub run_url: String,
    pub html_url: String,
}

/// Transport errors surfaced by [`HttpTransport::execute`].
#[derive(Debug, thiserror::Error)]
pub enum HttpError {
    #[error("transport error: {0}")]
    Transport(String),
    #[error("transport error before request submission: {0}")]
    PreSubmitTransport(String),
    #[error("transport timeout before request submission: {0}")]
    PreSubmitTimeout(String),
    #[error("transport timeout: {0}")]
    Timeout(String),
}

/// Abstract HTTP executor used by [`HttpIssueClient`].
pub trait HttpTransport: Send + Sync {
    fn execute(&self, request: HttpRequest) -> Result<HttpResponse, HttpError>;

    fn execute_binary(
        &self,
        _request: HttpRequest,
        _max_bytes: usize,
    ) -> Result<BinaryHttpResponse, HttpError> {
        Err(HttpError::PreSubmitTransport(
            "binary diagnostic transport is unavailable".into(),
        ))
    }

    fn execute_with_deadline(
        &self,
        request: HttpRequest,
        deadline: &ResolutionDeadline,
    ) -> Result<HttpResponse, HttpError>;
}

// ---------------------------------------------------------------------------
// FakeTransport: records requests, returns canned responses in order
// ---------------------------------------------------------------------------

/// A deterministic fake [`HttpTransport`] used in tests.
///
/// The fake records every executed [`HttpRequest`] in insertion order and
/// returns pre-seeded [`HttpResponse`]s one at a time from a queue. Tests can
/// then assert both the exact request shape and the number of calls.
pub struct FakeTransport {
    state: Mutex<FakeState>,
}

struct FakeState {
    recorded: Vec<HttpRequest>,
    recorded_deadlines: Vec<Instant>,
    canned: std::collections::VecDeque<FakeResponse>,
}

enum FakeResponse {
    Text(HttpResponse),
    Binary(BinaryHttpResponse),
}

impl FakeTransport {
    pub fn new() -> Self {
        FakeTransport {
            state: Mutex::new(FakeState {
                recorded: Vec::new(),
                recorded_deadlines: Vec::new(),
                canned: std::collections::VecDeque::new(),
            }),
        }
    }

    /// Queue a response to be returned by the next `execute` call.
    pub fn enqueue(&self, response: HttpResponse) {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .canned
            .push_back(FakeResponse::Text(response));
    }

    pub fn enqueue_binary(&self, response: BinaryHttpResponse) {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .canned
            .push_back(FakeResponse::Binary(response));
    }

    /// Snapshot of every recorded request so far.
    pub fn recorded(&self) -> Vec<HttpRequest> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .recorded
            .clone()
    }

    pub fn recorded_deadlines(&self) -> Vec<Instant> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .recorded_deadlines
            .clone()
    }
}

impl Default for FakeTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl HttpTransport for FakeTransport {
    fn execute(&self, request: HttpRequest) -> Result<HttpResponse, HttpError> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.recorded.push(request);
        state
            .canned
            .pop_front()
            .and_then(|response| match response {
                FakeResponse::Text(response) => Some(response),
                FakeResponse::Binary(_) => None,
            })
            .ok_or_else(|| HttpError::Transport("no canned response available".into()))
    }

    fn execute_binary(
        &self,
        request: HttpRequest,
        max_bytes: usize,
    ) -> Result<BinaryHttpResponse, HttpError> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.recorded.push(request);
        let response = match state.canned.pop_front() {
            Some(FakeResponse::Binary(response)) => response,
            Some(FakeResponse::Text(response)) => BinaryHttpResponse {
                status: response.status,
                headers: response.headers,
                body: response.body.into_bytes(),
            },
            None => return Err(HttpError::Transport("no canned response available".into())),
        };
        if response.body.len() > max_bytes.min(DIAGNOSTIC_BODY_LIMIT) {
            return Err(HttpError::Transport(
                "diagnostic response exceeds byte limit".into(),
            ));
        }
        Ok(response)
    }

    fn execute_with_deadline(
        &self,
        request: HttpRequest,
        deadline: &ResolutionDeadline,
    ) -> Result<HttpResponse, HttpError> {
        deadline
            .remaining("github http request")
            .map_err(|error| HttpError::PreSubmitTimeout(error.to_string()))?;
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.recorded.push(request);
        state.recorded_deadlines.push(deadline.expires_at());
        state
            .canned
            .pop_front()
            .and_then(|response| match response {
                FakeResponse::Text(response) => Some(response),
                FakeResponse::Binary(_) => None,
            })
            .ok_or_else(|| HttpError::Transport("no canned response available".into()))
    }
}

// ---------------------------------------------------------------------------
// ReqwestTransport: production backend
// ---------------------------------------------------------------------------

/// Production [`HttpTransport`] backed by `reqwest` blocking.
pub struct ReqwestTransport {
    standard_client: Arc<reqwest::blocking::Client>,
    strict_client: Arc<reqwest::blocking::Client>,
}

impl ReqwestTransport {
    pub fn new() -> Result<Self, HttpError> {
        Ok(Self {
            standard_client: Arc::new(build_reqwest_client(Duration::from_secs(5))?),
            strict_client: Arc::new(build_reqwest_client(Duration::from_secs(3))?),
        })
    }

    fn deadline_client(
        &self,
        deadline: &ResolutionDeadline,
    ) -> Result<Arc<reqwest::blocking::Client>, HttpError> {
        let connect_timeout = deadline
            .connect_timeout("github http connect")
            .map_err(|error| HttpError::PreSubmitTimeout(error.to_string()))?;
        if connect_timeout == Duration::from_secs(3) {
            Ok(Arc::clone(&self.strict_client))
        } else if connect_timeout == Duration::from_secs(5) {
            Ok(Arc::clone(&self.standard_client))
        } else {
            build_reqwest_client(connect_timeout)
                .map(Arc::new)
                .map_err(|error| HttpError::PreSubmitTransport(error.to_string()))
        }
    }
}

fn build_reqwest_client(connect_timeout: Duration) -> Result<reqwest::blocking::Client, HttpError> {
    reqwest::blocking::Client::builder()
        .user_agent("gwt-github/0.1")
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(connect_timeout)
        .build()
        .map_err(|error| HttpError::Transport(error.to_string()))
}

impl Default for ReqwestTransport {
    fn default() -> Self {
        Self::new().expect("default reqwest client")
    }
}

impl HttpTransport for ReqwestTransport {
    fn execute(&self, request: HttpRequest) -> Result<HttpResponse, HttpError> {
        let timeout = ambient_deadline("github http request")?
            .map(|deadline| ambient_remaining(deadline, "github http request"))
            .transpose()?;
        execute_reqwest(self.standard_client.as_ref(), request, timeout)
    }

    fn execute_binary(
        &self,
        request: HttpRequest,
        max_bytes: usize,
    ) -> Result<BinaryHttpResponse, HttpError> {
        let timeout = ambient_deadline("github diagnostic request")?
            .map(|deadline| ambient_remaining(deadline, "github diagnostic request"))
            .transpose()?
            .unwrap_or(Duration::from_secs(30))
            .min(Duration::from_secs(30));
        let mut builder = self
            .standard_client
            .request(reqwest::Method::GET, &request.url)
            .timeout(timeout);
        if request.method != HttpMethod::Get || request.body.is_some() {
            return Err(HttpError::PreSubmitTransport(
                "diagnostic binary requests must be reads".into(),
            ));
        }
        for (name, value) in request.headers {
            builder = builder.header(name, value);
        }
        let response = builder
            .send()
            .map_err(|_| HttpError::Transport("diagnostic request failed".into()))?;
        let max_bytes = max_bytes.min(DIAGNOSTIC_BODY_LIMIT);
        if response
            .content_length()
            .is_some_and(|length| length > max_bytes as u64)
        {
            return Err(HttpError::Transport(
                "diagnostic response exceeds byte limit".into(),
            ));
        }
        let status = response.status().as_u16();
        let headers = response
            .headers()
            .iter()
            .map(|(name, value)| {
                (
                    name.as_str().to_string(),
                    String::from_utf8_lossy(value.as_bytes()).into_owned(),
                )
            })
            .collect();
        let mut body = Vec::new();
        response
            .take(max_bytes as u64 + 1)
            .read_to_end(&mut body)
            .map_err(|_| HttpError::Transport("diagnostic response read failed".into()))?;
        if body.len() > max_bytes {
            return Err(HttpError::Transport(
                "diagnostic response exceeds byte limit".into(),
            ));
        }
        Ok(BinaryHttpResponse {
            status,
            headers,
            body,
        })
    }

    fn execute_with_deadline(
        &self,
        request: HttpRequest,
        deadline: &ResolutionDeadline,
    ) -> Result<HttpResponse, HttpError> {
        let ambient = ambient_deadline("github http request")?;
        deadline
            .remaining("github http request")
            .map_err(|error| HttpError::PreSubmitTimeout(error.to_string()))?;
        let client = self.deadline_client(deadline)?;
        let mut remaining = deadline
            .remaining("github http request")
            .map_err(|error| HttpError::PreSubmitTimeout(error.to_string()))?;
        if let Some(ambient) = ambient {
            remaining = remaining.min(ambient_remaining(ambient, "github http request")?);
        }
        execute_reqwest(client.as_ref(), request, Some(remaining))
    }
}

fn ambient_deadline(operation: &str) -> Result<Option<Instant>, HttpError> {
    gwt_core::operation_deadline::ensure_remaining(operation)
        .map_err(|error| HttpError::PreSubmitTimeout(error.to_string()))
}

fn ambient_remaining(deadline: Instant, operation: &str) -> Result<Duration, HttpError> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|remaining| !remaining.is_zero())
        .ok_or_else(|| {
            HttpError::PreSubmitTimeout(format!("operation deadline expired during {operation}"))
        })
}

fn execute_reqwest(
    client: &reqwest::blocking::Client,
    request: HttpRequest,
    timeout: Option<Duration>,
) -> Result<HttpResponse, HttpError> {
    let method = match request.method {
        HttpMethod::Get => reqwest::Method::GET,
        HttpMethod::Post => reqwest::Method::POST,
        HttpMethod::Patch => reqwest::Method::PATCH,
        HttpMethod::Put => reqwest::Method::PUT,
        HttpMethod::Delete => reqwest::Method::DELETE,
    };
    let mut builder = client.request(method, &request.url);
    for (k, v) in &request.headers {
        builder = builder.header(k, v);
    }
    if let Some(timeout) = timeout {
        builder = builder.timeout(timeout);
    }
    if let Some(body) = request.body {
        builder = builder.body(body);
    }
    let resp = builder.send().map_err(|error| {
        if error.is_builder() {
            HttpError::PreSubmitTransport(error.to_string())
        } else if error.is_connect() && error.is_timeout() {
            HttpError::PreSubmitTimeout(error.to_string())
        } else if error.is_connect() {
            HttpError::PreSubmitTransport(error.to_string())
        } else if error.is_timeout() {
            HttpError::Timeout(error.to_string())
        } else {
            HttpError::Transport(error.to_string())
        }
    })?;
    let status = resp.status().as_u16();
    let headers = resp
        .headers()
        .iter()
        .map(|(name, value)| {
            (
                name.as_str().to_string(),
                String::from_utf8_lossy(value.as_bytes()).into_owned(),
            )
        })
        .collect();
    let body = resp.text().map_err(|error| {
        if error.is_timeout() {
            HttpError::Timeout(error.to_string())
        } else {
            HttpError::Transport(error.to_string())
        }
    })?;
    Ok(HttpResponse {
        status,
        headers,
        body,
    })
}

// ---------------------------------------------------------------------------
// HttpIssueClient
// ---------------------------------------------------------------------------

/// A repository-trusted Discussion containing a potential Board root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardDiscussion {
    pub id: String,
    pub number: u64,
    pub body: String,
}

/// One page of repository Discussions before Board marker decoding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardDiscussionsPage {
    pub discussions: Vec<BoardDiscussion>,
    pub cursor: Option<String>,
    pub has_next_page: bool,
}

/// A repository-trusted top-level Discussion comment and its server identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscussionComment {
    pub id: String,
    pub body: String,
    pub author: String,
    pub created_at: UtcTimestamp,
}

/// One page of top-level comments from a GitHub Discussion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscussionCommentsPage {
    pub discussion_id: String,
    pub comments: Vec<DiscussionComment>,
    pub cursor: Option<String>,
    pub has_next_page: bool,
}

/// Identity returned after creating a Discussion in this client's repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedDiscussion {
    pub id: String,
    pub number: u64,
    pub url: String,
}

fn pm_settings_error(operation: &str, message: &str) -> ApiError {
    ApiError::Parse {
        operation: operation.into(),
        message: message.into(),
    }
}

/// Effect parameters accepted by the repository-fixed PM settings operations.
/// This validator is shared with the JSON front door; it grants no authority.
pub fn validate_pm_settings(operation: &str, params: &Value) -> Result<(), ApiError> {
    let invalid = || {
        pm_settings_error(
            operation,
            "unsupported or malformed bounded effect parameters",
        )
    };
    let fields = params
        .as_object()
        .filter(|fields| !fields.is_empty())
        .ok_or_else(invalid)?;
    let explicit_string = |value: &Value| {
        value
            .as_str()
            .is_some_and(|value| !value.trim().is_empty() && !value.chars().any(char::is_control))
    };
    match operation {
        "pr.reopen"
            if fields.len() == 1 && params["number"].as_u64().is_some_and(|number| number > 0) => {}
        "pr.review.submit" => {
            if params["number"].as_u64().is_none_or(|number| number == 0)
                || !matches!(
                    params["event"].as_str(),
                    Some("COMMENT" | "APPROVE" | "REQUEST_CHANGES")
                )
                || fields.iter().any(|(key, value)| {
                    !matches!(key.as_str(), "number" | "event" | "body")
                        || key == "body" && !value.is_string()
                })
                || params["event"] != "APPROVE"
                    && params["body"]
                        .as_str()
                        .is_none_or(|body| body.trim().is_empty())
            {
                return Err(invalid());
            }
        }
        "release.metadata.set" => {
            if !explicit_string(&params["tag"])
                || fields.len() < 2
                || fields.iter().any(|(key, value)| match key.as_str() {
                    "tag" => !explicit_string(value),
                    "name" | "body" => !value.is_string(),
                    "prerelease" => !value.is_boolean(),
                    _ => true,
                })
            {
                return Err(invalid());
            }
        }
        "repository.settings.set" => {
            if fields.contains_key("topics") {
                if fields.len() != 1 || !valid_topics(&params["topics"]) {
                    return Err(invalid());
                }
                return Ok(());
            }
            for (key, value) in fields {
                let valid = match key.as_str() {
                    "description" | "homepage" => value.is_string(),
                    "default_branch" => explicit_string(value),
                    "archived"
                    | "has_issues"
                    | "has_projects"
                    | "has_wiki"
                    | "has_discussions"
                    | "is_template"
                    | "allow_squash_merge"
                    | "allow_merge_commit"
                    | "allow_rebase_merge"
                    | "allow_auto_merge"
                    | "allow_update_branch"
                    | "delete_branch_on_merge"
                    | "allow_forking" => value.is_boolean(),
                    "squash_merge_commit_title" => {
                        matches!(value.as_str(), Some("PR_TITLE" | "COMMIT_OR_PR_TITLE"))
                    }
                    "squash_merge_commit_message" => matches!(
                        value.as_str(),
                        Some("PR_BODY" | "COMMIT_MESSAGES" | "BLANK")
                    ),
                    "merge_commit_title" => {
                        matches!(value.as_str(), Some("PR_TITLE" | "MERGE_MESSAGE"))
                    }
                    "merge_commit_message" => {
                        matches!(value.as_str(), Some("PR_BODY" | "PR_TITLE" | "BLANK"))
                    }
                    "security_and_analysis" => value.as_object().is_some_and(|features| {
                        !features.is_empty()
                            && features.iter().all(|(feature, setting)| {
                                matches!(
                                    feature.as_str(),
                                    "advanced_security"
                                        | "secret_scanning"
                                        | "secret_scanning_push_protection"
                                ) && setting.as_object().is_some_and(|setting| {
                                    setting.len() == 1
                                        && matches!(
                                            setting.get("status").and_then(Value::as_str),
                                            Some("enabled" | "disabled")
                                        )
                                })
                            })
                    }),
                    _ => false,
                };
                if !valid {
                    return Err(invalid());
                }
            }
        }
        "repository.branch_protection.update" => {
            if !matches!(params["branch"].as_str(), Some("develop" | "main"))
                || fields.len() < 2
                || fields.iter().any(|(key, value)| {
                    key != "branch"
                        && (!BRANCH_PROTECTION_TOGGLES.contains(&key.as_str())
                            || !value.is_boolean())
                })
            {
                return Err(invalid());
            }
        }
        _ => return Err(invalid()),
    }
    Ok(())
}

/// Issue #7311: the typed protection fields a PM may change. `strict` lives in
/// `required_status_checks`; the rest are top-level PUT booleans.
const BRANCH_PROTECTION_TOGGLES: &[&str] = &[
    "allow_force_pushes",
    "required_conversation_resolution",
    "enforce_admins",
    "strict",
];

/// `{enabled: bool}` protection flags carried through the full-replacement PUT.
const BRANCH_PROTECTION_FLAGS: &[&str] = &[
    "enforce_admins",
    "required_linear_history",
    "allow_force_pushes",
    "allow_deletions",
    "block_creations",
    "required_conversation_resolution",
    "lock_branch",
    "allow_fork_syncing",
];

/// Inverse of [`branch_protection_put_body`], used to prove a recorded
/// snapshot is already in canonical PUT form.
fn put_body_as_protection(body: &Value) -> Value {
    let actors = |value: &Value| {
        if !value.is_object() {
            return value.clone();
        }
        let wrap = |key: &str, field: &str| {
            value[key].as_array().map_or(Value::Null, |names| {
                names.iter().map(|name| json!({ field: name })).collect()
            })
        };
        json!({"users":wrap("users","login"),"teams":wrap("teams","slug"),"apps":wrap("apps","slug")})
    };
    let mut protection = serde_json::Map::new();
    for key in BRANCH_PROTECTION_FLAGS {
        protection.insert((*key).into(), json!({"enabled": body[*key]}));
    }
    protection.insert(
        "required_status_checks".into(),
        body["required_status_checks"].clone(),
    );
    protection.insert("restrictions".into(), actors(&body["restrictions"]));
    let mut reviews = body["required_pull_request_reviews"].clone();
    if let Some(fields) = reviews.as_object_mut() {
        for key in ["dismissal_restrictions", "bypass_pull_request_allowances"] {
            if let Some(restriction) = fields.get(key).map(actors) {
                fields.insert(key.into(), restriction);
            }
        }
    }
    protection.insert("required_pull_request_reviews".into(), reviews);
    Value::Object(protection)
}

/// Project a `GET .../branches/{branch}/protection` body into the exact
/// `PUT` body shape, so a full replacement keeps every unrequested field.
/// Fails closed on any field that cannot be carried faithfully.
fn branch_protection_put_body(value: &Value) -> Option<Value> {
    let names = |value: Option<&Value>, key: &str| -> Option<Value> {
        let mut names = match value {
            None | Some(Value::Null) => Vec::new(),
            Some(list) => list
                .as_array()?
                .iter()
                .map(|item| item[key].as_str().map(str::to_owned))
                .collect::<Option<Vec<_>>>()?,
        };
        names.sort();
        Some(json!(names))
    };
    let actors = |value: &Value| -> Option<Value> {
        value.as_object()?;
        Some(json!({
            "users": names(value.get("users"), "login")?,
            "teams": names(value.get("teams"), "slug")?,
            "apps": names(value.get("apps"), "slug")?,
        }))
    };
    let mut body = serde_json::Map::new();
    body.insert(
        "required_status_checks".into(),
        match value.get("required_status_checks") {
            None | Some(Value::Null) => Value::Null,
            Some(checks) => {
                let mut list = checks["checks"]
                    .as_array()?
                    .iter()
                    .map(|check| {
                        let context = check["context"].as_str().filter(|c| !c.is_empty())?;
                        let app_id = match &check["app_id"] {
                            Value::Null => -1,
                            id => id.as_i64().filter(|id| *id >= -1)?,
                        };
                        Some((context.to_owned(), app_id))
                    })
                    .collect::<Option<Vec<_>>>()?;
                list.sort();
                json!({
                    "strict": checks["strict"].as_bool()?,
                    "checks": list
                        .into_iter()
                        .map(|(context, app_id)| json!({"context":context,"app_id":app_id}))
                        .collect::<Vec<_>>(),
                })
            }
        },
    );
    body.insert(
        "required_pull_request_reviews".into(),
        match value.get("required_pull_request_reviews") {
            None | Some(Value::Null) => Value::Null,
            Some(reviews) => {
                let mut out = serde_json::Map::new();
                for key in [
                    "dismiss_stale_reviews",
                    "require_code_owner_reviews",
                    "require_last_push_approval",
                ] {
                    out.insert(
                        key.into(),
                        Value::Bool(match reviews.get(key) {
                            None => false,
                            Some(flag) => flag.as_bool()?,
                        }),
                    );
                }
                out.insert(
                    "required_approving_review_count".into(),
                    json!(reviews["required_approving_review_count"].as_u64()?),
                );
                for key in ["dismissal_restrictions", "bypass_pull_request_allowances"] {
                    if let Some(restriction) = reviews.get(key) {
                        out.insert(key.into(), actors(restriction)?);
                    }
                }
                Value::Object(out)
            }
        },
    );
    body.insert(
        "restrictions".into(),
        match value.get("restrictions") {
            None | Some(Value::Null) => Value::Null,
            Some(restrictions) => actors(restrictions)?,
        },
    );
    for key in BRANCH_PROTECTION_FLAGS {
        let enabled = match value.get(*key) {
            None => false,
            Some(flag) => flag["enabled"].as_bool()?,
        };
        body.insert((*key).into(), Value::Bool(enabled));
    }
    Some(Value::Object(body))
}

fn valid_topics(value: &Value) -> bool {
    value.as_array().is_some_and(|names| {
        let mut seen = HashSet::new();
        names.len() <= 20
            && names.iter().all(|name| {
                name.as_str().is_some_and(|name| {
                    !name.is_empty()
                        && name.len() <= 50
                        && name.bytes().all(|byte| {
                            byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-'
                        })
                        && seen.insert(name)
                })
            })
    })
}

/// Real [`IssueClient`] that talks to GitHub via an [`HttpTransport`].
pub struct HttpIssueClient<T: HttpTransport = ReqwestTransport> {
    transport: T,
    token: String,
    owner: String,
    repo: String,
    rest_base: String,
    graphql_url: String,
    /// SPEC #4093 FR-004: the budget ledger this client's calls are charged
    /// to and refused from, plus the in-process refusal memory. Production
    /// constructors attach the machine-wide pair shared with every `gh`
    /// spawn; a bare [`Self::with_transport`] client is unbudgeted so test
    /// fixtures never write into the real ledger.
    budget: Option<(
        gwt_core::github_budget::BudgetLedger,
        &'static gwt_core::github_quota::QuotaGate,
    )>,
}

/// How GitHub starts the token of an App's installation.
const APP_TOKEN_PREFIX: &str = "ghs_";
/// The argv shape the budget classifies this client's GraphQL calls as.
const GRAPHQL_BUDGET_ARGS: [&str; 2] = ["api", "graphql"];
/// The argv shape the budget classifies this client's REST mutations as.
const REST_BUDGET_ARGS: [&str; 2] = ["api", "repos"];
/// GitHub's primary window. A longer wait can only come from a skewed clock.
const RATE_LIMIT_WINDOW_SECS: u64 = 60 * 60;

impl HttpIssueClient<ReqwestTransport> {
    /// Unattended callers must not enter gh's UI-capable keyring fallback.
    /// Use only credentials already supplied to this process; never start a
    /// login, credential helper, browser or OS secret-store unlock operation.
    pub fn from_noninteractive_env(owner: &str, repo: &str) -> Result<Self, ApiError> {
        let token = noninteractive_token(|name| std::env::var(name).ok())?;
        let transport =
            ReqwestTransport::new().map_err(|error| ApiError::Network(error.to_string()))?;
        Ok(Self::with_transport(transport, token, owner, repo).with_global_budget())
    }

    const OWNER_ENV_KEYS: [&'static str; 4] = [
        "GWT_OWNER_GITHUB_TEST_MODE",
        "GWT_OWNER_GITHUB_REST_BASE",
        "GWT_OWNER_GITHUB_GRAPHQL_URL",
        "GWT_OWNER_GITHUB_TOKEN",
    ];

    /// Keep ordinary authentication unchanged while allowing the existing
    /// explicit debug-only loopback contract on runtime launch surfaces.
    pub fn from_runtime_environment(owner: &str, repo: &str) -> Result<Self, ApiError> {
        if Self::OWNER_ENV_KEYS
            .iter()
            .all(|key| gwt_core::env::var(key).is_err())
        {
            return Self::from_gh_auth(owner, repo);
        }
        Self::from_owner_environment_with_deadline(
            owner,
            repo,
            &ResolutionDeadline::new(Duration::from_secs(5), Duration::from_secs(30)),
        )
    }

    /// Construct an [`HttpIssueClient`] using `gh auth token` for credentials
    /// and the default [`ReqwestTransport`].
    pub fn from_gh_auth(owner: &str, repo: &str) -> Result<Self, ApiError> {
        let token = resolve_gh_token(OsStr::new("gh"), Some(&format!("{owner}/{repo}")))?;
        let transport = ReqwestTransport::new().map_err(|e| ApiError::Network(e.to_string()))?;
        Ok(Self::with_transport(transport, token, owner, repo).with_global_budget())
    }

    pub fn from_gh_auth_with_deadline(
        owner: &str,
        repo: &str,
        deadline: &ResolutionDeadline,
    ) -> Result<Self, ApiError> {
        deadline.remaining("owner client construction")?;
        let token = resolve_gh_token_with_deadline(
            OsStr::new("gh"),
            Some(&format!("{owner}/{repo}")),
            deadline,
        )?;
        let transport =
            ReqwestTransport::new().map_err(|error| ApiError::Network(error.to_string()))?;
        deadline.remaining("owner client construction")?;
        Ok(Self::with_transport(transport, token, owner, repo).with_global_budget())
    }

    pub fn from_owner_environment_with_deadline(
        owner: &str,
        repo: &str,
        deadline: &ResolutionDeadline,
    ) -> Result<Self, ApiError> {
        deadline.remaining("owner client construction")?;
        let values = Self::OWNER_ENV_KEYS.map(gwt_core::env::var);
        if values.iter().all(Result::is_err) {
            return Self::from_gh_auth_with_deadline(owner, repo, deadline);
        }
        let [mode, rest_base, graphql_url, token] = values.map(|value| {
            value.map_err(|_| ApiError::TestOverrideRejected {
                reason: "complete owner GitHub test override is required".to_string(),
            })
        });
        let mode = mode?;
        let rest_base = rest_base?;
        let graphql_url = graphql_url?;
        let token = token?;
        if !cfg!(debug_assertions) || mode != "loopback-v1" || token.trim().is_empty() {
            return Err(ApiError::TestOverrideRejected {
                reason: "explicit debug loopback-v1 mode and non-empty token are required"
                    .to_string(),
            });
        }
        let transport =
            ReqwestTransport::new().map_err(|error| ApiError::Network(error.to_string()))?;
        let client = Self::with_transport(transport, token, owner, repo).with_test_endpoints(
            rest_base,
            graphql_url,
            true,
        )?;
        deadline.remaining("owner client construction")?;
        Ok(client)
    }
}

impl<T: HttpTransport> HttpIssueClient<T> {
    /// Construct with an explicit transport (useful for tests).
    pub fn with_transport(transport: T, token: String, owner: &str, repo: &str) -> Self {
        HttpIssueClient {
            transport,
            token,
            owner: owner.to_string(),
            repo: repo.to_string(),
            rest_base: "https://api.github.com".to_string(),
            graphql_url: "https://api.github.com/graphql".to_string(),
            budget: None,
        }
    }

    /// Charge this client's calls to the machine-wide budget ledger and the
    /// process-global refusal gate (SPEC #4093 FR-004) — what every
    /// production constructor does.
    pub fn with_global_budget(self) -> Self {
        self.with_budget(
            gwt_core::github_budget::BudgetLedger::global(),
            gwt_core::github_quota::global(),
        )
    }

    /// Charge this client's calls to an explicit ledger and gate (tests).
    pub fn with_budget(
        mut self,
        budget: gwt_core::github_budget::BudgetLedger,
        gate: &'static gwt_core::github_quota::QuotaGate,
    ) -> Self {
        self.budget = Some((budget, gate));
        self
    }

    /// SPEC #4093 FR-004 / AC-5: refuse a call inside an open refusal window
    /// — the in-process gate's or the one another process persisted — before
    /// it is sent, and otherwise count it on the ledger.
    fn admit(&self, args: &[&str]) -> Result<(), ApiError> {
        self.admit_from(args, &http_source_for(args, None))
    }

    fn admit_from(&self, args: &[&str], source: &str) -> Result<(), ApiError> {
        let Some((budget, gate)) = &self.budget else {
            return Ok(());
        };
        let now = SystemTime::now().into();
        if gwt_core::github_budget::suppressed_spawn_detail(gate, budget, args, now).is_some() {
            let quota = gwt_core::github_quota::classify_gh_args(args);
            let retry_after = budget
                .active_block(quota, now)
                .or_else(|| gate.active_block(quota, now))
                .map(|block| u64::try_from(block.retry_after_secs(now)).unwrap_or(0));
            return Err(ApiError::RateLimited { retry_after });
        }
        budget.record_spawn_from(gwt_core::github_quota::classify_gh_args(args), source, now);
        Ok(())
    }

    /// Settle a call's outcome on the shared budget: a refusal opens the
    /// persisted window every process honours; a success closes it.
    fn settle<V>(&self, args: &[&str], result: Result<V, ApiError>) -> Result<V, ApiError> {
        let Some((budget, gate)) = &self.budget else {
            return result;
        };
        let quota = gwt_core::github_quota::classify_gh_args(args);
        let now = SystemTime::now().into();
        self.settle_sign_in(budget, &result);
        match &result {
            Ok(_) => {
                gate.record_success(quota);
                budget.clear_block(quota);
            }
            Err(ApiError::RateLimited { retry_after }) => {
                let mut refusal = gwt_core::github_quota::block_from_probe(quota, None, now);
                if let Some(secs) = retry_after {
                    let named = SystemTime::now()
                        + Duration::from_secs((*secs).min(RATE_LIMIT_WINDOW_SECS));
                    refusal.reset_at = refusal.reset_at.max(named.into());
                }
                gate.record_exhaustion(budget.record_block(&refusal, now));
            }
            Err(_) => {}
        }
        result
    }

    /// Remember what the answer showed about the person's own sign-in.
    fn settle_sign_in<V>(
        &self,
        budget: &gwt_core::github_budget::BudgetLedger,
        result: &Result<V, ApiError>,
    ) {
        use gwt_core::github_sign_in::{self as sign_in, SignInProblem};
        if !sign_in::is_persons_token(&self.token) || sign_in::environment_has_token() {
            return;
        }
        match result {
            Ok(_) => sign_in::accepted(budget),
            Err(ApiError::Unauthorized) => sign_in::record(budget, Some(SignInProblem::SignedOut)),
            Err(ApiError::PermissionDenied { message }) => sign_in::refused(budget, message),
            Err(_) => {}
        }
    }

    /// Point an explicitly test-mode debug client at loopback endpoints.
    pub fn with_test_endpoints(
        mut self,
        rest_base: impl Into<String>,
        graphql_url: impl Into<String>,
        explicit_test_mode: bool,
    ) -> Result<Self, ApiError> {
        if !explicit_test_mode || !cfg!(debug_assertions) {
            return Err(ApiError::TestOverrideRejected {
                reason: "explicit debug test mode is required".to_string(),
            });
        }
        let rest_base = rest_base.into();
        let graphql_url = graphql_url.into();
        validate_loopback_endpoint(&rest_base)?;
        validate_loopback_endpoint(&graphql_url)?;
        self.rest_base = rest_base.trim_end_matches('/').to_string();
        self.graphql_url = graphql_url;
        Ok(self)
    }

    /// Accessor for the inner transport (tests).
    pub fn transport(&self) -> &T {
        &self.transport
    }

    /// Resolve a workflow ID or filename to its repository-relative path.
    pub fn workflow_path(&self, workflow: &str) -> Result<String, ApiError> {
        let workflow = encode_path_segment(workflow);
        let body = self.workflow_get(
            format!(
                "{}/repos/{}/{}/actions/workflows/{workflow}",
                self.rest_base, self.owner, self.repo
            ),
            "application/vnd.github+json",
        )?;
        let metadata: Value = serde_json::from_str(&body)
            .map_err(|_| ApiError::Unexpected("GitHub workflow metadata is invalid".into()))?;
        metadata
            .get("path")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| ApiError::Unexpected("GitHub workflow path is missing".into()))
    }

    /// Read the raw workflow YAML at the exact ref selected for dispatch.
    pub fn workflow_definition(
        &self,
        workflow_filename: &str,
        git_ref: &str,
    ) -> Result<String, ApiError> {
        let workflow_filename = encode_path_segment(workflow_filename);
        let mut url = reqwest::Url::parse(&format!(
            "{}/repos/{}/{}/contents/.github/workflows/{workflow_filename}",
            self.rest_base, self.owner, self.repo
        ))
        .map_err(|_| ApiError::Unexpected("GitHub workflow contents URL is invalid".into()))?;
        url.query_pairs_mut().append_pair("ref", git_ref);
        self.workflow_get(url.to_string(), "application/vnd.github.raw+json")
    }

    /// Dispatch a validated workflow without retrying the mutation.
    pub fn dispatch_workflow(
        &self,
        workflow_filename: &str,
        git_ref: &str,
        inputs: &serde_json::Map<String, Value>,
    ) -> Result<(), ApiError> {
        let workflow_filename = encode_path_segment(workflow_filename);
        self.rest_post(
            &format!(
                "/repos/{}/{}/actions/workflows/{workflow_filename}/dispatches",
                self.owner, self.repo
            ),
            json!({ "ref": git_ref, "inputs": inputs }),
        )
        .map(|_| ())
        .map_err(sanitize_workflow_error)
    }

    /// Dispatch the fixed diagnostic workflow once and bind its returned run.
    pub fn dispatch_diagnostic_workflow(
        &self,
        git_ref: &str,
        inputs: &serde_json::Map<String, Value>,
    ) -> Result<DiagnosticDispatchAck, ApiError> {
        if git_ref.trim().is_empty() {
            return Err(ApiError::Unexpected(
                "GitHub diagnostic workflow ref is required".into(),
            ));
        }
        self.admit(&REST_BUDGET_ARGS)?;
        self.settle(
            &REST_BUDGET_ARGS,
            (|| {
                let mut headers = self.auth_headers();
                for (name, value) in &mut headers {
                    if name == "X-GitHub-Api-Version" {
                        *value = "2026-03-10".into();
                    }
                }
                headers.push(("Content-Type".into(), "application/json".into()));
                let response = self
                    .transport
                    .execute(HttpRequest {
                        method: HttpMethod::Post,
                        url: format!(
                            "{}/repos/{}/{}/actions/workflows/windows-diagnostic.yml/dispatches",
                            self.rest_base, self.owner, self.repo
                        ),
                        headers,
                        body: Some(json!({ "ref": git_ref, "inputs": inputs }).to_string()),
                    })
                    .map_err(|_| {
                        ApiError::Network("GitHub diagnostic workflow request failed".into())
                    })?;
                check_status(&response).map_err(sanitize_workflow_error)?;
                let invalid = || {
                    ApiError::Unexpected(
                        "GitHub diagnostic workflow acknowledgment is invalid".into(),
                    )
                };
                if response.status != 200 {
                    return Err(invalid());
                }
                let ack: DiagnosticDispatchAck =
                    serde_json::from_str(&response.body).map_err(|_| invalid())?;
                let run_path = format!(
                    "{}/{}/actions/runs/{}",
                    self.owner, self.repo, ack.workflow_run_id
                );
                if ack.workflow_run_id == 0
                    || ack.run_url != format!("https://api.github.com/repos/{run_path}")
                    || ack.html_url != format!("https://github.com/{run_path}")
                {
                    return Err(invalid());
                }
                Ok(ack)
            })(),
        )
    }

    /// Observe the fixed workflow and assets at one exact default-branch head.
    pub fn diagnostic_workflow_context(&self) -> Result<Value, ApiError> {
        let prefix = format!("/repos/{}/{}", self.owner, self.repo);
        let repository = self.diagnostic_json_get(&prefix)?;
        let identity = format!("{}/{}", self.owner, self.repo);
        let branch = repository["default_branch"]
            .as_str()
            .filter(|branch| {
                !branch.is_empty() && branch.len() <= 255 && !branch.chars().any(char::is_control)
            })
            .ok_or_else(diagnostic_invalid)?;
        if repository["full_name"].as_str() != Some(identity.as_str()) {
            return Err(diagnostic_invalid());
        }
        let head = self.diagnostic_json_get(&format!(
            "{prefix}/git/ref/heads/{}",
            encode_path_segment(branch)
        ))?;
        let commit = head["object"]["sha"]
            .as_str()
            .filter(|sha| valid_diagnostic_commit(sha))
            .ok_or_else(diagnostic_invalid)?;
        if head["object"]["type"] != "commit" {
            return Err(diagnostic_invalid());
        }
        let workflow = self.diagnostic_json_get(&format!(
            "{prefix}/actions/workflows/windows-diagnostic.yml"
        ))?;
        let workflow_id = workflow["id"]
            .as_u64()
            .filter(|id| *id > 0)
            .ok_or_else(diagnostic_invalid)?;
        if workflow["path"] != ".github/workflows/windows-diagnostic.yml" {
            return Err(diagnostic_invalid());
        }
        let published = match workflow["state"].as_str() {
            Some("active") => true,
            Some("disabled_manually" | "disabled_inactivity" | "disabled_fork" | "deleted") => {
                false
            }
            _ => return Err(diagnostic_invalid()),
        };
        let mut context = self.fixed_asset_hashes(commit)?;
        context.extend(
            json!({"repository":identity,"default_branch":branch,"workflow_commit":commit,
            "workflow_id":workflow_id,"published":published})
            .as_object()
            .unwrap()
            .clone(),
        );
        Ok(Value::Object(context))
    }

    /// Return private provider evidence for one exact diagnostic run.
    pub fn diagnostic_run_snapshot(&self, run_id: u64) -> Result<Value, ApiError> {
        let (run, artifacts) = self.diagnostic_run_artifacts(run_id)?;
        let commit = run["head_sha"].as_str().ok_or_else(diagnostic_invalid)?;
        let mut snapshot = self.fixed_asset_hashes(commit)?;
        snapshot.insert("artifacts".into(), Value::Array(artifacts));
        snapshot.insert("run".into(), run);
        Ok(Value::Object(snapshot))
    }

    fn diagnostic_run_artifacts(&self, run_id: u64) -> Result<(Value, Vec<Value>), ApiError> {
        if run_id == 0 {
            return Err(diagnostic_invalid());
        }
        let prefix = format!("/repos/{}/{}/actions/runs/{run_id}", self.owner, self.repo);
        let run = self.diagnostic_json_get(&prefix)?;
        if run["id"].as_u64() != Some(run_id)
            || run["repository"]["full_name"] != format!("{}/{}", self.owner, self.repo)
            || !run["path"].as_str().is_some_and(|path| {
                path.split('@').next() == Some(".github/workflows/windows-diagnostic.yml")
            })
            || run["event"] != "workflow_dispatch"
            || !run["head_sha"]
                .as_str()
                .is_some_and(valid_diagnostic_commit)
        {
            return Err(diagnostic_invalid());
        }
        let workflow = self.diagnostic_json_get(&format!(
            "/repos/{}/{}/actions/workflows/windows-diagnostic.yml",
            self.owner, self.repo
        ))?;
        let workflow_id = workflow["id"]
            .as_u64()
            .filter(|id| *id > 0)
            .ok_or_else(diagnostic_invalid)?;
        if workflow["path"] != ".github/workflows/windows-diagnostic.yml"
            || run["workflow_id"].as_u64() != Some(workflow_id)
        {
            return Err(diagnostic_invalid());
        }
        let page = self.diagnostic_json_get(&format!("{prefix}/artifacts?per_page=100"))?;
        let artifacts = page["artifacts"]
            .as_array()
            .ok_or_else(diagnostic_invalid)?;
        if artifacts.len() > 100 || page["total_count"].as_u64() != Some(artifacts.len() as u64) {
            return Err(diagnostic_invalid());
        }
        let mut ids = HashSet::new();
        for artifact in artifacts {
            let id = artifact["id"]
                .as_u64()
                .filter(|id| *id > 0)
                .ok_or_else(diagnostic_invalid)?;
            if !ids.insert(id) || artifact["workflow_run"]["id"].as_u64() != Some(run_id) {
                return Err(diagnostic_invalid());
            }
        }
        Ok((run, artifacts.clone()))
    }

    fn fixed_asset_hashes(&self, commit: &str) -> Result<serde_json::Map<String, Value>, ApiError> {
        if !valid_diagnostic_commit(commit) {
            return Err(diagnostic_invalid());
        }
        let mut hashes = serde_json::Map::new();
        for (key, path) in [
            (
                "profile_sha256",
                ".github/diagnostics/windows/4777-restore-f351-v1/profile.json",
            ),
            (
                "patch_sha256",
                ".github/diagnostics/windows/4777-restore-f351-v1/diagnostic.patch",
            ),
            (
                "workflow_sha256",
                ".github/workflows/windows-diagnostic.yml",
            ),
            (
                "harness_sha256",
                ".github/diagnostics/windows/4777-restore-f351-v1/run.ps1",
            ),
        ] {
            let response = self.diagnostic_get(
                &format!(
                    "/repos/{}/{}/contents/{path}?ref={commit}",
                    self.owner, self.repo
                ),
                "application/vnd.github.raw+json",
            )?;
            if response.status != 200 {
                return Err(diagnostic_invalid());
            }
            hashes.insert(
                key.into(),
                Value::String(hex::encode(Sha256::digest(&response.body))),
            );
        }
        Ok(hashes)
    }

    /// Fetch a fresh repository/run-bound artifact through one signed redirect.
    pub fn diagnostic_artifact(&self, run_id: u64, artifact_id: u64) -> Result<Vec<u8>, ApiError> {
        if artifact_id == 0 {
            return Err(diagnostic_invalid());
        }
        let (_, artifacts) = self.diagnostic_run_artifacts(run_id)?;
        let artifact = artifacts
            .iter()
            .find(|artifact| artifact["id"].as_u64() == Some(artifact_id))
            .ok_or_else(diagnostic_invalid)?;
        if artifact["expired"] != false
            || artifact["size_in_bytes"]
                .as_u64()
                .is_none_or(|size| size > DIAGNOSTIC_BODY_LIMIT as u64)
        {
            return Err(diagnostic_invalid());
        }
        let redirect = self.diagnostic_get(
            &format!(
                "/repos/{}/{}/actions/artifacts/{artifact_id}/zip",
                self.owner, self.repo
            ),
            "application/vnd.github+json",
        )?;
        if redirect.status != 302 {
            return Err(diagnostic_invalid());
        }
        let locations = redirect
            .headers
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case("location"))
            .collect::<Vec<_>>();
        if locations.len() != 1 {
            return Err(diagnostic_invalid());
        }
        let signed = reqwest::Url::parse(&locations[0].1).map_err(|_| diagnostic_invalid())?;
        if !diagnostic_artifact_host(&signed) {
            return Err(diagnostic_invalid());
        }
        let response = self.diagnostic_http_get(
            signed.to_string(),
            vec![
                ("Accept".into(), "application/zip".into()),
                ("User-Agent".into(), "gwt-github/0.1".into()),
            ],
        )?;
        if response.status != 200 {
            return Err(diagnostic_invalid());
        }
        Ok(response.body)
    }

    fn diagnostic_json_get(&self, path: &str) -> Result<Value, ApiError> {
        let response = self.diagnostic_get(path, "application/vnd.github+json")?;
        if response.status != 200
            || response.headers.iter().any(|(name, value)| {
                name.eq_ignore_ascii_case("link") && value.contains("rel=\"next\"")
            })
        {
            return Err(diagnostic_invalid());
        }
        serde_json::from_slice(&response.body).map_err(|_| diagnostic_invalid())
    }

    fn diagnostic_get(&self, path: &str, accept: &str) -> Result<BinaryHttpResponse, ApiError> {
        let mut headers = self.auth_headers();
        for (name, value) in &mut headers {
            if name == "Accept" {
                *value = accept.into();
            }
        }
        self.diagnostic_http_get(format!("{}{path}", self.rest_base), headers)
    }

    fn diagnostic_http_get(
        &self,
        url: String,
        headers: Vec<(String, String)>,
    ) -> Result<BinaryHttpResponse, ApiError> {
        self.admit(&REST_BUDGET_ARGS)?;
        self.settle(
            &REST_BUDGET_ARGS,
            (|| {
                let response = self
                    .transport
                    .execute_binary(
                        HttpRequest {
                            method: HttpMethod::Get,
                            url,
                            headers,
                            body: None,
                        },
                        DIAGNOSTIC_BODY_LIMIT,
                    )
                    .map_err(|_| ApiError::Network("GitHub diagnostic read failed".into()))?;
                if response.body.len() > DIAGNOSTIC_BODY_LIMIT {
                    return Err(diagnostic_invalid());
                }
                if response.status != 302 {
                    check_status(&HttpResponse {
                        status: response.status,
                        headers: response.headers.clone(),
                        body: String::from_utf8_lossy(&response.body).into_owned(),
                    })
                    .map_err(sanitize_workflow_error)?;
                }
                Ok(response)
            })(),
        )
    }

    fn workflow_get(&self, url: String, accept: &str) -> Result<String, ApiError> {
        self.admit(&REST_BUDGET_ARGS)?;
        self.settle(
            &REST_BUDGET_ARGS,
            (|| {
                let mut headers = self.auth_headers();
                for (name, value) in &mut headers {
                    if name == "Accept" {
                        *value = accept.to_string();
                    }
                }
                let response = self
                    .transport
                    .execute(HttpRequest {
                        method: HttpMethod::Get,
                        url,
                        headers,
                        body: None,
                    })
                    .map_err(|_| ApiError::Network("GitHub workflow request failed".into()))?;
                check_status(&response).map_err(sanitize_workflow_error)?;
                Ok(response.body)
            })(),
        )
    }

    /// Discover repository-trusted Board roots through the shared GraphQL budget.
    pub fn board_discussions(&self, after: Option<&str>) -> Result<BoardDiscussionsPage, ApiError> {
        let operation = "board discussions";
        let invalid = |message: &str| ApiError::Parse {
            operation: operation.to_string(),
            message: message.to_string(),
        };
        let value = self.graphql(
            r#"query($owner: String!, $repo: String!, $after: String) {
                repository(owner: $owner, name: $repo) {
                    discussions(first: 50, after: $after, orderBy: {field: CREATED_AT, direction: ASC}) {
                        nodes { id number body author { login __typename } authorAssociation }
                        pageInfo { endCursor hasNextPage }
                    }
                }
                rateLimit { cost remaining resetAt }
            }"#,
            json!({"owner": self.owner, "repo": self.repo, "after": after}),
        )?;
        let connection = value
            .pointer("/data/repository/discussions")
            .filter(|connection| connection.is_object())
            .ok_or_else(|| invalid("repository.discussions missing or invalid"))?;
        let nodes = connection
            .get("nodes")
            .and_then(Value::as_array)
            .ok_or_else(|| invalid("repository.discussions.nodes missing or invalid"))?;
        let discussions = nodes
            .iter()
            .filter(|node| graphql_author_is_trusted(node))
            .map(|node| {
                let id = required_string(node, "id", operation)?;
                if id.is_empty() {
                    return Err(invalid("discussion.id is empty"));
                }
                Ok(BoardDiscussion {
                    id,
                    number: required_u64(node, "number", operation)?,
                    body: required_string(node, "body", operation)?,
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let page_info = connection
            .get("pageInfo")
            .ok_or_else(|| invalid("repository.discussions.pageInfo missing"))?;
        let has_next_page = page_info
            .get("hasNextPage")
            .and_then(Value::as_bool)
            .ok_or_else(|| {
                invalid("repository.discussions.pageInfo.hasNextPage missing or invalid")
            })?;
        let cursor = match page_info.get("endCursor") {
            Some(Value::String(cursor)) if !cursor.is_empty() => Some(cursor.clone()),
            Some(Value::Null) if !has_next_page => None,
            _ => {
                return Err(invalid(
                    "repository.discussions.pageInfo.endCursor missing or invalid",
                ))
            }
        };
        Ok(BoardDiscussionsPage {
            discussions,
            cursor,
            has_next_page,
        })
    }

    /// Read top-level Discussion comments through the shared GraphQL budget.
    pub fn discussion_comments(
        &self,
        number: u64,
        after: Option<&str>,
    ) -> Result<DiscussionCommentsPage, ApiError> {
        let operation = "discussion comments";
        let invalid = |message: &str| ApiError::Parse {
            operation: operation.to_string(),
            message: message.to_string(),
        };
        let value = self.graphql(
            r#"query($owner: String!, $repo: String!, $number: Int!, $after: String) {
                repository(owner: $owner, name: $repo) {
                    discussion(number: $number) {
                        id
                        comments(first: 100, after: $after) {
                            nodes { id body author { login __typename } createdAt authorAssociation }
                            pageInfo { endCursor hasNextPage }
                        }
                    }
                }
                rateLimit { cost remaining resetAt }
            }"#,
            json!({"owner": self.owner, "repo": self.repo, "number": number, "after": after}),
        )?;
        let discussion = value
            .pointer("/data/repository/discussion")
            .filter(|discussion| discussion.is_object())
            .ok_or_else(|| invalid("discussion missing or invalid"))?;
        let discussion_id = required_string(discussion, "id", operation)?;
        if discussion_id.is_empty() {
            return Err(invalid("discussion.id is empty"));
        }
        let comments = discussion
            .get("comments")
            .filter(|comments| comments.is_object())
            .ok_or_else(|| invalid("discussion.comments missing or invalid"))?;
        let nodes = comments
            .get("nodes")
            .and_then(Value::as_array)
            .ok_or_else(|| invalid("discussion.comments.nodes missing or invalid"))?;
        let trusted_comments = nodes
            .iter()
            // Payload metadata is not proof of authority: importing a blocked
            // or resolving post mutates local escalations and PM wake input.
            .filter(|node| graphql_author_is_trusted(node))
            .map(|node| {
                let id = required_string(node, "id", operation)?;
                let author = node
                    .pointer("/author/login")
                    .and_then(Value::as_str)
                    .filter(|author| !author.is_empty())
                    .ok_or_else(|| invalid("comment.author.login missing or invalid"))?;
                if id.is_empty() {
                    return Err(invalid("comment.id is empty"));
                }
                let created_at = required_string(node, "createdAt", operation)?;
                let created_at = UtcTimestamp::parse_rfc3339(&created_at)
                    .ok_or_else(|| invalid("comment.createdAt invalid"))?;
                Ok(DiscussionComment {
                    id,
                    body: required_string(node, "body", operation)?,
                    author: author.to_string(),
                    created_at,
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let page_info = comments
            .get("pageInfo")
            .ok_or_else(|| invalid("discussion.comments.pageInfo missing"))?;
        let has_next_page = page_info
            .get("hasNextPage")
            .and_then(Value::as_bool)
            .ok_or_else(|| {
                invalid("discussion.comments.pageInfo.hasNextPage missing or invalid")
            })?;
        let cursor = match page_info.get("endCursor") {
            Some(Value::String(cursor)) if !cursor.is_empty() => Some(cursor.clone()),
            Some(Value::Null) if !has_next_page => None,
            _ => {
                return Err(invalid(
                    "discussion.comments.pageInfo.endCursor missing or invalid",
                ))
            }
        };
        Ok(DiscussionCommentsPage {
            discussion_id,
            comments: trusted_comments,
            cursor,
            has_next_page,
        })
    }

    /// Add a top-level Discussion comment through the shared GraphQL budget.
    pub fn add_discussion_comment(&self, discussion_id: &str, body: &str) -> Result<(), ApiError> {
        let value = self.graphql(
            r#"mutation($discussionId: ID!, $body: String!) {
                addDiscussionComment(input: {discussionId: $discussionId, body: $body}) {
                    comment { id }
                }
            }"#,
            json!({"discussionId": discussion_id, "body": body}),
        )?;
        value
            .pointer("/data/addDiscussionComment/comment/id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| ApiError::Parse {
                operation: "add discussion comment".to_string(),
                message: "created comment.id missing or invalid".to_string(),
            })?;
        Ok(())
    }

    /// Create a Discussion only after resolving its category in this repository.
    pub fn create_github_discussion(
        &self,
        category: &str,
        title: &str,
        body: &str,
    ) -> Result<CreatedDiscussion, ApiError> {
        let operation = "create discussion";
        let invalid = |message: &str| ApiError::Parse {
            operation: operation.into(),
            message: message.into(),
        };
        if [category, title, body]
            .iter()
            .any(|value| value.trim().is_empty())
        {
            return Err(invalid("category, title and body must be nonempty"));
        }
        let mut cursor: Option<String> = None;
        let mut seen_cursors = HashSet::new();
        let mut repository_id: Option<String> = None;
        let mut category_id: Option<String> = None;
        loop {
            let value = self.graphql(
                r#"query($owner: String!, $repo: String!, $after: String) {
                    repository(owner: $owner, name: $repo) {
                        id
                        discussionCategories(first: 100, after: $after) {
                            nodes { id name }
                            pageInfo { endCursor hasNextPage }
                        }
                    }
                    rateLimit { cost remaining resetAt }
                }"#,
                json!({"owner":self.owner,"repo":self.repo,"after":cursor}),
            )?;
            let repository = value
                .pointer("/data/repository")
                .ok_or_else(|| invalid("repository missing"))?;
            let id = required_string(repository, "id", operation)?;
            if id.trim().is_empty()
                || repository_id
                    .as_ref()
                    .is_some_and(|previous| *previous != id)
            {
                return Err(invalid(
                    "repository identity missing or changed during pagination",
                ));
            }
            repository_id = Some(id);
            let (nodes, has_next, next_cursor) =
                page_connection(repository, &["discussionCategories"], operation)?;
            for node in nodes {
                let id = required_string(node, "id", operation)?;
                let name = required_string(node, "name", operation)?;
                if id.trim().is_empty() || name.trim().is_empty() {
                    return Err(invalid("category identity missing"));
                }
                if category == id || category == name {
                    if category_id.as_ref().is_some_and(|previous| *previous != id) {
                        return Err(invalid("category is ambiguous in this repository"));
                    }
                    category_id = Some(id);
                }
            }
            if !has_next {
                break;
            }
            let next_cursor = next_cursor
                .filter(|cursor| !cursor.is_empty())
                .ok_or_else(|| invalid("category pagination cursor missing"))?;
            if !seen_cursors.insert(next_cursor.to_string()) {
                return Err(invalid("category pagination cursor repeated"));
            }
            cursor = Some(next_cursor.to_string());
        }
        let category_id =
            category_id.ok_or_else(|| invalid("category does not belong to this repository"))?;
        let value = self.graphql(
            r#"mutation($repositoryId: ID!, $categoryId: ID!, $title: String!, $body: String!) {
                createDiscussion(input: {repositoryId: $repositoryId, categoryId: $categoryId, title: $title, body: $body}) {
                    discussion { id number url }
                }
            }"#,
            json!({"repositoryId":repository_id,"categoryId":category_id,"title":title,"body":body}),
        )?;
        let discussion = value
            .pointer("/data/createDiscussion/discussion")
            .ok_or_else(|| invalid("created discussion missing"))?;
        let id = required_string(discussion, "id", operation)?;
        let number = required_u64(discussion, "number", operation)?;
        let url = required_string(discussion, "url", operation)?;
        let expected_url = format!(
            "https://github.com/{}/{}/discussions/{number}",
            self.owner, self.repo
        );
        if id.trim().is_empty() || number == 0 || !url.eq_ignore_ascii_case(&expected_url) {
            return Err(invalid(
                "created discussion identity or repository URL is invalid",
            ));
        }
        Ok(CreatedDiscussion { id, number, url })
    }

    /// Read the dedicated required-status-check protection for develop or main.
    pub fn required_status_checks(&self, branch: &str) -> Result<Value, ApiError> {
        let path = self.required_status_checks_path(branch)?;
        parse_status_checks_response(&self.rest_get(&path)?.body)
    }

    /// Patch only required status checks, retaining the supplied app bindings.
    pub fn update_required_status_checks(
        &self,
        branch: &str,
        settings: &Value,
    ) -> Result<Value, ApiError> {
        let path = self.required_status_checks_path(branch)?;
        validate_status_checks_patch(settings)?;
        let response = self.rest_patch(&path, settings.clone())?;
        parse_status_checks_response(&response.body)
    }

    fn required_status_checks_path(&self, branch: &str) -> Result<String, ApiError> {
        if !matches!(branch, "develop" | "main") {
            return Err(ApiError::PermissionDenied {
                message: "required status checks are scoped to develop or main".into(),
            });
        }
        Ok(format!(
            "/repos/{}/{}/branches/{branch}/protection/required_status_checks",
            self.owner, self.repo
        ))
    }

    /// Read only the selected effect fields and validated remote identity for audit/rollback.
    pub fn pm_settings_snapshot(&self, operation: &str, params: &Value) -> Result<Value, ApiError> {
        validate_pm_settings(operation, params)?;
        let root = format!("/repos/{}/{}", self.owner, self.repo);
        let path = match operation {
            "pr.reopen" | "pr.review.submit" => format!("{root}/pulls/{}", params["number"]),
            "release.metadata.set" => format!(
                "{root}/releases/tags/{}",
                encode_path_segment(params["tag"].as_str().expect("validated tag"))
            ),
            "repository.settings.set" if params.get("topics").is_some() => format!("{root}/topics"),
            "repository.settings.set" => root,
            "repository.branch_protection.update" => format!(
                "{root}/branches/{}/protection",
                params["branch"].as_str().expect("validated branch")
            ),
            _ => unreachable!("validated operation"),
        };
        let response = self.rest_get(&path)?;
        let value: Value = serde_json::from_str(&response.body)
            .map_err(|_| pm_settings_error(operation, "invalid settings response JSON"))?;
        self.pm_settings_projection(operation, params, &value)
    }

    /// Mutate only a named effect through its dedicated endpoint, then verify its response.
    pub fn pm_settings_mutate(
        &self,
        operation: &str,
        params: &Value,
        before: &Value,
    ) -> Result<Value, ApiError> {
        validate_pm_settings(operation, params)?;
        if operation == "repository.branch_protection.update" {
            return self.branch_protection_mutate(params, before);
        }
        let invalid = || {
            pm_settings_error(operation, "settings identity or requested change was not confirmed; inspect remote state before retrying")
        };
        let topics = operation == "repository.settings.set" && params.get("topics").is_some();
        if topics && before["repository"].as_str() != Some(&format!("{}/{}", self.owner, self.repo))
        {
            return Err(invalid());
        }
        let before = self.pm_settings_projection(operation, params, before)?;
        let root = format!("/repos/{}/{}", self.owner, self.repo);
        let (path, patch) = match operation {
            "pr.reopen" => {
                if before["merged"] != false {
                    return Err(invalid());
                }
                (
                    format!("{root}/pulls/{}", params["number"]),
                    json!({"state":"open"}),
                )
            }
            "pr.review.submit" => {
                // The person could otherwise approve their own pull request
                // with their own App (github-identity-separation FR-049). The
                // token counts too: this client keeps the one it started with
                // when the project goes back to the person's login.
                let with_app = self.token.starts_with(APP_TOKEN_PREFIX)
                    || gwt_core::github_identity::writes_with_app();
                if params["event"] == "APPROVE" && with_app {
                    return Err(ApiError::PermissionDenied {
                        message: "gwt's GitHub App does not approve pull requests. Approve it on \
                                  GitHub yourself, or send REQUEST_CHANGES or COMMENT."
                            .into(),
                    });
                }
                let mut patch = params.clone();
                patch
                    .as_object_mut()
                    .expect("validated object")
                    .remove("number");
                (format!("{root}/pulls/{}/reviews", params["number"]), patch)
            }
            "release.metadata.set" => {
                let mut patch = params.clone();
                patch
                    .as_object_mut()
                    .expect("validated object")
                    .remove("tag");
                (format!("{root}/releases/{}", before["id"]), patch)
            }
            "repository.settings.set" if topics => {
                (format!("{root}/topics"), json!({"names":params["topics"]}))
            }
            "repository.settings.set" => (root.clone(), params.clone()),
            _ => unreachable!("validated operation"),
        };
        let response = if operation == "pr.review.submit" {
            self.rest_post(&path, patch)?
        } else if topics {
            self.rest_put(&path, patch)?
        } else {
            self.rest_patch(&path, patch)?
        };
        let value: Value = serde_json::from_str(&response.body).map_err(|_| invalid())?;
        if operation == "pr.review.submit" {
            let expected_state = match params["event"].as_str().expect("validated event") {
                "APPROVE" => "APPROVED",
                "REQUEST_CHANGES" => "CHANGES_REQUESTED",
                _ => "COMMENTED",
            };
            let path = format!("{root}/pulls/{}", params["number"]);
            if value["id"].as_u64().is_none_or(|id| id == 0)
                || value["state"] != expected_state
                || !value["pull_request_url"].as_str().is_some_and(|url| {
                    [
                        format!("https://api.github.com{path}"),
                        format!("{}{path}", self.rest_base),
                    ]
                    .iter()
                    .any(|expected| expected.eq_ignore_ascii_case(url))
                })
                || !value["body"].is_string()
                || params
                    .get("body")
                    .is_some_and(|body| value["body"] != *body)
            {
                return Err(invalid());
            }
            return Ok(
                json!({"repository":before["repository"],"number":params["number"],"id":value["id"],"state":value["state"],"body":value["body"]}),
            );
        }
        let after = self.pm_settings_projection(operation, params, &value)?;
        let confirmed = match operation {
            "pr.reopen" => after["state"] == "open" && after["merged"] == false,
            "release.metadata.set" => {
                ["id", "url", "tag_name", "draft", "target_commitish"]
                    .iter()
                    .all(|key| after[key] == before[key])
                    && params
                        .as_object()
                        .expect("validated object")
                        .iter()
                        .filter(|(key, _)| *key != "tag")
                        .all(|(key, value)| after[key] == *value)
            }
            "repository.settings.set" if topics => {
                let names = |value: &Value| {
                    value
                        .as_array()
                        .expect("validated topics")
                        .iter()
                        .map(|value| value.as_str().expect("validated topic").to_owned())
                        .collect::<HashSet<_>>()
                };
                names(&after["names"]) == names(&params["topics"])
            }
            "repository.settings.set" => {
                after["id"] == before["id"]
                    && params
                        .as_object()
                        .expect("validated object")
                        .iter()
                        .all(|(key, value)| after[key] == *value)
            }
            _ => false,
        };
        if !confirmed {
            return Err(invalid());
        }
        Ok(after)
    }

    fn pm_settings_projection(
        &self,
        operation: &str,
        params: &Value,
        value: &Value,
    ) -> Result<Value, ApiError> {
        let invalid = || {
            pm_settings_error(
                operation,
                "remote settings snapshot has incomplete or foreign identity/fields",
            )
        };
        let repository = format!("{}/{}", self.owner, self.repo);
        let mut projected = match operation {
            "repository.branch_protection.update" => {
                let mut projected = branch_protection_put_body(value).ok_or_else(invalid)?;
                projected["repository"] = repository.into();
                projected["branch"] = params["branch"].clone();
                return Ok(projected);
            }
            "pr.reopen" | "pr.review.submit" => {
                let repo = value
                    .pointer("/base/repo/full_name")
                    .or_else(|| value.get("repository"))
                    .and_then(Value::as_str);
                if !repo.is_some_and(|repo| repo.eq_ignore_ascii_case(&repository))
                    || value["number"] != params["number"]
                    || !value["merged"].is_boolean()
                    || !matches!(value["state"].as_str(), Some("open" | "closed"))
                {
                    return Err(invalid());
                }
                return Ok(
                    json!({"repository":repository,"number":value["number"],"state":value["state"],"merged":value["merged"]}),
                );
            }
            "release.metadata.set" => {
                let id = value["id"]
                    .as_u64()
                    .filter(|id| *id > 0)
                    .ok_or_else(invalid)?;
                let path = format!("/repos/{}/{}/releases/{id}", self.owner, self.repo);
                let url = value["url"].as_str().ok_or_else(invalid)?;
                if ![
                    format!("https://api.github.com{path}"),
                    format!("{}{path}", self.rest_base),
                ]
                .iter()
                .any(|expected| expected.eq_ignore_ascii_case(url))
                    || value["tag_name"] != params["tag"]
                    || !value["draft"].is_boolean()
                    || value["target_commitish"]
                        .as_str()
                        .is_none_or(|target| target.is_empty())
                {
                    return Err(invalid());
                }
                json!({"id":id,"url":url,"tag_name":value["tag_name"],"draft":value["draft"],"target_commitish":value["target_commitish"]})
            }
            "repository.settings.set" if params.get("topics").is_some() => {
                if !valid_topics(&value["names"]) {
                    return Err(invalid());
                }
                return Ok(json!({"repository":repository,"names":value["names"]}));
            }
            "repository.settings.set" => {
                if !value["full_name"]
                    .as_str()
                    .is_some_and(|repo| repo.eq_ignore_ascii_case(&repository))
                    || value["id"].as_u64().is_none_or(|id| id == 0)
                {
                    return Err(invalid());
                }
                json!({"id":value["id"],"full_name":value["full_name"]})
            }
            _ => return Err(invalid()),
        };
        for (key, requested) in params.as_object().expect("validated params") {
            if key == "tag" {
                continue;
            }
            let actual = value.get(key).ok_or_else(invalid)?;
            if key == "security_and_analysis" {
                let mut security = serde_json::Map::new();
                for feature in requested
                    .as_object()
                    .expect("validated security settings")
                    .keys()
                {
                    let setting = actual
                        .get(feature)
                        .filter(|setting| {
                            matches!(setting["status"].as_str(), Some("enabled" | "disabled"))
                        })
                        .ok_or_else(invalid)?;
                    security.insert(feature.clone(), json!({"status":setting["status"]}));
                }
                projected[key] = Value::Object(security);
            } else {
                let nullable = matches!(key.as_str(), "name" | "body" | "description" | "homepage");
                if !(nullable && actual.is_null())
                    && (requested.is_string() != actual.is_string()
                        || requested.is_boolean() != actual.is_boolean())
                {
                    return Err(invalid());
                }
                projected[key] = actual.clone();
            }
        }
        Ok(projected)
    }

    /// Issue #7311: rewrite only the requested protection fields through the
    /// full-replacement PUT, then confirm every field of the response.
    fn branch_protection_mutate(&self, params: &Value, before: &Value) -> Result<Value, ApiError> {
        let operation = "repository.branch_protection.update";
        let unconfirmed = || {
            pm_settings_error(operation, "branch protection identity or requested change was not confirmed; inspect remote state before retrying")
        };
        let branch = params["branch"].as_str().expect("validated branch");
        let mut desired = before.as_object().cloned().ok_or_else(unconfirmed)?;
        if desired
            .remove("repository")
            .as_ref()
            .and_then(Value::as_str)
            != Some(format!("{}/{}", self.owner, self.repo).as_str())
            || desired.remove("branch").as_ref().and_then(Value::as_str) != Some(branch)
        {
            return Err(unconfirmed());
        }
        let mut desired = Value::Object(desired);
        // The authorized snapshot must already be a faithful PUT body.
        if branch_protection_put_body(&put_body_as_protection(&desired)).as_ref() != Some(&desired)
        {
            return Err(unconfirmed());
        }
        for (key, value) in params.as_object().expect("validated params") {
            match key.as_str() {
                "branch" => {}
                "strict" => {
                    let checks = desired["required_status_checks"]
                        .as_object_mut()
                        .ok_or_else(|| {
                            pm_settings_error(
                                operation,
                                "strict requires existing required status checks; add a context with repository.required_checks.update first",
                            )
                        })?;
                    checks.insert("strict".into(), value.clone());
                }
                _ => desired[key] = value.clone(),
            }
        }
        let path = format!(
            "/repos/{}/{}/branches/{branch}/protection",
            self.owner, self.repo
        );
        let response = self.rest_put(&path, desired.clone())?;
        let value: Value = serde_json::from_str(&response.body).map_err(|_| unconfirmed())?;
        let actual = branch_protection_put_body(&value).ok_or_else(unconfirmed)?;
        if actual != desired {
            return Err(unconfirmed());
        }
        let mut after = actual;
        after["repository"] = format!("{}/{}", self.owner, self.repo).into();
        after["branch"] = branch.into();
        Ok(after)
    }

    /// The id GitHub's REST writes name an Issue by, which is not its number.
    fn resolve_issue_id(&self, number: IssueNumber, operation: &str) -> Result<u64, ApiError> {
        self.admit(&REST_BUDGET_ARGS)?;
        self.settle(
            &REST_BUDGET_ARGS,
            (|| {
                let response = self
                    .transport
                    .execute(HttpRequest {
                        method: HttpMethod::Get,
                        url: format!(
                            "{}/repos/{}/{}/issues/{}",
                            self.rest_base, self.owner, self.repo, number.0
                        ),
                        headers: self.auth_headers(),
                        body: None,
                    })
                    .map_err(|error| ApiError::Network(error.to_string()))?;
                if response.status == 404 {
                    return Err(ApiError::NotFound(number));
                }
                check_status(&response)?;
                let issue = parse_owner_json(&response.body, operation)?;
                if !issue["pull_request"].is_null() {
                    return Err(ApiError::PullRequestInsteadOfIssue(number));
                }
                let id = required_u64(&issue, "id", operation)?;
                if id == 0 || issue["number"].as_u64() != Some(number.0) {
                    return Err(ApiError::Parse {
                        operation: operation.into(),
                        message: format!("invalid identity for {number}"),
                    });
                }
                Ok(id)
            })(),
        )
    }

    fn rest_put(&self, path: &str, body: Value) -> Result<HttpResponse, ApiError> {
        self.admit(&REST_BUDGET_ARGS)?;
        self.settle(
            &REST_BUDGET_ARGS,
            (|| {
                let mut headers = self.auth_headers();
                headers.push(("Content-Type".into(), "application/json".into()));
                let response = self
                    .transport
                    .execute(HttpRequest {
                        method: HttpMethod::Put,
                        url: format!("{}{}", self.rest_base, path),
                        headers,
                        body: Some(body.to_string()),
                    })
                    .map_err(|error| ApiError::Network(error.to_string()))?;
                check_status(&response)?;
                Ok(response)
            })(),
        )
    }

    fn auth_headers(&self) -> Vec<(String, String)> {
        vec![
            (
                "Authorization".to_string(),
                format!("Bearer {}", self.token),
            ),
            (
                "Accept".to_string(),
                "application/vnd.github+json".to_string(),
            ),
            ("X-GitHub-Api-Version".to_string(), "2022-11-28".to_string()),
            ("User-Agent".to_string(), "gwt-github/0.1".to_string()),
        ]
    }

    fn rest_patch(&self, path: &str, body: Value) -> Result<HttpResponse, ApiError> {
        self.admit(&REST_BUDGET_ARGS)?;
        self.settle(&REST_BUDGET_ARGS, self.rest_patch_unbudgeted(path, body))
    }

    fn rest_patch_unbudgeted(&self, path: &str, body: Value) -> Result<HttpResponse, ApiError> {
        let mut headers = self.auth_headers();
        headers.push(("Content-Type".to_string(), "application/json".to_string()));
        let resp = self
            .transport
            .execute(HttpRequest {
                method: HttpMethod::Patch,
                url: format!("{}{}", self.rest_base, path),
                headers,
                body: Some(body.to_string()),
            })
            .map_err(|e| ApiError::Network(e.to_string()))?;
        check_status(&resp)?;
        Ok(resp)
    }

    fn rest_post(&self, path: &str, body: Value) -> Result<HttpResponse, ApiError> {
        self.admit(&REST_BUDGET_ARGS)?;
        self.settle(&REST_BUDGET_ARGS, self.rest_post_unbudgeted(path, body))
    }

    fn rest_post_unbudgeted(&self, path: &str, body: Value) -> Result<HttpResponse, ApiError> {
        let mut headers = self.auth_headers();
        headers.push(("Content-Type".to_string(), "application/json".to_string()));
        let resp = self
            .transport
            .execute(HttpRequest {
                method: HttpMethod::Post,
                url: format!("{}{}", self.rest_base, path),
                headers,
                body: Some(body.to_string()),
            })
            .map_err(|e| ApiError::Network(e.to_string()))?;
        check_status(&resp)?;
        Ok(resp)
    }

    fn rest_get(&self, path: &str) -> Result<HttpResponse, ApiError> {
        self.admit(&REST_BUDGET_ARGS)?;
        self.settle(
            &REST_BUDGET_ARGS,
            self.rest_unbudgeted(HttpMethod::Get, path, None),
        )
    }

    fn rest_delete(&self, path: &str, body: Option<Value>) -> Result<HttpResponse, ApiError> {
        self.admit(&REST_BUDGET_ARGS)?;
        self.settle(
            &REST_BUDGET_ARGS,
            self.rest_unbudgeted(HttpMethod::Delete, path, body),
        )
    }

    fn rest_unbudgeted(
        &self,
        method: HttpMethod,
        path: &str,
        body: Option<Value>,
    ) -> Result<HttpResponse, ApiError> {
        let mut headers = self.auth_headers();
        if body.is_some() {
            headers.push(("Content-Type".to_string(), "application/json".to_string()));
        }
        let resp = self
            .transport
            .execute(HttpRequest {
                method,
                url: format!("{}{}", self.rest_base, path),
                headers,
                body: body.map(|body| body.to_string()),
            })
            .map_err(|e| ApiError::Network(e.to_string()))?;
        check_status(&resp)?;
        Ok(resp)
    }

    fn graphql(&self, query: &str, variables: Value) -> Result<Value, ApiError> {
        self.graphql_for(None, query, variables)
    }

    /// [`Self::graphql`] with the calling feature named in the budget
    /// breakdown, so its share of the points stays readable on its own.
    fn graphql_for(
        &self,
        caller: Option<&str>,
        query: &str,
        variables: Value,
    ) -> Result<Value, ApiError> {
        let source = http_source_for(&GRAPHQL_BUDGET_ARGS, caller);
        self.admit_from(&GRAPHQL_BUDGET_ARGS, &source)?;
        let result = self.graphql_unbudgeted(query, variables);
        self.settle_graphql(&source, result)
    }

    /// [`Self::settle`] for a GraphQL call admitted under `source`.
    fn settle_graphql(
        &self,
        source: &str,
        result: Result<Value, ApiError>,
    ) -> Result<Value, ApiError> {
        if let (Ok(value), Some((budget, _))) = (&result, &self.budget) {
            // SPEC #4093 FR-001: settle the points the query cost and refresh
            // the window from the same response.
            if let Some(rate_limit) = gwt_core::github_budget::parse_graphql_rate_limit(value) {
                budget.record_graphql_response(source, &rate_limit, SystemTime::now().into());
            }
        }
        self.settle(&GRAPHQL_BUDGET_ARGS, result)
    }

    fn graphql_unbudgeted(&self, query: &str, variables: Value) -> Result<Value, ApiError> {
        let mut headers = self.auth_headers();
        headers.push(("Content-Type".to_string(), "application/json".to_string()));
        let payload = json!({
            "query": query,
            "variables": variables,
        });
        let resp = self
            .transport
            .execute(HttpRequest {
                method: HttpMethod::Post,
                url: self.graphql_url.clone(),
                headers,
                body: Some(payload.to_string()),
            })
            .map_err(|e| ApiError::Network(e.to_string()))?;
        check_status(&resp)?;
        let value: Value = serde_json::from_str(&resp.body)
            .map_err(|e| ApiError::Unexpected(format!("graphql json: {e}")))?;
        if let Some(errs) = value.get("errors").filter(|errors| !errors.is_null()) {
            // These numbered reads use the shared Issue/PR namespace. Only
            // a NOT_FOUND at that exact resource path proves absence;
            // permission, rate-limit and other GraphQL failures stay intact.
            if matches!(
                query,
                FETCH_ISSUE_QUERY | FETCH_ISSUE_UPDATED_AT_QUERY | FETCH_ISSUE_PLACEMENT_QUERY
            ) && errs.as_array().is_some_and(|errors| {
                !errors.is_empty()
                    && errors.iter().all(|error| {
                        error["type"] == "NOT_FOUND"
                            && error["path"] == json!(["repository", "issue"])
                    })
            }) {
                if let Some(number) = variables["number"].as_u64() {
                    return Err(ApiError::NotFound(IssueNumber(number)));
                }
            }
            if query == board_topics::TOPIC_DELTA
                && errs.as_array().is_some_and(|errors| {
                    !errors.is_empty()
                        && errors.iter().all(|error| {
                            error["type"] == "NOT_FOUND"
                                && error["path"] == json!(["repository", "discussion"])
                        })
                })
            {
                return Ok(value);
            }
            // Issue #3928: GitHub answers a secondary rate limit with HTTP 200
            // and a `RATE_LIMIT` entry in the response body, so a status-only
            // check sees a healthy call. Classifying it here — the way the
            // owner-request path above already does — is what turns it into
            // `RateLimited` instead of an opaque `Unexpected`, which is what a
            // caller needs to back off instead of retrying straight into the
            // same limit.
            return Err(graphql_error(&resp, errs, "graphql query"));
        }
        Ok(value)
    }

    fn execute_owner_request(
        &self,
        request: HttpRequest,
        deadline: &ResolutionDeadline,
        operation: &str,
    ) -> Result<HttpResponse, ApiError> {
        deadline.remaining(operation)?;
        let response = self
            .transport
            .execute_with_deadline(request, deadline)
            .map_err(|error| match error {
                HttpError::PreSubmitTimeout(_) | HttpError::Timeout(_) => ApiError::Timeout {
                    operation: operation.to_string(),
                },
                HttpError::PreSubmitTransport(message) | HttpError::Transport(message) => {
                    ApiError::Network(message)
                }
            })?;
        deadline.remaining(operation)?;
        Ok(response)
    }

    fn owner_graphql(
        &self,
        query: &str,
        variables: Value,
        deadline: &ResolutionDeadline,
        operation: &str,
    ) -> Result<Value, ApiError> {
        let source = http_source_for(&GRAPHQL_BUDGET_ARGS, None);
        self.admit_from(&GRAPHQL_BUDGET_ARGS, &source)?;
        let result = self.owner_graphql_unbudgeted(query, variables, deadline, operation);
        self.settle_graphql(&source, result)
    }

    fn owner_graphql_unbudgeted(
        &self,
        query: &str,
        variables: Value,
        deadline: &ResolutionDeadline,
        operation: &str,
    ) -> Result<Value, ApiError> {
        let mut headers = self.auth_headers();
        headers.push(("Content-Type".to_string(), "application/json".to_string()));
        let response = self.execute_owner_request(
            HttpRequest {
                method: HttpMethod::Post,
                url: self.graphql_url.clone(),
                headers,
                body: Some(json!({ "query": query, "variables": variables }).to_string()),
            },
            deadline,
            operation,
        )?;
        check_status(&response)?;
        let value =
            serde_json::from_str::<Value>(&response.body).map_err(|error| ApiError::Parse {
                operation: operation.to_string(),
                message: error.to_string(),
            })?;
        deadline.remaining(operation)?;
        if let Some(errors) = value.get("errors").filter(|errors| !errors.is_null()) {
            return Err(graphql_error(&response, errors, operation));
        }
        Ok(value)
    }

    fn label_rest_mutation(
        &self,
        method: HttpMethod,
        path: &str,
        body: Value,
        operation: &str,
    ) -> OwnerMutationResult<()> {
        self.owner_rest_mutation(
            method,
            path,
            body,
            &ResolutionDeadline::new(Duration::from_secs(5), Duration::from_secs(30)),
            operation,
        )
        .map(|_| ())
    }

    fn owner_rest_mutation(
        &self,
        method: HttpMethod,
        path: &str,
        body: Value,
        deadline: &ResolutionDeadline,
        operation: &str,
    ) -> OwnerMutationResult<HttpResponse> {
        self.admit(&REST_BUDGET_ARGS)
            .map_err(OwnerMutationError::PreSubmit)?;
        match self.owner_rest_mutation_unbudgeted(method, path, body, deadline, operation) {
            Ok(response) => self
                .settle(&REST_BUDGET_ARGS, Ok(response))
                .map_err(OwnerMutationError::PreSubmit),
            Err(OwnerMutationError::PreSubmit(error)) => self
                .settle(&REST_BUDGET_ARGS, Err(error))
                .map_err(OwnerMutationError::PreSubmit),
            Err(OwnerMutationError::RemoteOutcomeUnknown(error)) => self
                .settle(&REST_BUDGET_ARGS, Err(error))
                .map_err(OwnerMutationError::RemoteOutcomeUnknown),
        }
    }

    fn owner_rest_mutation_unbudgeted(
        &self,
        method: HttpMethod,
        path: &str,
        body: Value,
        deadline: &ResolutionDeadline,
        operation: &str,
    ) -> OwnerMutationResult<HttpResponse> {
        deadline
            .remaining(operation)
            .map_err(OwnerMutationError::PreSubmit)?;
        let mut headers = self.auth_headers();
        headers.push(("Content-Type".to_string(), "application/json".to_string()));
        let response = self
            .transport
            .execute_with_deadline(
                HttpRequest {
                    method,
                    url: format!("{}{}", self.rest_base, path),
                    headers,
                    body: Some(body.to_string()),
                },
                deadline,
            )
            .map_err(|error| match error {
                HttpError::PreSubmitTimeout(_) => {
                    OwnerMutationError::PreSubmit(ApiError::Timeout {
                        operation: operation.to_string(),
                    })
                }
                HttpError::PreSubmitTransport(message) => {
                    OwnerMutationError::PreSubmit(ApiError::Network(message))
                }
                HttpError::Timeout(_) => {
                    OwnerMutationError::RemoteOutcomeUnknown(ApiError::Timeout {
                        operation: operation.to_string(),
                    })
                }
                HttpError::Transport(message) => {
                    OwnerMutationError::RemoteOutcomeUnknown(ApiError::Network(message))
                }
            })?;
        deadline
            .remaining(operation)
            .map_err(OwnerMutationError::RemoteOutcomeUnknown)?;
        check_status(&response).map_err(|error| {
            if response.status >= 500 {
                OwnerMutationError::RemoteOutcomeUnknown(error)
            } else {
                OwnerMutationError::PreSubmit(error)
            }
        })?;
        Ok(response)
    }

    fn owner_rest_optional(
        &self,
        path: &str,
        deadline: &ResolutionDeadline,
        operation: &str,
    ) -> Result<Option<HttpResponse>, ApiError> {
        self.admit(&REST_BUDGET_ARGS)?;
        self.settle(
            &REST_BUDGET_ARGS,
            self.owner_rest_optional_unbudgeted(path, deadline, operation),
        )
    }

    fn owner_rest_optional_unbudgeted(
        &self,
        path: &str,
        deadline: &ResolutionDeadline,
        operation: &str,
    ) -> Result<Option<HttpResponse>, ApiError> {
        let response = self.execute_owner_request(
            HttpRequest {
                method: HttpMethod::Get,
                url: format!("{}{}", self.rest_base, path),
                headers: self.auth_headers(),
                body: None,
            },
            deadline,
            operation,
        )?;
        if response.status == 404 {
            return Ok(None);
        }
        check_status(&response)?;
        Ok(Some(response))
    }
}

// ---------------------------------------------------------------------------
// Status / parsing helpers
// ---------------------------------------------------------------------------

fn validate_status_checks_patch(settings: &Value) -> Result<(), ApiError> {
    let invalid = || ApiError::Parse {
        operation: "update required status checks".into(),
        message: "only strict:boolean and checks:[{context:string, app_id:integer}] are permitted"
            .into(),
    };
    let fields = settings.as_object().ok_or_else(invalid)?;
    if fields.is_empty()
        || fields
            .keys()
            .any(|key| !matches!(key.as_str(), "strict" | "checks"))
        || fields
            .get("strict")
            .is_some_and(|value| !value.is_boolean())
    {
        return Err(invalid());
    }
    if let Some(checks) = fields.get("checks") {
        for check in checks.as_array().ok_or_else(invalid)? {
            let check = check.as_object().ok_or_else(invalid)?;
            if check
                .keys()
                .any(|key| !matches!(key.as_str(), "context" | "app_id"))
                || check
                    .get("context")
                    .and_then(Value::as_str)
                    .is_none_or(|value| value.trim().is_empty())
                || check
                    .get("app_id")
                    .is_some_and(|value| value.as_i64().is_none_or(|id| id < -1))
            {
                return Err(invalid());
            }
        }
    }
    Ok(())
}

fn parse_status_checks_response(body: &str) -> Result<Value, ApiError> {
    serde_json::from_str::<Value>(body)
        .ok()
        .filter(Value::is_object)
        .ok_or_else(|| ApiError::Parse {
            operation: "required status checks".into(),
            message: "required status checks response must be a JSON object".into(),
        })
}

fn sanitize_workflow_error(error: ApiError) -> ApiError {
    match error {
        error
        @ (ApiError::RateLimited { .. } | ApiError::Unauthorized | ApiError::BodyTooLarge) => error,
        ApiError::PermissionDenied { .. } => ApiError::PermissionDenied {
            message: "GitHub workflow access is forbidden".into(),
        },
        ApiError::Network(_) => ApiError::Network("GitHub workflow request failed".into()),
        _ => ApiError::Unexpected("GitHub workflow request was rejected".into()),
    }
}

fn diagnostic_invalid() -> ApiError {
    ApiError::Unexpected("GitHub diagnostic evidence is invalid or incomplete".into())
}

fn valid_diagnostic_commit(commit: &str) -> bool {
    commit.len() == 40
        && commit
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn diagnostic_artifact_host(url: &reqwest::Url) -> bool {
    let host = url.host_str().unwrap_or_default();
    let storage = host
        .strip_prefix("productionresultssa")
        .and_then(|host| host.strip_suffix(".blob.core.windows.net"))
        .is_some_and(|account| {
            !account.is_empty()
                && account.len() <= 5
                && account.bytes().all(|byte| byte.is_ascii_digit())
        });
    url.scheme() == "https"
        && url.port_or_known_default() == Some(443)
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && (host == "results-receiver.actions.githubusercontent.com" || storage)
}

fn http_source_for(args: &[&str], caller: Option<&str>) -> String {
    let source = gwt_core::github_budget::http_source(args);
    match caller {
        Some(caller) => format!("{source} [{caller}]"),
        None => source,
    }
}

fn check_status(resp: &HttpResponse) -> Result<(), ApiError> {
    let lowercase_body = resp.body.to_ascii_lowercase();
    let retry_after = rate_limit_retry_after(resp);
    match resp.status {
        200..=299 => Ok(()),
        _ if response_header(resp, "x-ratelimit-remaining") == Some("0") => {
            Err(ApiError::RateLimited { retry_after })
        }
        429 => Err(ApiError::RateLimited { retry_after }),
        401 | 403 if lowercase_body.contains("rate limit") => {
            Err(ApiError::RateLimited { retry_after })
        }
        401 => Err(ApiError::Unauthorized),
        // SPEC-3214 FR-011: keep the GitHub reason (e.g. personal repo
        // restrictions) instead of flattening every 403 into RateLimited.
        403 => Err(ApiError::PermissionDenied {
            message: github_error_message(&resp.body),
        }),
        404 => Err(ApiError::Unexpected(format!(
            "not found: {}",
            github_error_message(&resp.body)
        ))),
        422 if resp.body.contains("is too long") || resp.body.contains("body is too long") => {
            Err(ApiError::BodyTooLarge)
        }
        422 => Err(ApiError::Unexpected(format!("422: {}", resp.body))),
        status @ 500..=599 => Err(ApiError::Network(format!(
            "GitHub service returned HTTP {status}"
        ))),
        status => Err(ApiError::Unexpected(format!(
            "HTTP {status}: {}",
            resp.body
        ))),
    }
}

fn response_header<'a>(response: &'a HttpResponse, name: &str) -> Option<&'a str> {
    response
        .headers
        .iter()
        .find(|(header, _)| header.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

/// Seconds until GitHub accepts calls again, when a refusal says so.
fn rate_limit_retry_after(response: &HttpResponse) -> Option<u64> {
    if let Some(secs) = response_header(response, "retry-after").and_then(|v| v.parse().ok()) {
        return Some(secs);
    }
    // With budget left the refusal is a secondary limit, which the hourly
    // reset does not describe.
    if response_header(response, "x-ratelimit-remaining") != Some("0") {
        return None;
    }
    let reset: u64 = response_header(response, "x-ratelimit-reset")?
        .parse()
        .ok()?;
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .ok()?
        .as_secs();
    reset
        .checked_sub(now)
        .filter(|secs| *secs > 0)
        .map(|secs| secs.min(RATE_LIMIT_WINDOW_SECS))
}

/// [`classify_graphql_errors`] for a whole response: GraphQL refuses with HTTP
/// 200, so the reset is only in the headers.
fn graphql_error(response: &HttpResponse, errors: &Value, operation: &str) -> ApiError {
    match classify_graphql_errors(errors, operation) {
        ApiError::RateLimited { .. } => ApiError::RateLimited {
            retry_after: rate_limit_retry_after(response),
        },
        error => error,
    }
}

fn classify_graphql_errors(errors: &Value, operation: &str) -> ApiError {
    let error_entries = errors.as_array().map(Vec::as_slice).unwrap_or_default();
    let codes = error_entries
        .iter()
        .flat_map(|error| {
            [
                error.pointer("/extensions/type"),
                error.pointer("/extensions/code"),
                error.get("type"),
                error.get("code"),
            ]
        })
        .flatten()
        .filter_map(Value::as_str)
        .map(|code| code.to_ascii_uppercase())
        .collect::<Vec<_>>();
    let messages = error_entries
        .iter()
        .filter_map(|error| error.get("message").and_then(Value::as_str))
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>();
    if codes
        .iter()
        .any(|code| matches!(code.as_str(), "RATE_LIMITED" | "RATE_LIMIT"))
        || messages
            .iter()
            .any(|message| message.contains("rate limit"))
    {
        return ApiError::RateLimited { retry_after: None };
    }
    if codes
        .iter()
        .any(|code| matches!(code.as_str(), "UNAUTHORIZED" | "UNAUTHENTICATED"))
    {
        return ApiError::Unauthorized;
    }
    if codes.iter().any(|code| code == "FORBIDDEN") {
        return ApiError::PermissionDenied {
            message: "GitHub GraphQL access forbidden".to_string(),
        };
    }
    ApiError::Parse {
        operation: operation.to_string(),
        message: "GitHub GraphQL returned an unclassified error".to_string(),
    }
}

/// Extract the `message` field from a GitHub error body, falling back to the
/// raw body so no reason is ever dropped.
fn github_error_message(body: &str) -> String {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|value| {
            value
                .get("message")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| body.to_string())
}

fn validate_loopback_endpoint(endpoint: &str) -> Result<(), ApiError> {
    let parsed = reqwest::Url::parse(endpoint).map_err(|error| ApiError::TestOverrideRejected {
        reason: format!("invalid endpoint: {error}"),
    })?;
    let valid_scheme = matches!(parsed.scheme(), "http" | "https");
    let valid_host = matches!(parsed.host_str(), Some("localhost" | "127.0.0.1" | "::1"));
    let no_credentials = parsed.username().is_empty() && parsed.password().is_none();
    if !valid_scheme
        || !valid_host
        || !no_credentials
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(ApiError::TestOverrideRejected {
            reason: "endpoint must be credential-free loopback HTTP(S) without query or fragment"
                .to_string(),
        });
    }
    Ok(())
}

/// The token of the person's signed-in `gh`. Blocking. The caller must not log
/// it or hand it to anything but GitHub.
pub fn gh_auth_token() -> Result<String, ApiError> {
    resolve_gh_token(OsStr::new("gh"), None)
}

/// `repository` says which project the token is for, because an agent's own
/// GitHub App has a token for each one.
fn gh_token_options(repository: Option<&str>) -> gwt_core::process_console::SpawnOptions {
    let options =
        gwt_core::process_console::SpawnOptions::new("gh auth token").forward_output(false);
    match repository {
        Some(repository) => options.github_repository(repository),
        None => options,
    }
}

fn resolve_gh_token(program: &OsStr, repository: Option<&str>) -> Result<String, ApiError> {
    let hub = gwt_core::process_console::global();
    let output = gwt_core::process_console::spawn_logged_blocking(
        &hub,
        gwt_core::process_console::ProcessKind::Gh,
        program,
        &["auth", "token"],
        gh_token_options(repository),
    )
    .map_err(|e| ApiError::Network(format!("gh auth token: {e}")))?;
    if !output.success() {
        return Err(ApiError::Unauthorized);
    }
    let token = output.stdout.trim().to_string();
    if token.is_empty() {
        return Err(ApiError::Unauthorized);
    }
    Ok(token)
}

fn noninteractive_token(
    mut lookup: impl FnMut(&'static str) -> Option<String>,
) -> Result<String, ApiError> {
    ["GH_TOKEN", "GITHUB_TOKEN"]
        .into_iter()
        .filter_map(&mut lookup)
        .find(|token| !token.trim().is_empty())
        .ok_or(ApiError::Unauthorized)
}

fn resolve_gh_token_with_deadline(
    program: &OsStr,
    repository: Option<&str>,
    deadline: &ResolutionDeadline,
) -> Result<String, ApiError> {
    deadline.remaining("gh auth token")?;
    let hub = gwt_core::process_console::global();
    let output = gwt_core::process_console::spawn_logged_blocking_with_deadline(
        &hub,
        gwt_core::process_console::ProcessKind::Gh,
        program,
        &["auth", "token"],
        gh_token_options(repository),
        deadline.expires_at(),
    )
    .map_err(|error| {
        if error.kind() == std::io::ErrorKind::TimedOut {
            ApiError::Timeout {
                operation: "gh auth token".to_string(),
            }
        } else {
            ApiError::Network(format!("gh auth token: {error}"))
        }
    })?;
    if !output.success() {
        return Err(ApiError::Unauthorized);
    }
    let token = output.stdout.trim().to_string();
    if token.is_empty() {
        return Err(ApiError::Unauthorized);
    }
    Ok(token)
}

#[cfg(test)]
mod transport_tests {
    #[test]
    fn unattended_auth_uses_only_existing_environment_credentials() {
        let mut consulted = Vec::new();
        assert!(matches!(
            super::noninteractive_token(|name| {
                consulted.push(name);
                None
            }),
            Err(crate::client::ApiError::Unauthorized)
        ));
        assert_eq!(consulted, ["GH_TOKEN", "GITHUB_TOKEN"]);
        assert_eq!(
            super::noninteractive_token(
                |name| (name == "GITHUB_TOKEN").then(|| "dummy-fallback".into())
            )
            .unwrap(),
            "dummy-fallback"
        );
        assert_eq!(
            super::noninteractive_token(|name| {
                assert_eq!(name, "GH_TOKEN", "preferred token needs no fallback");
                Some("dummy-preferred".into())
            })
            .unwrap(),
            "dummy-preferred"
        );
    }

    use std::{
        io::Read,
        net::TcpListener,
        sync::Arc,
        thread,
        time::{Duration, Instant},
    };

    use super::{
        issue_generation, HttpError, HttpIssueClient, HttpMethod, HttpRequest, HttpTransport,
        ReqwestTransport, ResolutionDeadline,
    };
    #[cfg(unix)]
    use super::{resolve_gh_token, resolve_gh_token_with_deadline};
    use crate::client::{IssueClient, IssueNumber, OwnerMutationError};

    struct ResponseLossTransport;

    impl HttpTransport for ResponseLossTransport {
        fn execute(&self, _request: HttpRequest) -> Result<super::HttpResponse, HttpError> {
            Err(HttpError::Timeout("response lost".to_string()))
        }

        fn execute_with_deadline(
            &self,
            _request: HttpRequest,
            _deadline: &ResolutionDeadline,
        ) -> Result<super::HttpResponse, HttpError> {
            Err(HttpError::Timeout("response lost".to_string()))
        }
    }

    #[test]
    fn claim_comment_response_loss_is_remote_outcome_unknown() {
        let client = HttpIssueClient::with_transport(
            ResponseLossTransport,
            "token".to_string(),
            "owner",
            "repo",
        );

        let error = client
            .create_comment_mutation(IssueNumber(42), "stable claim marker")
            .expect_err("response loss must not be classified as pre-submit");

        assert!(matches!(error, OwnerMutationError::RemoteOutcomeUnknown(_)));
    }

    /// A loopback endpoint that accepts the request and never answers it. The
    /// server thread ends when the client hangs up, so no response can race
    /// the client's deadline and the test never waits out a fixed delay.
    fn unanswered_loopback_request() -> (HttpRequest, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("loopback listener");
        let address = listener.local_addr().expect("loopback address");
        let server = thread::spawn(move || {
            listener
                .set_nonblocking(true)
                .expect("nonblocking loopback listener");
            // test-hygiene: allow-wall-clock-deadline HANG_GUARD only bounds a client that never connects; the accepted connection decides the verdict.
            let accept_deadline = Instant::now() + gwt_core::deadline_budget::HANG_GUARD;
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error)
                        if error.kind() == std::io::ErrorKind::WouldBlock
                            // test-hygiene: allow-wall-clock-deadline Reads the hang guard declared above.
                            && Instant::now() < accept_deadline =>
                    {
                        // test-hygiene: allow-short-duration polling interval inside the accept deadline loop; no assertion reads it
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("loopback request failed: {error}"),
                }
            };
            // BSD-derived hosts hand the listener's nonblocking mode to the
            // accepted socket; the hangup below is observed with blocking reads.
            stream
                .set_nonblocking(false)
                .expect("blocking loopback stream");
            stream
                .set_read_timeout(Some(gwt_core::deadline_budget::HANG_GUARD))
                .expect("loopback hang guard");
            let mut request = [0_u8; 1024];
            while matches!(stream.read(&mut request), Ok(read) if read > 0) {}
        });
        let request = HttpRequest {
            method: HttpMethod::Get,
            url: format!("http://{address}/unanswered"),
            headers: Vec::new(),
            body: None,
        };
        (request, server)
    }

    #[test]
    fn reqwest_transport_reuses_prebuilt_clients_by_connect_timeout_profile() {
        let transport = ReqwestTransport::new().expect("transport");
        let standard = ResolutionDeadline::new(Duration::from_secs(5), Duration::from_secs(30));
        let strict = ResolutionDeadline::new(Duration::from_secs(3), Duration::from_secs(30));

        let first = transport
            .deadline_client(&standard)
            .expect("standard client");
        let second = transport
            .deadline_client(&standard)
            .expect("reused standard client");
        let strict = transport.deadline_client(&strict).expect("strict client");

        assert!(Arc::ptr_eq(&first, &second));
        assert!(!Arc::ptr_eq(&first, &strict));
    }

    #[test]
    fn reqwest_transport_does_not_expand_noncanonical_connect_caps() {
        let transport = ReqwestTransport::new().expect("transport");
        let one_second = ResolutionDeadline::new(Duration::from_secs(1), Duration::from_secs(30));
        let strict = ResolutionDeadline::new(Duration::from_secs(3), Duration::from_secs(30));

        let one_second = transport
            .deadline_client(&one_second)
            .expect("one-second client");
        let strict = transport.deadline_client(&strict).expect("strict client");

        assert!(
            !Arc::ptr_eq(&one_second, &strict),
            "a one-second cap must not reuse the three-second client"
        );
    }

    #[test]
    fn reqwest_builder_failures_are_known_pre_submit() {
        let transport = ReqwestTransport::new().expect("transport");
        let deadline = ResolutionDeadline::new(Duration::from_secs(1), Duration::from_secs(5));
        let request = HttpRequest {
            method: HttpMethod::Get,
            url: "://invalid-url".to_string(),
            headers: Vec::new(),
            body: None,
        };

        let error = transport
            .execute_with_deadline(request, &deadline)
            .expect_err("invalid URL must fail before submission");

        assert!(
            matches!(error, HttpError::PreSubmitTransport(_)),
            "{error:?}"
        );
    }

    #[test]
    fn reqwest_execute_stops_delayed_loopback_response_at_scoped_deadline() {
        let (request, server) = unanswered_loopback_request();
        let transport = ReqwestTransport::new().expect("transport");
        let started = Instant::now();
        let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
            started + Duration::from_millis(200),
        );

        let result = transport.execute(request);
        let elapsed = started.elapsed();
        server.join().expect("unanswered loopback server");
        let error = result.expect_err("scoped deadline must stop an unanswered request");

        assert!(matches!(error, HttpError::Timeout(_)), "{error:?}");
        assert!(
            // test-hygiene: allow-wall-clock-deadline Discriminator, not latency: a request that ignores the scoped 200ms deadline also times out, but only at reqwest's 30s default; both report Timeout and no event exposes which fired.
            elapsed < Duration::from_secs(15),
            "request outlived the scoped deadline: {elapsed:?}"
        );
    }

    #[test]
    fn reqwest_execute_rejects_expired_scoped_deadline_before_submission() {
        let transport = ReqwestTransport::new().expect("transport");
        // A deadline at the captured instant is already expired: the monotonic
        // operation clock can only reach or pass it before the pre-submit check.
        let _deadline =
            gwt_core::operation_deadline::ScopedOperationDeadline::enter(Instant::now());

        let error = transport
            .execute(HttpRequest {
                method: HttpMethod::Get,
                url: "://invalid-url".to_string(),
                headers: Vec::new(),
                body: None,
            })
            .expect_err("expired scoped deadline must reject before submission");

        assert!(matches!(error, HttpError::PreSubmitTimeout(_)), "{error:?}");
    }

    #[test]
    fn reqwest_execute_with_deadline_uses_earlier_scoped_deadline() {
        let (request, server) = unanswered_loopback_request();
        let transport = ReqwestTransport::new().expect("transport");
        let explicit = ResolutionDeadline::new(Duration::from_secs(1), Duration::from_secs(60));
        let started = Instant::now();
        let _ambient = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
            started + Duration::from_millis(200),
        );

        let error = transport
            .execute_with_deadline(request, &explicit)
            .expect_err("earlier scoped deadline must stop an unanswered request");
        let elapsed = started.elapsed();
        server.join().expect("unanswered loopback server");

        assert!(matches!(error, HttpError::Timeout(_)), "{error:?}");
        assert!(
            // test-hygiene: allow-wall-clock-deadline Discriminator, not latency: a request that follows the explicit 60s deadline instead of the earlier scoped 200ms one also reports Timeout; no event exposes which fired.
            elapsed < Duration::from_secs(15),
            "explicit deadline outlived the earlier scoped deadline: {elapsed:?}"
        );
    }

    #[test]
    fn corpus_generation_rejects_an_expired_absolute_deadline() {
        let deadline = ResolutionDeadline::at(
            // test-hygiene: allow-wall-clock-deadline An already-expired instant exercises the real expiry comparison; nothing waits on it.
            std::time::Instant::now() - Duration::from_secs(1),
            Duration::from_secs(1),
        );

        let error = issue_generation(&[], &deadline, "owner corpus generation")
            .expect_err("expired generation must stop");

        assert!(matches!(error, super::ApiError::Timeout { .. }));
    }

    #[cfg(unix)]
    #[test]
    fn stalled_gh_auth_is_terminated_at_the_absolute_deadline() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().expect("fake gh directory");
        let executable = directory.path().join("gh");
        std::fs::write(
            &executable,
            "#!/bin/sh\n/bin/sleep 60\nprintf 'late-token\\n'\n",
        )
        .expect("fake gh script");
        let mut permissions = std::fs::metadata(&executable)
            .expect("fake gh metadata")
            .permissions();
        permissions.set_mode(0o700);
        std::fs::set_permissions(&executable, permissions).expect("fake gh permissions");

        let started = Instant::now();
        let deadline =
            ResolutionDeadline::new(Duration::from_millis(100), Duration::from_millis(150));
        let result = resolve_gh_token_with_deadline(executable.as_os_str(), None, &deadline);

        let error = match result {
            Err(error) => error,
            Ok(_) => panic!("stalled auth must fail"),
        };
        assert!(matches!(error, super::ApiError::Timeout { .. }));
        // test-hygiene: allow-wall-clock-deadline Discriminator, not latency: a wait that reports Timeout only after the stalled child's own 60s exit cannot return before 30s; no event exposes which happened.
        assert!(started.elapsed() < Duration::from_secs(30));
    }

    #[cfg(unix)]
    #[test]
    fn gh_auth_token_stdout_is_capture_only_for_both_paths() {
        use std::os::unix::fs::PermissionsExt;

        let fake_bin = tempfile::tempdir().expect("fake bin");
        let fake_gh = fake_bin.path().join("gh");
        let secret = "unstructured-secret-value-without-known-prefix-92731";
        std::fs::write(&fake_gh, format!("#!/bin/sh\nprintf '%s\\n' '{secret}'\n"))
            .expect("write fake gh");
        std::fs::set_permissions(&fake_gh, std::fs::Permissions::from_mode(0o755))
            .expect("make fake gh executable");
        let program = fake_gh.as_os_str();
        let installed_hub = gwt_core::process_console::ProcessConsoleHub::new();
        let _ = gwt_core::process_console::set_global(installed_hub);
        let hub = gwt_core::process_console::global();

        assert_eq!(
            resolve_gh_token(program, None).expect("normal token"),
            secret
        );
        let deadline = ResolutionDeadline::new(Duration::from_millis(100), Duration::from_secs(1));
        assert_eq!(
            resolve_gh_token_with_deadline(program, None, &deadline).expect("deadline token"),
            secret
        );

        let leaked = hub
            .snapshot_kind(gwt_core::process_console::ProcessKind::Gh)
            .into_iter()
            .any(|line| line.message.contains(secret));
        assert!(!leaked, "gh auth token stdout reached Process Console");
    }
}

fn has_theme_label(node: &Value) -> bool {
    node["labels"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|label| label["name"].as_str() == Some(super::THEME_LABEL))
}

/// A theme is an Issue that has sub-issues or carries the theme label; any
/// other node yields `None`.
fn parse_theme_issue(node: &Value, repository: &str) -> Option<ThemeIssue> {
    let text = |value: &Value, key: &str| value[key].as_str().unwrap_or_default().to_string();
    let total = node["subIssuesSummary"]["total"].as_u64().unwrap_or(0);
    if total == 0 && !has_theme_label(node) {
        return None;
    }
    let sub_issues = node["subIssues"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|sub| {
            Some(ThemeSubIssue {
                number: IssueNumber(sub["number"].as_u64()?),
                title: text(sub, "title"),
                state: parse_issue_state(sub["state"].as_str().unwrap_or_default()),
                url: text(sub, "url"),
                in_repository: sub["repository"]["nameWithOwner"]
                    .as_str()
                    .is_some_and(|name| name.eq_ignore_ascii_case(repository)),
            })
        })
        .collect();
    Some(ThemeIssue {
        number: IssueNumber(node["number"].as_u64()?),
        title: text(node, "title"),
        body: text(node, "body"),
        url: text(node, "url"),
        sub_issues_total: total,
        sub_issues_completed: node["subIssuesSummary"]["completed"].as_u64().unwrap_or(0),
        sub_issues,
    })
}

fn parse_issue_state(s: &str) -> IssueState {
    match s {
        "CLOSED" | "closed" => IssueState::Closed,
        _ => IssueState::Open,
    }
}

fn parse_graphql_issue(issue: &Value) -> Result<IssueSnapshot, ApiError> {
    let number = issue
        .get("number")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| ApiError::Unexpected("issue.number missing".into()))?;
    let title = issue
        .get("title")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let body = issue
        .get("body")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let state_raw = issue
        .get("state")
        .and_then(|v| v.as_str())
        .unwrap_or("OPEN");
    let state = parse_issue_state(state_raw);
    let updated_at = issue
        .get("updatedAt")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let labels: Vec<String> = issue
        .get("labels")
        .and_then(|l| l.get("nodes"))
        .and_then(|n| n.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.get("name").and_then(|n| n.as_str()).map(String::from))
                .collect()
        })
        .unwrap_or_default();
    let comments: Vec<CommentSnapshot> = issue
        .get("comments")
        .and_then(|c| c.get("nodes"))
        .and_then(|n| n.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| {
                    let id = v.get("databaseId").and_then(serde_json::Value::as_u64)?;
                    let body = v
                        .get("body")
                        .and_then(|b| b.as_str())
                        .unwrap_or_default()
                        .to_string();
                    let updated = v
                        .get("updatedAt")
                        .and_then(|u| u.as_str())
                        .unwrap_or_default()
                        .to_string();
                    Some(CommentSnapshot {
                        id: CommentId(id),
                        body,
                        updated_at: UpdatedAt(updated),
                        origin: CommentOrigin::from_json(v),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(IssueSnapshot {
        number: IssueNumber(number),
        author_login: graphql_author_login(issue),
        title,
        body,
        labels,
        state,
        updated_at: UpdatedAt(updated_at),
        comments,
    })
}

fn parse_rest_issue(json: &Value) -> Result<IssueSnapshot, ApiError> {
    let number = json
        .get("number")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| ApiError::Unexpected("issue.number missing".into()))?;
    let title = json
        .get("title")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let body = json
        .get("body")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let state = json
        .get("state")
        .and_then(|v| v.as_str())
        .map(parse_issue_state)
        .unwrap_or(IssueState::Open);
    let updated_at = json
        .get("updated_at")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let labels: Vec<String> = json
        .get("labels")
        .and_then(|l| l.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.get("name").and_then(|n| n.as_str()).map(String::from))
                .collect()
        })
        .unwrap_or_default();
    Ok(IssueSnapshot {
        number: IssueNumber(number),
        author_login: json
            .pointer("/user/login")
            .and_then(Value::as_str)
            .filter(|login| !login.is_empty())
            .map(str::to_string),
        title,
        body,
        labels,
        state,
        updated_at: UpdatedAt(updated_at),
        comments: Vec::new(),
    })
}

fn parse_rest_comment(json: &Value) -> Result<CommentSnapshot, ApiError> {
    let id = json
        .get("id")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| ApiError::Unexpected("comment.id missing".into()))?;
    let body = json
        .get("body")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let updated_at = json
        .get("updated_at")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    Ok(CommentSnapshot {
        id: CommentId(id),
        body,
        updated_at: UpdatedAt(updated_at),
        origin: CommentOrigin::from_json(json),
    })
}

fn parse_owner_issue(
    value: &Value,
    repository: &RepositoryIdentity,
    operation: &str,
    rest_shape: bool,
) -> Result<RepositoryIssue, ApiError> {
    let parse = |message: &str| ApiError::Parse {
        operation: operation.to_string(),
        message: message.to_string(),
    };
    let number = value
        .get("number")
        .and_then(Value::as_u64)
        .ok_or_else(|| parse("issue.number missing"))?;
    let title = value
        .get("title")
        .and_then(Value::as_str)
        .ok_or_else(|| parse("issue.title missing"))?
        .to_string();
    let body = value
        .get("body")
        .and_then(Value::as_str)
        .ok_or_else(|| parse("issue.body missing"))?
        .to_string();
    let state_value = value
        .get("state")
        .and_then(Value::as_str)
        .ok_or_else(|| parse("issue.state missing"))?;
    let state = match state_value {
        "OPEN" | "open" => IssueState::Open,
        "CLOSED" | "closed" => IssueState::Closed,
        _ => return Err(parse("issue.state invalid")),
    };
    let updated_key = if rest_shape {
        "updated_at"
    } else {
        "updatedAt"
    };
    let updated_at = value
        .get(updated_key)
        .and_then(Value::as_str)
        .ok_or_else(|| parse("issue.updated_at missing"))?
        .to_string();
    let labels_value = value
        .get("labels")
        .ok_or_else(|| parse("issue.labels missing"))?;
    let label_nodes = if rest_shape {
        labels_value.as_array()
    } else {
        labels_value.get("nodes").and_then(Value::as_array)
    }
    .ok_or_else(|| parse("issue.labels invalid"))?;
    if !rest_shape {
        let total_count = labels_value
            .get("totalCount")
            .and_then(Value::as_u64)
            .ok_or_else(|| ApiError::PartialPage {
                operation: operation.to_string(),
                completed_pages: 0,
            })?;
        if total_count != label_nodes.len() as u64 {
            return Err(ApiError::PartialPage {
                operation: operation.to_string(),
                completed_pages: 0,
            });
        }
    }
    let mut labels = Vec::with_capacity(label_nodes.len());
    for label in label_nodes {
        labels.push(
            label
                .get("name")
                .and_then(Value::as_str)
                .ok_or_else(|| parse("issue label name missing"))?
                .to_string(),
        );
    }
    labels.sort();
    let kind = if crate::body::is_spec_body(&body) {
        RepositoryIssueKind::Spec
    } else {
        RepositoryIssueKind::Plain
    };
    Ok(RepositoryIssue {
        repository: repository.clone(),
        number: IssueNumber(number),
        title,
        body,
        labels,
        state,
        kind,
        updated_at: UpdatedAt(updated_at),
    })
}

fn parse_owner_comment(value: &Value, operation: &str) -> Result<RepositoryComment, ApiError> {
    let parse = |message: &str| ApiError::Parse {
        operation: operation.to_string(),
        message: message.to_string(),
    };
    let id = value
        .get("databaseId")
        .or_else(|| value.get("id"))
        .and_then(Value::as_u64)
        .ok_or_else(|| parse("comment id missing"))?;
    if id == 0 {
        return Err(parse("comment id must be positive"));
    }
    let body = value
        .get("body")
        .and_then(Value::as_str)
        .ok_or_else(|| parse("comment body missing"))?
        .to_string();
    let updated_at = value
        .get("updatedAt")
        .or_else(|| value.get("updated_at"))
        .and_then(Value::as_str)
        .ok_or_else(|| parse("comment updated_at missing"))?
        .to_string();
    if UtcTimestamp::parse_rfc3339(&updated_at).is_none() {
        return Err(parse("comment updated_at is not RFC3339"));
    }
    let author = value
        .get("author")
        .or_else(|| value.get("user"))
        .and_then(Value::as_object);
    let author_login = author
        .and_then(|author| author.get("login"))
        .and_then(Value::as_str)
        .filter(|login| !login.is_empty())
        .map(str::to_string);
    let author_type = author
        .and_then(|author| author.get("__typename").or_else(|| author.get("type")))
        .and_then(Value::as_str)
        .map(|actor_type| match actor_type {
            "User" => RepositoryActorType::User,
            "Bot" => RepositoryActorType::Bot,
            "Organization" => RepositoryActorType::Organization,
            "Mannequin" => RepositoryActorType::Mannequin,
            "EnterpriseUserAccount" => RepositoryActorType::EnterpriseUserAccount,
            other => RepositoryActorType::Unknown(other.to_string()),
        });
    let author_association = value
        .get("authorAssociation")
        .or_else(|| value.get("author_association"))
        .and_then(Value::as_str)
        .map(|association| match association {
            "OWNER" => RepositoryAuthorAssociation::Owner,
            "MEMBER" => RepositoryAuthorAssociation::Member,
            "COLLABORATOR" => RepositoryAuthorAssociation::Collaborator,
            "CONTRIBUTOR" => RepositoryAuthorAssociation::Contributor,
            "FIRST_TIMER" => RepositoryAuthorAssociation::FirstTimer,
            "FIRST_TIME_CONTRIBUTOR" => RepositoryAuthorAssociation::FirstTimeContributor,
            "MANNEQUIN" => RepositoryAuthorAssociation::Mannequin,
            "NONE" => RepositoryAuthorAssociation::None,
            other => RepositoryAuthorAssociation::Unknown(other.to_string()),
        });
    Ok(RepositoryComment {
        id: CommentId(id),
        body,
        updated_at: UpdatedAt(updated_at),
        author_login,
        author_type,
        author_association,
    })
}

fn complete_generation(
    domain: &str,
    rows: Vec<String>,
    deadline: &ResolutionDeadline,
    operation: &str,
) -> Result<CollectionGeneration, ApiError> {
    let mut sorted_rows = BTreeMap::<String, usize>::new();
    for row in rows {
        deadline.remaining(operation)?;
        *sorted_rows.entry(row).or_default() += 1;
    }
    let mut digest = Sha256::new();
    digest.update((domain.len() as u64).to_be_bytes());
    digest.update(domain.as_bytes());
    for (value, count) in sorted_rows {
        for _ in 0..count {
            deadline.remaining(operation)?;
            digest.update((value.len() as u64).to_be_bytes());
            digest.update(value.as_bytes());
        }
    }
    deadline.remaining(operation)?;
    Ok(CollectionGeneration::new(format!(
        "gen:v1:{}",
        hex::encode(digest.finalize())
    )))
}

fn issue_generation(
    issues: &[RepositoryIssue],
    deadline: &ResolutionDeadline,
    operation: &str,
) -> Result<CollectionGeneration, ApiError> {
    let mut rows = Vec::with_capacity(issues.len());
    for issue in issues {
        deadline.remaining(operation)?;
        rows.push(format!(
            "{}\0{}\0{}\0{}\0{:?}\0{:?}\0{}\0{}",
            issue.repository,
            issue.number.0,
            issue.title,
            issue.body,
            issue.state,
            issue.kind,
            issue.labels.join("\u{1f}"),
            issue.updated_at.0,
        ));
    }
    complete_generation("gwt.owner-corpus.issues.v1", rows, deadline, operation)
}

fn comment_generation(
    comments: &[RepositoryComment],
    deadline: &ResolutionDeadline,
    operation: &str,
) -> Result<CollectionGeneration, ApiError> {
    let mut rows = Vec::with_capacity(comments.len());
    for comment in comments {
        deadline.remaining(operation)?;
        rows.push(format!(
            "{}\0{}\0{}\0{:?}\0{:?}\0{:?}",
            comment.id.0,
            comment.body,
            comment.updated_at.0,
            comment.author_login,
            comment.author_type,
            comment.author_association,
        ));
    }
    complete_generation("gwt.owner-corpus.comments.v1", rows, deadline, operation)
}

fn sort_owner_collection_by_key<T, K: Ord>(
    values: &mut Vec<T>,
    deadline: &ResolutionDeadline,
    operation: &str,
    key: impl Fn(&T) -> K,
) -> Result<(), ApiError> {
    let mut buckets = BTreeMap::<K, Vec<T>>::new();
    for value in std::mem::take(values) {
        deadline.remaining(operation)?;
        buckets.entry(key(&value)).or_default().push(value);
    }
    for (_, mut bucket) in buckets {
        for value in bucket.drain(..) {
            deadline.remaining(operation)?;
            values.push(value);
        }
    }
    Ok(())
}

fn page_connection<'a>(
    value: &'a Value,
    path: &[&str],
    operation: &str,
) -> Result<(&'a [Value], bool, Option<&'a str>), ApiError> {
    let mut current = value;
    for key in path {
        current = current.get(*key).ok_or_else(|| ApiError::Parse {
            operation: operation.to_string(),
            message: format!("{key} missing"),
        })?;
    }
    let nodes = current
        .get("nodes")
        .and_then(Value::as_array)
        .ok_or_else(|| ApiError::Parse {
            operation: operation.to_string(),
            message: "nodes missing".to_string(),
        })?;
    let page_info = current
        .get("pageInfo")
        .ok_or_else(|| ApiError::PartialPage {
            operation: operation.to_string(),
            completed_pages: 0,
        })?;
    let has_next = page_info
        .get("hasNextPage")
        .and_then(Value::as_bool)
        .ok_or_else(|| ApiError::PartialPage {
            operation: operation.to_string(),
            completed_pages: 0,
        })?;
    let cursor = page_info.get("endCursor").and_then(Value::as_str);
    Ok((nodes, has_next, cursor))
}

fn encode_path_segment(value: &str) -> String {
    let mut encoded = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

// ---------------------------------------------------------------------------
// IssueClient implementation for HttpIssueClient
// ---------------------------------------------------------------------------

const FETCH_ISSUE_QUERY: &str = r#"
query($owner:String!,$repo:String!,$number:Int!,$after:String){
  rateLimit{cost remaining resetAt nodeCount}
  repository(owner:$owner, name:$repo){
    issue: issueOrPullRequest(number:$number){
      __typename
      ... on Issue {
        number title body state updatedAt author{login __typename}
        labels(first:50){nodes{name}}
        comments(first:100, after:$after){
          nodes{databaseId body createdAt updatedAt authorAssociation author{login __typename}}
          pageInfo{ hasNextPage endCursor }
        }
      }
    }
  }
}
"#;

const FETCH_ISSUE_UPDATED_AT_QUERY: &str = r#"
query($owner:String!,$repo:String!,$number:Int!){
  rateLimit{cost remaining resetAt nodeCount}
  repository(owner:$owner, name:$repo){
    issue: issueOrPullRequest(number:$number){ __typename ... on Issue { updatedAt } }
  }
}
"#;

const FETCH_ISSUE_PLACEMENT_QUERY: &str = r#"
query($owner:String!,$repo:String!,$number:Int!){
  rateLimit{cost remaining resetAt nodeCount}
  repository(owner:$owner, name:$repo){
    issue(number:$number){
      number state
      labels(first:100){ nodes{ name } }
      subIssuesSummary{ total }
      parent{ number repository{ nameWithOwner } }
    }
  }
}
"#;

/// How many pages of open Issues one theme listing reads (100 per page).
const THEME_LISTING_MAX_PAGES: usize = 10;
/// GitHub serves an Issue's newest 40,000 or so events at 100 a page.
const MAX_EVENT_PAGES: usize = 500;

const LIST_THEMES_QUERY: &str = r#"
query($owner:String!,$repo:String!,$after:String,$label:String!,$ended:Boolean!){
  rateLimit{cost remaining resetAt nodeCount}
  repository(owner:$owner, name:$repo){
    issues(states:OPEN, first:100, after:$after, orderBy:{field:UPDATED_AT,direction:DESC}){
      nodes{ ...theme }
      pageInfo{ hasNextPage endCursor }
    }
    ended: issues(states:CLOSED, labels:[$label], first:20, orderBy:{field:UPDATED_AT,direction:DESC}) @include(if:$ended){
      nodes{ ...theme }
    }
  }
}
fragment theme on Issue{
  number title body url
  labels(first:20){ nodes{ name } }
  subIssuesSummary{ total completed }
  subIssues(first:100){ nodes{ number title state url repository{ nameWithOwner } } }
}
"#;

const LIST_SPEC_ISSUES_QUERY: &str = r#"
query($owner:String!,$repo:String!,$after:String,$states:[IssueState!]){
  rateLimit{cost remaining resetAt nodeCount}
  repository(owner:$owner, name:$repo){
    issues(states:$states, first:100, after:$after, orderBy:{field:UPDATED_AT,direction:DESC}){
      nodes{ number title body state updatedAt labels(first:20){nodes{name}} }
      pageInfo{ hasNextPage endCursor }
    }
  }
}
"#;

const LIST_OWNER_ISSUES_QUERY: &str = r#"
query($owner:String!,$repo:String!,$after:String){
  rateLimit{cost remaining resetAt nodeCount}
  repository(owner:$owner, name:$repo){
    issues(states:[OPEN,CLOSED], first:100, after:$after, orderBy:{field:CREATED_AT,direction:ASC}){
      nodes{ number title body state updatedAt labels(first:100){totalCount nodes{name}} }
      pageInfo{ hasNextPage endCursor }
    }
  }
}
"#;

const LIST_OWNER_COMMENTS_QUERY: &str = r#"
query($owner:String!,$repo:String!,$number:Int!,$after:String){
  rateLimit{cost remaining resetAt nodeCount}
  repository(owner:$owner, name:$repo){
    issue(number:$number){
      comments(first:100, after:$after){
        nodes{
          databaseId body updatedAt authorAssociation
          author{ login __typename }
        }
        pageInfo{ hasNextPage endCursor }
      }
    }
  }
}
"#;

const FETCH_OWNER_ISSUE_QUERY: &str = r#"
query($owner:String!,$repo:String!,$number:Int!){
  rateLimit{cost remaining resetAt nodeCount}
  repository(owner:$owner, name:$repo){
    issue(number:$number){
      number title body state updatedAt labels(first:100){totalCount nodes{name}}
    }
  }
}
"#;

impl<T: HttpTransport> IssueClient for HttpIssueClient<T> {
    fn fetch(
        &self,
        number: IssueNumber,
        since: Option<&UpdatedAt>,
    ) -> Result<FetchResult, ApiError> {
        if let Some(previous) = since {
            let value = self.graphql(
                FETCH_ISSUE_UPDATED_AT_QUERY,
                json!({
                    "owner": self.owner,
                    "repo": self.repo,
                    "number": number.0,
                }),
            )?;
            let issue = value
                .get("data")
                .and_then(|data| data.get("repository"))
                .and_then(|repository| repository.get("issue"))
                .ok_or(ApiError::NotFound(number))?;
            if issue.is_null() {
                return Err(ApiError::NotFound(number));
            }
            if issue["__typename"] == "PullRequest" {
                return Err(ApiError::PullRequestInsteadOfIssue(number));
            }
            let updated_at = issue
                .get("updatedAt")
                .and_then(Value::as_str)
                .ok_or_else(|| ApiError::Unexpected("issue.updatedAt missing".to_string()))?;
            if *previous == UpdatedAt::new(updated_at) {
                return Ok(FetchResult::NotModified);
            }
        }

        let operation = "fetch issue comments";
        let mut cursor: Option<String> = None;
        let mut seen_cursors = HashSet::new();
        let mut completed_pages = 0;
        let mut snapshot: Option<IssueSnapshot> = None;
        loop {
            let value = self.graphql(
                FETCH_ISSUE_QUERY,
                json!({
                    "owner": self.owner,
                    "repo": self.repo,
                    "number": number.0,
                    "after": cursor,
                }),
            )?;
            let issue = value
                .pointer("/data/repository/issue")
                .filter(|issue| !issue.is_null())
                .ok_or(ApiError::NotFound(number))?;
            if issue["__typename"] == "PullRequest" {
                return Err(ApiError::PullRequestInsteadOfIssue(number));
            }
            let (_, has_next, next_cursor) = page_connection(issue, &["comments"], operation)
                .map_err(|error| remap_partial_page(error, completed_pages))?;
            let page = parse_graphql_issue(issue)?;
            if let Some(snapshot) = &mut snapshot {
                snapshot.comments.extend(page.comments);
            } else {
                snapshot = Some(page);
            }
            completed_pages += 1;
            if !has_next {
                return Ok(FetchResult::Updated(snapshot.expect("first page parsed")));
            }
            let next_cursor = next_cursor
                .filter(|value| !value.is_empty())
                .ok_or_else(|| ApiError::PartialPage {
                    operation: operation.to_string(),
                    completed_pages,
                })?;
            if !seen_cursors.insert(next_cursor.to_string()) {
                return Err(ApiError::PartialPage {
                    operation: operation.to_string(),
                    completed_pages,
                });
            }
            cursor = Some(next_cursor.to_string());
        }
    }

    fn authenticated_login(&self) -> Result<Option<String>, ApiError> {
        let answer = self.graphql(
            "query{ viewer{ login } rateLimit{ cost remaining resetAt nodeCount } }",
            json!({}),
        )?;
        Ok(answer
            .pointer("/data/viewer/login")
            .and_then(Value::as_str)
            .filter(|login| !login.is_empty())
            .map(str::to_string))
    }

    fn fetch_label_assignment(
        &self,
        number: IssueNumber,
        label: &str,
    ) -> Result<Option<LabelAssignment>, ApiError> {
        let operation = "fetch issue label assignment";
        let mut completed_pages = 0;
        let mut latest = None;
        loop {
            // GitHub names the next page by repository id. Count the pages
            // here instead, so authorization goes to this endpoint only.
            if completed_pages == MAX_EVENT_PAGES {
                return Err(ApiError::PartialPage {
                    operation: operation.to_string(),
                    completed_pages,
                });
            }
            let url = format!(
                "{}/repos/{}/{}/issues/{}/events?per_page=100&page={}",
                self.rest_base,
                self.owner,
                self.repo,
                number.0,
                completed_pages + 1
            );
            self.admit(&REST_BUDGET_ARGS)?;
            let response = self.settle(
                &REST_BUDGET_ARGS,
                (|| {
                    let response = self
                        .transport
                        .execute(HttpRequest {
                            method: HttpMethod::Get,
                            url,
                            headers: self.auth_headers(),
                            body: None,
                        })
                        .map_err(|error| ApiError::Network(error.to_string()))?;
                    check_status(&response)?;
                    Ok(response)
                })(),
            )?;
            let events: Vec<Value> =
                serde_json::from_str(&response.body).map_err(|error| ApiError::Parse {
                    operation: operation.to_string(),
                    message: error.to_string(),
                })?;
            for event in events {
                if !event
                    .pointer("/label/name")
                    .and_then(Value::as_str)
                    .is_some_and(|name| name.eq_ignore_ascii_case(label))
                {
                    continue;
                }
                let kind = event.get("event").and_then(Value::as_str);
                if !matches!(kind, Some("labeled" | "unlabeled")) {
                    continue;
                }
                let malformed = || ApiError::Parse {
                    operation: operation.to_string(),
                    message: "label event id or created_at is missing or invalid".to_string(),
                };
                let id = event
                    .get("id")
                    .and_then(Value::as_u64)
                    .ok_or_else(malformed)?;
                let created_at = event
                    .get("created_at")
                    .and_then(Value::as_str)
                    .ok_or_else(malformed)?;
                let at = UtcTimestamp::parse_rfc3339(created_at).ok_or_else(malformed)?;
                let key = (at, id);
                if latest
                    .as_ref()
                    .is_some_and(|(previous, _)| previous >= &key)
                {
                    continue;
                }
                let assignment = (kind == Some("labeled")).then(|| LabelAssignment {
                    actor: event
                        .pointer("/actor/login")
                        .and_then(Value::as_str)
                        .filter(|login| !login.is_empty())
                        .map(str::to_string),
                    created_at: created_at.to_string(),
                });
                latest = Some((key, assignment));
            }
            completed_pages += 1;
            let has_next = response_header(&response, "link").is_some_and(|header| {
                header.split(',').any(|part| {
                    part.split(';')
                        .skip(1)
                        .any(|field| field.trim() == "rel=\"next\"")
                })
            });
            if !has_next {
                return Ok(latest.and_then(|(_, assignment)| assignment));
            }
        }
    }

    fn patch_body(&self, number: IssueNumber, new_body: &str) -> Result<IssueSnapshot, ApiError> {
        let path = format!("/repos/{}/{}/issues/{}", self.owner, self.repo, number.0);
        let resp = self.rest_patch(&path, json!({ "body": new_body }))?;
        let value: Value = serde_json::from_str(&resp.body)
            .map_err(|e| ApiError::Unexpected(format!("patch_body json: {e}")))?;
        parse_rest_issue(&value)
    }

    fn patch_title(&self, number: IssueNumber, new_title: &str) -> Result<IssueSnapshot, ApiError> {
        let path = format!("/repos/{}/{}/issues/{}", self.owner, self.repo, number.0);
        let resp = self.rest_patch(&path, json!({ "title": new_title }))?;
        let value: Value = serde_json::from_str(&resp.body)
            .map_err(|e| ApiError::Unexpected(format!("patch_title json: {e}")))?;
        parse_rest_issue(&value)
    }

    fn patch_issue_fields(
        &self,
        number: IssueNumber,
        fields: &IssueFieldsPatch,
    ) -> Result<IssueSnapshot, ApiError> {
        let mut payload = serde_json::Map::new();
        if let Some(title) = &fields.title {
            payload.insert("title".to_string(), json!(title));
        }
        if let Some(body) = &fields.body {
            payload.insert("body".to_string(), json!(body));
        }
        if let Some(labels) = &fields.labels {
            payload.insert("labels".to_string(), json!(labels));
        }
        let path = format!("/repos/{}/{}/issues/{}", self.owner, self.repo, number.0);
        let resp = self.rest_patch(&path, Value::Object(payload))?;
        let value: Value = serde_json::from_str(&resp.body)
            .map_err(|e| ApiError::Unexpected(format!("patch_issue_fields json: {e}")))?;
        parse_rest_issue(&value)
    }

    fn patch_comment(
        &self,
        comment_id: CommentId,
        new_body: &str,
    ) -> Result<CommentSnapshot, ApiError> {
        let path = format!(
            "/repos/{}/{}/issues/comments/{}",
            self.owner, self.repo, comment_id.0
        );
        let resp = self.rest_patch(&path, json!({ "body": new_body }))?;
        let value: Value = serde_json::from_str(&resp.body)
            .map_err(|e| ApiError::Unexpected(format!("patch_comment json: {e}")))?;
        parse_rest_comment(&value)
    }

    fn patch_comment_mutation(
        &self,
        comment_id: CommentId,
        new_body: &str,
    ) -> OwnerMutationResult<CommentSnapshot> {
        let operation = "patch claim comment";
        let deadline = ResolutionDeadline::new(Duration::from_secs(5), Duration::from_secs(30));
        let response = self.owner_rest_mutation(
            HttpMethod::Patch,
            &format!(
                "/repos/{}/{}/issues/comments/{}",
                self.owner, self.repo, comment_id.0
            ),
            json!({ "body": new_body }),
            &deadline,
            operation,
        )?;
        let value = serde_json::from_str::<Value>(&response.body).map_err(|error| {
            OwnerMutationError::RemoteOutcomeUnknown(ApiError::Parse {
                operation: operation.to_string(),
                message: error.to_string(),
            })
        })?;
        parse_rest_comment(&value).map_err(OwnerMutationError::RemoteOutcomeUnknown)
    }

    fn create_comment(&self, number: IssueNumber, body: &str) -> Result<CommentSnapshot, ApiError> {
        let path = format!(
            "/repos/{}/{}/issues/{}/comments",
            self.owner, self.repo, number.0
        );
        let resp = self.rest_post(&path, json!({ "body": body }))?;
        let value: Value = serde_json::from_str(&resp.body)
            .map_err(|e| ApiError::Unexpected(format!("create_comment json: {e}")))?;
        parse_rest_comment(&value)
    }

    fn create_comment_mutation(
        &self,
        number: IssueNumber,
        body: &str,
    ) -> OwnerMutationResult<CommentSnapshot> {
        let operation = "create claim comment";
        let deadline = ResolutionDeadline::new(Duration::from_secs(5), Duration::from_secs(30));
        let response = self.owner_rest_mutation(
            HttpMethod::Post,
            &format!(
                "/repos/{}/{}/issues/{}/comments",
                self.owner, self.repo, number.0
            ),
            json!({ "body": body }),
            &deadline,
            operation,
        )?;
        let value = serde_json::from_str::<Value>(&response.body).map_err(|error| {
            OwnerMutationError::RemoteOutcomeUnknown(ApiError::Parse {
                operation: operation.to_string(),
                message: error.to_string(),
            })
        })?;
        parse_rest_comment(&value).map_err(OwnerMutationError::RemoteOutcomeUnknown)
    }

    fn delete_comment(&self, comment_id: CommentId) -> Result<(), ApiError> {
        let path = format!(
            "/repos/{}/{}/issues/comments/{}",
            self.owner, self.repo, comment_id.0
        );
        // GitHub answers 204 No Content on success; 404 maps through
        // check_status like every other comment operation.
        let _resp = self.rest_delete(&path, None)?;
        Ok(())
    }

    fn create_issue(
        &self,
        title: &str,
        body: &str,
        labels: &[String],
    ) -> Result<IssueSnapshot, ApiError> {
        let path = format!("/repos/{}/{}/issues", self.owner, self.repo);
        let resp = self.rest_post(
            &path,
            json!({
                "title": title,
                "body": body,
                "labels": labels,
            }),
        )?;
        let value: Value = serde_json::from_str(&resp.body)
            .map_err(|e| ApiError::Unexpected(format!("create_issue json: {e}")))?;
        parse_rest_issue(&value)
    }

    fn add_labels_mutation(
        &self,
        number: IssueNumber,
        labels: &[String],
    ) -> OwnerMutationResult<()> {
        self.label_rest_mutation(
            HttpMethod::Post,
            &format!(
                "/repos/{}/{}/issues/{}/labels",
                self.owner, self.repo, number.0
            ),
            json!({ "labels": labels }),
            "add issue labels",
        )
    }

    fn remove_label_mutation(&self, number: IssueNumber, label: &str) -> OwnerMutationResult<()> {
        self.label_rest_mutation(
            HttpMethod::Delete,
            &format!(
                "/repos/{}/{}/issues/{}/labels/{}",
                self.owner,
                self.repo,
                number.0,
                encode_path_segment(label)
            ),
            Value::Null,
            "remove issue label",
        )
    }

    fn set_labels(
        &self,
        number: IssueNumber,
        labels: &[String],
    ) -> Result<IssueSnapshot, ApiError> {
        let path = format!("/repos/{}/{}/issues/{}", self.owner, self.repo, number.0);
        let resp = self.rest_patch(&path, json!({ "labels": labels }))?;
        let value: Value = serde_json::from_str(&resp.body)
            .map_err(|e| ApiError::Unexpected(format!("set_labels json: {e}")))?;
        parse_rest_issue(&value)
    }

    fn set_state(
        &self,
        number: IssueNumber,
        state: IssueState,
        reason: Option<IssueCloseReason>,
    ) -> Result<IssueSnapshot, ApiError> {
        let path = format!("/repos/{}/{}/issues/{}", self.owner, self.repo, number.0);
        let state_str = match state {
            IssueState::Open => "open",
            IssueState::Closed => "closed",
        };
        let mut payload = json!({ "state": state_str });
        // GitHub only honours `state_reason` on a close; reopening resets it
        // server-side, so sending one there would be noise.
        if state == IssueState::Closed {
            if let Some(reason) = reason {
                payload["state_reason"] = json!(reason.as_str());
                if let IssueCloseReason::Duplicate(target) = reason {
                    payload["duplicate_issue_id"] =
                        json!(self.resolve_issue_id(target, "resolve duplicate issue ID")?);
                }
            }
        }
        let resp = self.rest_patch(&path, payload)?;
        let value: Value = serde_json::from_str(&resp.body)
            .map_err(|e| ApiError::Unexpected(format!("set_state json: {e}")))?;
        parse_rest_issue(&value)
    }

    fn list_themes(&self) -> Result<ThemeListing, ApiError> {
        let repository = format!("{}/{}", self.owner, self.repo);
        let mut listing = ThemeListing::default();
        let mut after = Value::Null;
        for _ in 0..THEME_LISTING_MAX_PAGES {
            let value = self.graphql(
                LIST_THEMES_QUERY,
                json!({
                    "owner": self.owner,
                    "repo": self.repo,
                    "after": after,
                    "label": super::THEME_LABEL,
                    // The closed ones come with the first page only.
                    "ended": after.is_null(),
                }),
            )?;
            let themes = |issues: &Value| -> Vec<ThemeIssue> {
                let nodes = issues["nodes"].as_array().into_iter().flatten();
                nodes
                    .filter_map(|node| parse_theme_issue(node, &repository))
                    .collect()
            };
            let issues = &value["data"]["repository"]["issues"];
            listing.themes.extend(themes(issues));
            listing
                .ended
                .extend(themes(&value["data"]["repository"]["ended"]));
            if issues["pageInfo"]["hasNextPage"].as_bool() != Some(true) {
                return Ok(listing);
            }
            after = issues["pageInfo"]["endCursor"].clone();
        }
        listing.truncated = true;
        Ok(listing)
    }

    fn fetch_issue_placement(&self, number: IssueNumber) -> Result<IssuePlacement, ApiError> {
        let value = self.graphql(
            FETCH_ISSUE_PLACEMENT_QUERY,
            json!({ "owner": self.owner, "repo": self.repo, "number": number.0 }),
        )?;
        let node = &value["data"]["repository"]["issue"];
        if node["number"].as_u64() != Some(number.0) {
            return Err(ApiError::NotFound(number));
        }
        let repository = format!("{}/{}", self.owner, self.repo);
        let parent = node["parent"]["number"].as_u64().map(|parent| {
            let name = node["parent"]["repository"]["nameWithOwner"]
                .as_str()
                .unwrap_or_default();
            IssueParent {
                number: IssueNumber(parent),
                repository: name.to_string(),
                in_repository: name.eq_ignore_ascii_case(&repository),
            }
        });
        Ok(IssuePlacement {
            number,
            state: parse_issue_state(node["state"].as_str().unwrap_or_default()),
            theme_label: has_theme_label(node),
            sub_issues_total: node["subIssuesSummary"]["total"].as_u64().unwrap_or(0),
            parent,
        })
    }

    fn add_sub_issue(
        &self,
        parent: IssueNumber,
        issue: IssueNumber,
        replace_parent: bool,
    ) -> Result<(), ApiError> {
        let id = self.resolve_issue_id(issue, "resolve sub-issue ID")?;
        self.rest_post(
            &format!(
                "/repos/{}/{}/issues/{}/sub_issues",
                self.owner, self.repo, parent.0
            ),
            json!({ "sub_issue_id": id, "replace_parent": replace_parent }),
        )?;
        Ok(())
    }

    fn remove_sub_issue(&self, parent: IssueNumber, issue: IssueNumber) -> Result<(), ApiError> {
        let id = self.resolve_issue_id(issue, "resolve sub-issue ID")?;
        self.rest_delete(
            &format!(
                "/repos/{}/{}/issues/{}/sub_issue",
                self.owner, self.repo, parent.0
            ),
            Some(json!({ "sub_issue_id": id })),
        )?;
        Ok(())
    }

    fn list_recent_open_issues(&self) -> Result<Vec<IssueSnapshot>, ApiError> {
        let response = self.rest_get(&format!(
            "/repos/{}/{}/issues?state=open&sort=created&direction=desc&per_page=100",
            self.owner, self.repo
        ))?;
        let rows: Vec<Value> = serde_json::from_str(&response.body)
            .map_err(|e| ApiError::Unexpected(format!("recent issues json: {e}")))?;
        rows.iter()
            // GitHub lists pull requests as Issues here.
            .filter(|row| row["pull_request"].is_null())
            .map(parse_rest_issue)
            .collect()
    }

    fn list_spec_issues(&self, filter: &SpecListFilter) -> Result<Vec<SpecSummary>, ApiError> {
        let mut after: Option<String> = None;
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        let states = filter.state.map(|state| match state {
            IssueState::Open => ["OPEN"],
            IssueState::Closed => ["CLOSED"],
        });
        loop {
            let value = self.graphql(
                LIST_SPEC_ISSUES_QUERY,
                json!({"owner":self.owner,"repo":self.repo,"after":after,"states":states}),
            )?;
            let (nodes, more, next) = page_connection(
                &value,
                &["data", "repository", "issues"],
                "list_spec_issues",
            )?;
            out.extend(nodes.iter().filter_map(|v| {
                if !crate::body::is_spec_body(v.get("body")?.as_str()?) {
                    return None;
                }
                let number = v.get("number").and_then(serde_json::Value::as_u64)?;
                let title = v
                    .get("title")
                    .and_then(|t| t.as_str())
                    .unwrap_or_default()
                    .to_string();
                let state = v
                    .get("state")
                    .and_then(|s| s.as_str())
                    .map(parse_issue_state)
                    .unwrap_or(IssueState::Open);
                let updated_at = v
                    .get("updatedAt")
                    .and_then(|u| u.as_str())
                    .unwrap_or_default()
                    .to_string();
                let labels: Vec<String> = v
                    .get("labels")
                    .and_then(|l| l.get("nodes"))
                    .and_then(|n| n.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|x| {
                                x.get("name").and_then(|n| n.as_str()).map(String::from)
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                Some(SpecSummary {
                    number: IssueNumber(number),
                    title,
                    state,
                    labels,
                    updated_at: UpdatedAt(updated_at),
                })
            }));
            if !more {
                break;
            }
            after = Some(
                next.filter(|s| !s.is_empty() && seen.insert(s.to_string()))
                    .ok_or_else(|| ApiError::PartialPage {
                        operation: "list_spec_issues".into(),
                        completed_pages: seen.len(),
                    })?
                    .to_owned(),
            );
        }
        if let Some(state) = filter.state {
            out.retain(|s| s.state == state);
        }

        Ok(out)
    }
}

impl<T: HttpTransport> OwnerRepositoryClient for HttpIssueClient<T> {
    fn list_issues(
        &self,
        repository: &RepositoryIdentity,
        deadline: &ResolutionDeadline,
    ) -> Result<CompleteCollection<RepositoryIssue>, ApiError> {
        let operation = "list owner issues";
        let mut cursor: Option<String> = None;
        let mut seen_cursors = HashSet::new();
        let mut completed_pages = 0;
        let mut issues = Vec::new();
        loop {
            let value = self.owner_graphql(
                LIST_OWNER_ISSUES_QUERY,
                json!({
                    "owner": repository.owner(),
                    "repo": repository.name(),
                    "after": cursor,
                }),
                deadline,
                operation,
            )?;
            let (nodes, has_next, next_cursor) =
                page_connection(&value, &["data", "repository", "issues"], operation)
                    .map_err(|error| remap_partial_page(error, completed_pages))?;
            for node in nodes {
                deadline.remaining(operation)?;
                let issue = parse_owner_issue(node, repository, operation, false)
                    .map_err(|error| remap_partial_page(error, completed_pages))?;
                issues.push(issue);
            }
            deadline.remaining(operation)?;
            completed_pages += 1;
            if !has_next {
                break;
            }
            let next_cursor = next_cursor
                .filter(|value| !value.is_empty())
                .ok_or_else(|| ApiError::PartialPage {
                    operation: operation.to_string(),
                    completed_pages,
                })?;
            if !seen_cursors.insert(next_cursor.to_string()) {
                return Err(ApiError::PartialPage {
                    operation: operation.to_string(),
                    completed_pages,
                });
            }
            cursor = Some(next_cursor.to_string());
        }
        sort_owner_collection_by_key(&mut issues, deadline, operation, |issue| issue.number)?;
        let generation = issue_generation(&issues, deadline, operation)?;
        deadline.remaining(operation)?;
        Ok(CompleteCollection::from_complete(issues, generation))
    }

    fn list_comments(
        &self,
        repository: &RepositoryIdentity,
        number: IssueNumber,
        deadline: &ResolutionDeadline,
    ) -> Result<CompleteCollection<RepositoryComment>, ApiError> {
        let operation = "list owner comments";
        let mut cursor: Option<String> = None;
        let mut seen_cursors = HashSet::new();
        let mut completed_pages = 0;
        let mut comments = Vec::new();
        loop {
            let value = self.owner_graphql(
                LIST_OWNER_COMMENTS_QUERY,
                json!({
                    "owner": repository.owner(),
                    "repo": repository.name(),
                    "number": number.0,
                    "after": cursor,
                }),
                deadline,
                operation,
            )?;
            if value
                .pointer("/data/repository/issue")
                .is_some_and(Value::is_null)
            {
                return Err(ApiError::NotFound(number));
            }
            let (nodes, has_next, next_cursor) = page_connection(
                &value,
                &["data", "repository", "issue", "comments"],
                operation,
            )
            .map_err(|error| remap_partial_page(error, completed_pages))?;
            for node in nodes {
                deadline.remaining(operation)?;
                comments.push(parse_owner_comment(node, operation)?);
            }
            deadline.remaining(operation)?;
            completed_pages += 1;
            if !has_next {
                break;
            }
            let next_cursor = next_cursor
                .filter(|value| !value.is_empty())
                .ok_or_else(|| ApiError::PartialPage {
                    operation: operation.to_string(),
                    completed_pages,
                })?;
            if !seen_cursors.insert(next_cursor.to_string()) {
                return Err(ApiError::PartialPage {
                    operation: operation.to_string(),
                    completed_pages,
                });
            }
            cursor = Some(next_cursor.to_string());
        }
        sort_owner_collection_by_key(&mut comments, deadline, operation, |comment| comment.id)?;
        let generation = comment_generation(&comments, deadline, operation)?;
        deadline.remaining(operation)?;
        Ok(CompleteCollection::from_complete(comments, generation))
    }

    fn fetch_issue(
        &self,
        repository: &RepositoryIdentity,
        number: IssueNumber,
        deadline: &ResolutionDeadline,
    ) -> Result<RepositoryIssue, ApiError> {
        let operation = "fetch owner issue";
        let value = self.owner_graphql(
            FETCH_OWNER_ISSUE_QUERY,
            json!({
                "owner": repository.owner(),
                "repo": repository.name(),
                "number": number.0,
            }),
            deadline,
            operation,
        )?;
        let issue = value
            .pointer("/data/repository/issue")
            .ok_or_else(|| ApiError::Parse {
                operation: operation.to_string(),
                message: "issue missing".to_string(),
            })?;
        if issue.is_null() {
            return Err(ApiError::NotFound(number));
        }
        let issue = parse_owner_issue(issue, repository, operation, false)?;
        deadline.remaining(operation)?;
        Ok(issue)
    }

    fn create_owner_comment(
        &self,
        repository: &RepositoryIdentity,
        number: IssueNumber,
        body: &str,
        deadline: &ResolutionDeadline,
    ) -> OwnerMutationResult<RepositoryComment> {
        let operation = "create owner comment";
        let response = self.owner_rest_mutation(
            HttpMethod::Post,
            &format!(
                "/repos/{}/{}/issues/{}/comments",
                repository.owner(),
                repository.name(),
                number.0
            ),
            json!({ "body": body }),
            deadline,
            operation,
        )?;
        let value = parse_owner_json(&response.body, operation)
            .map_err(OwnerMutationError::RemoteOutcomeUnknown)?;
        let submitted = parse_owner_comment(&value, operation)
            .map_err(OwnerMutationError::RemoteOutcomeUnknown)?;
        let readback = self
            .list_comments(repository, number, deadline)
            .map_err(OwnerMutationError::RemoteOutcomeUnknown)?;
        let comment = readback
            .items()
            .iter()
            .find(|comment| comment.id == submitted.id && comment.body == body)
            .cloned()
            .ok_or_else(|| {
                OwnerMutationError::RemoteOutcomeUnknown(ApiError::Parse {
                    operation: "read back owner comment".to_string(),
                    message: "created comment was absent or changed during readback".to_string(),
                })
            })?;
        deadline
            .remaining(operation)
            .map_err(OwnerMutationError::RemoteOutcomeUnknown)?;
        Ok(comment)
    }

    fn create_owner_issue(
        &self,
        repository: &RepositoryIdentity,
        input: &CreateRepositoryIssue,
        deadline: &ResolutionDeadline,
    ) -> OwnerMutationResult<RepositoryIssue> {
        let operation = "create owner issue";
        let response = self.owner_rest_mutation(
            HttpMethod::Post,
            &format!("/repos/{}/{}/issues", repository.owner(), repository.name()),
            json!({
                "title": input.title,
                "body": input.body,
                "labels": input.labels,
            }),
            deadline,
            operation,
        )?;
        let value = parse_owner_json(&response.body, operation)
            .map_err(OwnerMutationError::RemoteOutcomeUnknown)?;
        let submitted = parse_owner_issue(&value, repository, operation, true)
            .map_err(OwnerMutationError::RemoteOutcomeUnknown)?;
        let readback = self
            .fetch_issue(repository, submitted.number, deadline)
            .map_err(OwnerMutationError::RemoteOutcomeUnknown)?;
        let mut expected_labels = input.labels.clone();
        expected_labels.sort();
        if readback.title != input.title
            || readback.body != input.body
            || readback.labels != expected_labels
            || readback.state != IssueState::Open
        {
            return Err(OwnerMutationError::RemoteOutcomeUnknown(ApiError::Parse {
                operation: "read back owner issue".to_string(),
                message: "created Issue did not match the submitted payload".to_string(),
            }));
        }
        deadline
            .remaining(operation)
            .map_err(OwnerMutationError::RemoteOutcomeUnknown)?;
        Ok(readback)
    }

    fn close_issue_verified(
        &self,
        repository: &RepositoryIdentity,
        number: IssueNumber,
        deadline: &ResolutionDeadline,
    ) -> OwnerMutationResult<RepositoryIssue> {
        let operation = "close duplicate owner issue";
        self.owner_rest_mutation(
            HttpMethod::Patch,
            &format!(
                "/repos/{}/{}/issues/{}",
                repository.owner(),
                repository.name(),
                number.0
            ),
            json!({ "state": "closed" }),
            deadline,
            operation,
        )?;
        let issue = self
            .fetch_issue(repository, number, deadline)
            .map_err(OwnerMutationError::RemoteOutcomeUnknown)?;
        if issue.state != IssueState::Closed {
            return Err(OwnerMutationError::RemoteOutcomeUnknown(
                ApiError::Unexpected("duplicate owner close readback remained open".to_string()),
            ));
        }
        deadline
            .remaining(operation)
            .map_err(OwnerMutationError::RemoteOutcomeUnknown)?;
        Ok(issue)
    }

    fn fetch_merged_pull_request(
        &self,
        repository: &RepositoryIdentity,
        number: IssueNumber,
        deadline: &ResolutionDeadline,
    ) -> Result<Option<MergedPullRequest>, ApiError> {
        let operation = "fetch merged pull request";
        let Some(response) = self.owner_rest_optional(
            &format!(
                "/repos/{}/{}/pulls/{}",
                repository.owner(),
                repository.name(),
                number.0
            ),
            deadline,
            operation,
        )?
        else {
            return Ok(None);
        };
        let value = parse_owner_json(&response.body, operation)?;
        let merged = value
            .get("merged")
            .and_then(Value::as_bool)
            .ok_or_else(|| ApiError::Parse {
                operation: operation.to_string(),
                message: "merged missing".to_string(),
            })?;
        let returned_number = IssueNumber(required_u64(&value, "number", operation)?);
        if returned_number != number {
            return Err(ApiError::Parse {
                operation: operation.to_string(),
                message: format!(
                    "pull request number mismatch: requested {}, received {}",
                    number.0, returned_number.0
                ),
            });
        }
        if !merged {
            deadline.remaining(operation)?;
            return Ok(None);
        }
        let pull_request = MergedPullRequest {
            number: returned_number,
            merge_commit_sha: required_string(&value, "merge_commit_sha", operation)?,
            merged_at: required_string(&value, "merged_at", operation)?,
        };
        deadline.remaining(operation)?;
        Ok(Some(pull_request))
    }

    fn fetch_release_by_tag(
        &self,
        repository: &RepositoryIdentity,
        tag: &str,
        deadline: &ResolutionDeadline,
    ) -> Result<Option<RepositoryRelease>, ApiError> {
        let operation = "fetch release by tag";
        let Some(response) = self.owner_rest_optional(
            &format!(
                "/repos/{}/{}/releases/tags/{}",
                repository.owner(),
                repository.name(),
                encode_path_segment(tag)
            ),
            deadline,
            operation,
        )?
        else {
            return Ok(None);
        };
        let value = parse_owner_json(&response.body, operation)?;
        let returned_tag = required_string(&value, "tag_name", operation)?;
        if returned_tag != tag {
            return Err(ApiError::Parse {
                operation: operation.to_string(),
                message: format!("release tag mismatch: requested {tag}, received {returned_tag}"),
            });
        }
        let release = RepositoryRelease {
            tag_name: returned_tag,
            target_commitish: required_string(&value, "target_commitish", operation)?,
            published_at: required_string(&value, "published_at", operation)?,
        };
        deadline.remaining(operation)?;
        Ok(Some(release))
    }

    fn compare_commits(
        &self,
        repository: &RepositoryIdentity,
        base: &str,
        head: &str,
        deadline: &ResolutionDeadline,
    ) -> Result<CommitComparison, ApiError> {
        let operation = "compare commits";
        let path = format!(
            "/repos/{}/{}/compare/{}...{}",
            repository.owner(),
            repository.name(),
            encode_path_segment(base),
            encode_path_segment(head)
        );
        let response = self
            .owner_rest_optional(&path, deadline, operation)?
            .ok_or_else(|| ApiError::Parse {
                operation: operation.to_string(),
                message: "comparison not found".to_string(),
            })?;
        let value = parse_owner_json(&response.body, operation)?;
        let status = match required_string(&value, "status", operation)?.as_str() {
            "ahead" => CommitComparisonStatus::Ahead,
            "behind" => CommitComparisonStatus::Behind,
            "identical" => CommitComparisonStatus::Identical,
            "diverged" => CommitComparisonStatus::Diverged,
            _ => {
                return Err(ApiError::Parse {
                    operation: operation.to_string(),
                    message: "comparison status invalid".to_string(),
                })
            }
        };
        let base_commit_sha = value
            .pointer("/base_commit/sha")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| ApiError::Parse {
                operation: operation.to_string(),
                message: "base_commit.sha missing".to_string(),
            })?;
        let merge_base_commit_sha = value
            .pointer("/merge_base_commit/sha")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| ApiError::Parse {
                operation: operation.to_string(),
                message: "merge_base_commit.sha missing".to_string(),
            })?;
        let head_commit_sha = match status {
            CommitComparisonStatus::Identical => base_commit_sha.clone(),
            CommitComparisonStatus::Behind => merge_base_commit_sha.clone(),
            CommitComparisonStatus::Ahead | CommitComparisonStatus::Diverged => value
                .get("commits")
                .and_then(Value::as_array)
                .and_then(|commits| commits.last())
                .and_then(|commit| commit.get("sha"))
                .and_then(Value::as_str)
                .map(str::to_string)
                .ok_or_else(|| ApiError::Parse {
                    operation: operation.to_string(),
                    message: "final commits[].sha missing".to_string(),
                })?,
        };
        let comparison = CommitComparison {
            base: base.to_string(),
            head: head.to_string(),
            base_commit_sha,
            merge_base_commit_sha,
            head_commit_sha,
            status,
            ahead_by: required_u64(&value, "ahead_by", operation)?,
            behind_by: required_u64(&value, "behind_by", operation)?,
        };
        comparison.validate_response(operation)?;
        deadline.remaining(operation)?;
        Ok(comparison)
    }
}

fn remap_partial_page(error: ApiError, completed_pages: usize) -> ApiError {
    match error {
        ApiError::PartialPage { operation, .. } => ApiError::PartialPage {
            operation,
            completed_pages,
        },
        other => other,
    }
}

fn parse_owner_json(body: &str, operation: &str) -> Result<Value, ApiError> {
    serde_json::from_str(body).map_err(|error| ApiError::Parse {
        operation: operation.to_string(),
        message: error.to_string(),
    })
}

fn required_string(value: &Value, field: &str, operation: &str) -> Result<String, ApiError> {
    value
        .get(field)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| ApiError::Parse {
            operation: operation.to_string(),
            message: format!("{field} missing"),
        })
}

fn required_u64(value: &Value, field: &str, operation: &str) -> Result<u64, ApiError> {
    value
        .get(field)
        .and_then(Value::as_u64)
        .ok_or_else(|| ApiError::Parse {
            operation: operation.to_string(),
            message: format!("{field} missing"),
        })
}

#[cfg(test)]
mod check_status_tests {
    use std::time::{Duration, SystemTime};

    use serde_json::json;

    use super::{
        check_status, classify_graphql_errors, HttpError, HttpIssueClient, HttpRequest,
        HttpResponse, HttpTransport, ResolutionDeadline, UtcTimestamp,
    };
    use crate::client::{
        ApiError, IssueClient, IssueNumber, OwnerMutationError, OwnerRepositoryClient,
        RepositoryIdentity, SpecListFilter,
    };
    use gwt_core::github_quota::GitHubQuota;

    fn budgeted_client(
        dir: &std::path::Path,
    ) -> (
        HttpIssueClient<super::FakeTransport>,
        gwt_core::github_budget::BudgetLedger,
    ) {
        let ledger = gwt_core::github_budget::BudgetLedger::at(dir);
        let gate = Box::leak(Box::new(gwt_core::github_quota::QuotaGate::default()));
        let client = HttpIssueClient::with_transport(
            super::FakeTransport::new(),
            "token".into(),
            "octo",
            "gwt",
        )
        .with_budget(ledger.clone(), gate);
        (client, ledger)
    }

    /// SPEC #4093 FR-004: comment writes and owner reads share the gate too.
    #[test]
    fn comment_writes_and_owner_reads_are_gated_and_settled() {
        let temp = tempfile::tempdir().unwrap();
        let (client, ledger) = budgeted_client(temp.path());
        let now = || UtcTimestamp::from(SystemTime::now());
        let deadline = ResolutionDeadline::new(Duration::from_secs(5), Duration::from_secs(30));
        let upstream = RepositoryIdentity::gwt_upstream();
        let refusal = || HttpResponse {
            status: 429,
            headers: Vec::new(),
            body: String::new(),
        };

        client.transport().enqueue(refusal());
        for _ in 0..2 {
            assert!(matches!(
                client.create_comment_mutation(IssueNumber(7), "claim"),
                Err(OwnerMutationError::PreSubmit(ApiError::RateLimited { .. }))
            ));
        }
        assert_eq!(
            client.transport().recorded().len(),
            1,
            "the refusal opens the window that stops the second write"
        );
        assert!(ledger.active_block(GitHubQuota::Rest, now()).is_some());
        assert!(ledger.active_block(GitHubQuota::GraphQl, now()).is_none());

        client.transport().enqueue(refusal());
        for _ in 0..2 {
            assert!(matches!(
                client.list_issues(&upstream, &deadline),
                Err(ApiError::RateLimited { .. })
            ));
        }
        assert_eq!(client.transport().recorded().len(), 2);
        assert!(ledger.active_block(GitHubQuota::GraphQl, now()).is_some());
        let local = ledger.snapshot(now()).local;
        assert_eq!(local["core"].calls_last_hour, 1);
        assert_eq!(local["graphql"].calls_last_hour, 1);
    }

    #[test]
    fn an_exhausted_budget_waits_for_the_reset_github_named() {
        let temp = tempfile::tempdir().unwrap();
        let (client, ledger) = budgeted_client(temp.path());
        let now = || UtcTimestamp::from(SystemTime::now());
        let reset_in = |secs: u64| {
            let reset = SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_secs()
                + secs;
            vec![
                ("x-ratelimit-limit".to_string(), "5000".to_string()),
                ("x-ratelimit-remaining".to_string(), "0".to_string()),
                ("x-ratelimit-reset".to_string(), reset.to_string()),
            ]
        };

        client.transport().enqueue(HttpResponse {
            status: 403,
            headers: reset_in(1800),
            body: r#"{"message":"API rate limit exceeded"}"#.into(),
        });
        client
            .create_comment_mutation(IssueNumber(7), "claim")
            .unwrap_err();
        let block = ledger.active_block(GitHubQuota::Rest, now()).unwrap();
        assert!(block.retry_after_secs(now()) > 1500, "{block:?}");

        // GraphQL refuses with HTTP 200. A skewed clock stays within one window.
        client.transport().enqueue(HttpResponse {
            status: 200,
            headers: reset_in(86_400),
            body: r#"{"errors":[{"type":"RATE_LIMIT","message":"API rate limit exceeded"}]}"#
                .into(),
        });
        client.fetch(IssueNumber(7), None).unwrap_err();
        let block = ledger.active_block(GitHubQuota::GraphQl, now()).unwrap();
        let wait = block.retry_after_secs(now());
        assert!((1500..=3600).contains(&wait), "{block:?}");
    }

    /// The hourly reset says nothing about a secondary limit, which GitHub
    /// answers while budget is left.
    #[test]
    fn a_secondary_limit_does_not_inherit_the_hourly_reset() {
        let resp = HttpResponse {
            status: 429,
            headers: vec![
                ("x-ratelimit-remaining".to_string(), "4000".to_string()),
                ("x-ratelimit-reset".to_string(), "99999999999".to_string()),
            ],
            body: String::new(),
        };
        assert!(matches!(
            check_status(&resp),
            Err(ApiError::RateLimited { retry_after: None })
        ));
    }

    /// SPEC-3214 T-016 / FR-011: a non-rate-limit 403 must surface the
    /// GitHub-provided reason (e.g. personal repo restrictions) instead of
    /// being flattened into a rate-limit error.
    #[test]
    fn permission_denied_403_preserves_github_message() {
        let resp = HttpResponse {
            status: 403,
            headers: Vec::new(),
            body: r#"{"message":"Issues are disabled for this repo","documentation_url":"https://docs.github.com"}"#.to_string(),
        };
        let error = check_status(&resp).expect_err("403 must be an error");
        match error {
            ApiError::PermissionDenied { message } => {
                assert!(
                    message.contains("Issues are disabled for this repo"),
                    "GitHub reason must be preserved, got: {message}"
                );
            }
            other => panic!("403 must map to PermissionDenied, got: {other:?}"),
        }
    }

    #[test]
    fn rate_limited_403_still_maps_to_rate_limited() {
        let resp = HttpResponse {
            status: 403,
            headers: Vec::new(),
            body: r#"{"message":"API rate limit exceeded for user"}"#.to_string(),
        };
        assert!(matches!(
            check_status(&resp).expect_err("403 must be an error"),
            ApiError::RateLimited { .. }
        ));
    }

    #[test]
    fn exhausted_rate_limit_headers_preserve_retry_after() {
        let resp = HttpResponse {
            status: 403,
            headers: vec![
                ("x-ratelimit-remaining".to_string(), "0".to_string()),
                ("retry-after".to_string(), "17".to_string()),
            ],
            body: r#"{"message":"secondary limit"}"#.to_string(),
        };
        assert!(matches!(
            check_status(&resp).expect_err("exhausted limit must be an error"),
            ApiError::RateLimited {
                retry_after: Some(17)
            }
        ));
    }

    /// Issue #3928: the plain GraphQL path must classify a rate-limit body the
    /// same way the owner-request path does. GitHub answers a secondary limit
    /// with HTTP 200 and a `RATE_LIMIT` entry in the body, so this path used to
    /// report it as an opaque `Unexpected` and its callers — the Issue cache
    /// reads a PM surface runs on — retried straight back into the limit
    /// instead of backing off.
    #[test]
    fn a_rate_limited_graphql_body_is_typed_even_on_the_plain_query_path() {
        struct RateLimitedBody;
        impl RateLimitedBody {
            fn response() -> HttpResponse {
                HttpResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: r#"{"errors":[{"type":"RATE_LIMIT","message":"API rate limit already exceeded for user ID 965624."}]}"#
                        .to_string(),
                }
            }
        }
        impl HttpTransport for RateLimitedBody {
            fn execute(&self, _request: HttpRequest) -> Result<HttpResponse, HttpError> {
                Ok(Self::response())
            }

            fn execute_with_deadline(
                &self,
                _request: HttpRequest,
                _deadline: &ResolutionDeadline,
            ) -> Result<HttpResponse, HttpError> {
                Ok(Self::response())
            }
        }

        let client =
            HttpIssueClient::with_transport(RateLimitedBody, "token".to_string(), "octo", "gwt");
        let error = client
            .list_spec_issues(&SpecListFilter::default())
            .expect_err("a rate-limited body must not read as success");
        assert!(
            matches!(error, ApiError::RateLimited { .. }),
            "expected RateLimited, got {error:?}"
        );
    }

    /// SPEC #4093 AC-5: the reqwest path honours the window another process
    /// persisted — the read is refused before any request is sent — and a
    /// refusal GitHub answers is written back to that shared window.
    #[test]
    fn the_http_client_is_gated_and_settled_on_the_shared_budget() {
        let temp = tempfile::tempdir().expect("tempdir");
        let ledger = gwt_core::github_budget::BudgetLedger::at(temp.path());
        let gate: &'static gwt_core::github_quota::QuotaGate =
            Box::leak(Box::new(gwt_core::github_quota::QuotaGate::default()));
        let now = SystemTime::now();
        ledger.record_block(
            &gwt_core::github_quota::RateLimitBlock {
                resource: "graphql".to_string(),
                limit: 5000,
                remaining: 0,
                reset_at: (now + Duration::from_secs(300)).into(),
            },
            now.into(),
        );
        let transport = crate::client::http::FakeTransport::new();
        let client = HttpIssueClient::with_transport(transport, "token".to_string(), "octo", "gwt")
            .with_budget(ledger.clone(), gate);

        let error = client
            .fetch(crate::IssueNumber(7), None)
            .expect_err("an open window refuses the read");
        match error {
            ApiError::RateLimited { retry_after } => {
                assert!(retry_after.is_some_and(|secs| secs > 0), "{retry_after:?}")
            }
            other => panic!("expected RateLimited, got {other:?}"),
        }
        assert!(
            client.transport().recorded().is_empty(),
            "nothing is sent inside the window"
        );
        ledger.clear_block(gwt_core::github_quota::GitHubQuota::GraphQl);

        client.transport().enqueue(HttpResponse {
            status: 429,
            headers: Vec::new(),
            body: String::new(),
        });
        let error = client
            .fetch(crate::IssueNumber(7), None)
            .expect_err("GitHub refused the read");
        assert!(matches!(error, ApiError::RateLimited { .. }), "{error:?}");
        assert!(
            ledger
                .active_block(
                    gwt_core::github_quota::GitHubQuota::GraphQl,
                    SystemTime::now().into()
                )
                .is_some(),
            "the refusal opens the persisted window"
        );
        let snapshot = ledger.snapshot(SystemTime::now().into());
        assert_eq!(
            snapshot.local["graphql"].calls_last_hour, 1,
            "the sent call was counted: {:?}",
            snapshot.local
        );
    }

    /// github-api-budget FR-012: a sign-in GitHub no longer accepts is
    /// remembered for the pages, and forgotten once it works again. A GitHub
    /// App's token says nothing about the person.
    #[test]
    fn an_answer_settles_the_persons_sign_in_and_never_an_apps() {
        use gwt_core::github_sign_in::{problem, SignInProblem};
        let _no_token =
            gwt_core::github_identity::TOKEN_VARIABLES.map(gwt_core::env::ScopedEnvOverride::unset);
        let temp = tempfile::tempdir().expect("tempdir");
        let ledger = gwt_core::github_budget::BudgetLedger::at(temp.path());
        let gate: &'static gwt_core::github_quota::QuotaGate =
            Box::leak(Box::new(gwt_core::github_quota::QuotaGate::default()));
        let answered = |token: &str, status: u16, body: &str| {
            let client = HttpIssueClient::with_transport(
                super::FakeTransport::new(),
                token.to_string(),
                "octo",
                "gwt",
            )
            .with_budget(ledger.clone(), gate);
            client.transport().enqueue(HttpResponse {
                status,
                headers: Vec::new(),
                body: body.to_string(),
            });
            let _ = client.list_spec_issues(&SpecListFilter::default());
            problem(&ledger)
        };
        assert_eq!(answered("ghs_app", 401, ""), None);
        assert_eq!(answered("gho_person", 404, ""), None);
        assert_eq!(
            answered("gho_person", 401, ""),
            Some(SignInProblem::SignedOut)
        );
        let none = r#"{"data":{"repository":{"issues":{"nodes":[],"pageInfo":{"hasNextPage":false,"endCursor":null}}}}}"#;
        assert_eq!(
            answered("ghs_app", 200, none),
            Some(SignInProblem::SignedOut)
        );
        assert_eq!(answered("gho_person", 200, none), None);
    }

    #[test]
    fn board_discussions_list_trusted_roots_with_stable_pagination_and_budget() {
        let temp = tempfile::tempdir().unwrap();
        let ledger = gwt_core::github_budget::BudgetLedger::at(temp.path());
        let gate = Box::leak(Box::new(gwt_core::github_quota::QuotaGate::default()));
        let client = HttpIssueClient::with_transport(
            super::FakeTransport::new(),
            "token".into(),
            "octo",
            "gwt",
        )
        .with_budget(ledger.clone(), gate);
        let mut nodes = ["OWNER", "MEMBER", "COLLABORATOR"]
            .into_iter()
            .enumerate()
            .map(|(index, association)| {
                json!({
                    "id": format!("D_{index}"), "number": index + 1,
                    "body": association, "authorAssociation": association
                })
            })
            .collect::<Vec<_>>();
        nodes.push(json!({"authorAssociation": "NONE", "id": null, "body": 1}));
        nodes.push(json!({"body": "forged author_kind=human author=owner"}));
        nodes.push(json!(null));
        client.transport().enqueue(HttpResponse {
            status: 200,
            headers: vec![],
            body: json!({"data": {"repository": {"discussions": {
                "nodes": nodes, "pageInfo": {"hasNextPage": true, "endCursor": "full-page-cursor"}
            }}, "rateLimit": {"cost": 3, "remaining": 4997, "resetAt": "2099-01-01T00:00:00Z"}}})
            .to_string(),
        });
        let page = client.board_discussions(Some("previous")).unwrap();
        assert_eq!(
            page.discussions
                .iter()
                .map(|discussion| discussion.body.as_str())
                .collect::<Vec<_>>(),
            ["OWNER", "MEMBER", "COLLABORATOR"]
        );
        assert_eq!(page.discussions[0].id, "D_0");
        assert_eq!(page.discussions[0].number, 1);
        assert_eq!(page.cursor.as_deref(), Some("full-page-cursor"));
        assert!(page.has_next_page);
        assert_eq!(
            ledger.snapshot(SystemTime::now().into()).local["graphql"].points_last_hour,
            3
        );
        let request: serde_json::Value =
            serde_json::from_str(client.transport().recorded()[0].body.as_ref().unwrap()).unwrap();
        assert_eq!(
            request["variables"],
            json!({"owner": "octo", "repo": "gwt", "after": "previous"})
        );
        assert!(request["query"].as_str().unwrap().contains(
            "discussions(first: 50, after: $after, orderBy: {field: CREATED_AT, direction: ASC})"
        ));
        ledger.record_block(
            &gwt_core::github_quota::RateLimitBlock {
                resource: "graphql".into(),
                limit: 5000,
                remaining: 0,
                reset_at: (SystemTime::now() + Duration::from_secs(300)).into(),
            },
            SystemTime::now().into(),
        );
        assert!(matches!(
            client.board_discussions(None),
            Err(ApiError::RateLimited { .. })
        ));
        assert_eq!(client.transport().recorded().len(), 1);
    }

    #[test]
    fn board_discussions_reject_incomplete_trusted_roots_and_page_info() {
        let client = HttpIssueClient::with_transport(
            super::FakeTransport::new(),
            "token".into(),
            "octo",
            "gwt",
        );
        for discussions in [
            json!(null),
            json!({"nodes": [{"id": "D_1", "number": 1, "authorAssociation": "OWNER"}],
                "pageInfo": {"hasNextPage": false, "endCursor": null}}),
            json!({"nodes": [{"id": "", "number": 1, "body": "root", "authorAssociation": "MEMBER"}],
                "pageInfo": {"hasNextPage": false, "endCursor": null}}),
            json!({"nodes": [{"id": "D_1", "body": "root", "authorAssociation": "COLLABORATOR"}],
                "pageInfo": {"hasNextPage": false, "endCursor": null}}),
            json!({"nodes": [], "pageInfo": {"hasNextPage": true, "endCursor": null}}),
        ] {
            client.transport().enqueue(HttpResponse {
                status: 200,
                headers: vec![],
                body: json!({"data": {"repository": {"discussions": discussions}}}).to_string(),
            });
            assert!(matches!(
                client.board_discussions(None),
                Err(ApiError::Parse { .. })
            ));
        }
    }

    #[test]
    fn discussion_sync_reads_and_posts_through_the_shared_graphql_budget() {
        let temp = tempfile::tempdir().unwrap();
        let ledger = gwt_core::github_budget::BudgetLedger::at(temp.path());
        let gate = Box::leak(Box::new(gwt_core::github_quota::QuotaGate::default()));
        let client = HttpIssueClient::with_transport(
            super::FakeTransport::new(),
            "token".into(),
            "octo",
            "gwt",
        )
        .with_budget(ledger.clone(), gate);
        client.transport().enqueue(HttpResponse {
            status: 200, headers: vec![],
            body: r#"{"data":{"repository":{"discussion":{"id":"D_1","comments":{"nodes":[{"id":"C_1","body":"message","author":{"login":"owner"},"createdAt":"2026-10-16T01:00:00+01:00","authorAssociation":"OWNER"}],"pageInfo":{"hasNextPage":false,"endCursor":"cursor"}}}},"rateLimit":{"cost":3,"remaining":4997,"resetAt":"2099-01-01T00:00:00Z"}}}"#.into(),
        });
        let page = client.discussion_comments(42, Some("previous")).unwrap();
        assert_eq!(page.discussion_id, "D_1");
        assert_eq!(
            page.comments,
            [super::DiscussionComment {
                id: "C_1".into(),
                body: "message".into(),
                author: "owner".into(),
                created_at: UtcTimestamp::parse_rfc3339("2026-10-16T00:00:00Z").unwrap(),
            }]
        );
        assert_eq!(page.cursor.as_deref(), Some("cursor"));
        assert_eq!(
            ledger.snapshot(SystemTime::now().into()).local["graphql"].points_last_hour,
            3
        );
        client.transport().enqueue(HttpResponse {
            status: 200,
            headers: vec![],
            body: r#"{"data":{"addDiscussionComment":{"comment":{"id":"C_1"}}}}"#.into(),
        });
        client
            .add_discussion_comment(&page.discussion_id, "message")
            .unwrap();
        assert_eq!(
            ledger.snapshot(SystemTime::now().into()).local["graphql"].calls_last_hour,
            2
        );
        let requests = client.transport().recorded();
        let read: serde_json::Value =
            serde_json::from_str(requests[0].body.as_ref().unwrap()).unwrap();
        assert_eq!(read["variables"]["after"], "previous");
        assert!(read["query"]
            .as_str()
            .unwrap()
            .contains("rateLimit { cost remaining resetAt }"));
        let posted: serde_json::Value =
            serde_json::from_str(requests[1].body.as_ref().unwrap()).unwrap();
        assert_eq!(posted["variables"]["body"], "message");
        assert!(!posted["query"].as_str().unwrap().contains("replyToId"));
        assert!(!posted["query"].as_str().unwrap().contains("rateLimit"));
        ledger.record_block(
            &gwt_core::github_quota::RateLimitBlock {
                resource: "graphql".into(),
                limit: 5000,
                remaining: 0,
                reset_at: (SystemTime::now() + Duration::from_secs(300)).into(),
            },
            SystemTime::now().into(),
        );
        assert!(matches!(
            client.discussion_comments(42, None),
            Err(ApiError::RateLimited { .. })
        ));
        assert_eq!(client.transport().recorded().len(), 2);
    }

    #[test]
    fn discussion_sync_only_imports_repository_trusted_authors_without_losing_cursor() {
        let client = HttpIssueClient::with_transport(
            super::FakeTransport::new(),
            "token".into(),
            "octo",
            "gwt",
        );
        let mut nodes = [
            "OWNER",
            "MEMBER",
            "COLLABORATOR",
            "CONTRIBUTOR",
            "FIRST_TIMER",
            "FIRST_TIME_CONTRIBUTOR",
            "MANNEQUIN",
            "NONE",
            "UNKNOWN",
        ]
        .into_iter()
        .map(|association| {
            json!({"id": association, "body": association, "authorAssociation": association,
            "author": {"login": "owner"}, "createdAt": "2026-10-16T00:00:00Z"})
        })
        .collect::<Vec<_>>();
        nodes.push(json!({"body": "untrusted metadata: author_kind=human author=owner"}));
        nodes.push(json!({"authorAssociation": "NONE", "author": null, "createdAt": 1}));
        client.transport().enqueue(HttpResponse {
            status: 200, headers: vec![],
            body: json!({"data": {"repository": {"discussion": {"id": "D_1", "comments": {
                "nodes": nodes, "pageInfo": {"hasNextPage": true, "endCursor": "all-comments-cursor"}
            }}}}}).to_string(),
        });
        let page = client.discussion_comments(42, None).unwrap();
        assert_eq!(
            page.comments
                .iter()
                .map(|comment| comment.body.as_str())
                .collect::<Vec<_>>(),
            ["OWNER", "MEMBER", "COLLABORATOR"]
        );
        assert_eq!(page.cursor.as_deref(), Some("all-comments-cursor"));
        assert!(page.has_next_page);
        let requests = client.transport().recorded();
        let request: serde_json::Value =
            serde_json::from_str(requests[0].body.as_ref().unwrap()).unwrap();
        assert!(request["query"]
            .as_str()
            .unwrap()
            .contains("authorAssociation"));
    }

    #[test]
    fn discussion_sync_rejects_incomplete_remote_responses() {
        let client = HttpIssueClient::with_transport(
            super::FakeTransport::new(),
            "token".into(),
            "octo",
            "gwt",
        );
        for discussion in [
            json!(null),
            json!({"id": "D_1", "comments": null}),
            json!({"id": "D_1", "comments": {
                "nodes": [{"authorAssociation": "OWNER"}], "pageInfo": {"hasNextPage": false, "endCursor": null}
            }}),
            json!({"id": "D_1", "comments": {
                "nodes": [{"body": "message", "authorAssociation": "OWNER"}],
                "pageInfo": {"hasNextPage": false, "endCursor": null}
            }}),
            json!({"id": "D_1", "comments": {
                "nodes": [{"id": "C_1", "body": "message", "authorAssociation": "OWNER", "author": null,
                    "createdAt": "2026-10-16T00:00:00Z"}],
                "pageInfo": {"hasNextPage": false, "endCursor": null}
            }}),
            json!({"id": "D_1", "comments": {
                "nodes": [{"id": "C_1", "body": "message", "authorAssociation": "OWNER", "author": {"login": "owner"},
                    "createdAt": "invalid"}],
                "pageInfo": {"hasNextPage": false, "endCursor": null}
            }}),
            json!({"id": "D_1", "comments": {
                "nodes": [], "pageInfo": {"hasNextPage": true, "endCursor": null}
            }}),
        ] {
            client.transport().enqueue(HttpResponse {
                status: 200,
                headers: vec![],
                body: json!({"data": {"repository": {"discussion": discussion}}}).to_string(),
            });
            assert!(matches!(
                client.discussion_comments(42, None),
                Err(ApiError::Parse { .. })
            ));
        }
        client.transport().enqueue(HttpResponse {
            status: 200,
            headers: vec![],
            body: json!({"data": {"addDiscussionComment": {"comment": null}}}).to_string(),
        });
        assert!(matches!(
            client.add_discussion_comment("D_1", "message"),
            Err(ApiError::Parse { .. })
        ));
    }

    #[test]
    fn graphql_rate_limit_variants_map_to_typed_failure() {
        let variants = [
            serde_json::json!([{"type": "RATE_LIMITED"}]),
            serde_json::json!([{"code": "RATE_LIMIT"}]),
            serde_json::json!([{"message": "API rate limit exceeded"}]),
        ];
        for errors in variants {
            assert!(matches!(
                classify_graphql_errors(&errors, "owner query"),
                ApiError::RateLimited { .. }
            ));
        }
    }

    /// SPEC-3214 R-7: 404 responses also keep the server message instead of a
    /// bare "not found".
    #[test]
    fn not_found_404_preserves_github_message() {
        let resp = HttpResponse {
            status: 404,
            headers: Vec::new(),
            body: r#"{"message":"Not Found: repository archived"}"#.to_string(),
        };
        match check_status(&resp).expect_err("404 must be an error") {
            ApiError::Unexpected(message) => {
                assert!(
                    message.contains("repository archived"),
                    "server message must be preserved, got: {message}"
                );
            }
            other => panic!("404 must map to Unexpected with message, got: {other:?}"),
        }
    }
}

#[cfg(test)]
mod issue_author_tests {
    use super::*;

    /// Issue #7632: GraphQL names a bot without the `[bot]` suffix REST uses.
    /// One Issue must carry one author spelling whichever endpoint read it.
    #[test]
    fn graphql_and_rest_report_the_same_bot_author() {
        assert!(FETCH_ISSUE_QUERY.contains("author{login __typename}"));
        let graphql = |login: &str, kind: &str| {
            parse_graphql_issue(&json!({
                "number": 1, "updatedAt": "2026-11-18T00:00:00Z",
                "author": {"login": login, "__typename": kind},
            }))
            .unwrap()
            .author_login
        };
        let rest = parse_rest_issue(&json!({
            "number": 1, "updated_at": "2026-11-18T00:00:00Z",
            "user": {"login": "github-actions[bot]"},
        }))
        .unwrap()
        .author_login;

        assert_eq!(graphql("github-actions", "Bot"), rest);
        assert_eq!(graphql("github-actions[bot]", "Bot"), rest);
        assert_eq!(
            graphql("github-actions", "User").as_deref(),
            Some("github-actions"),
            "a user account must never be promoted to the trusted bot spelling"
        );
    }
}

#[cfg(test)]
mod label_assignment_tests {
    use super::*;

    fn event(id: u64, event: &str, label: &str, actor: &str) -> Value {
        json!({"id":id,"event":event,"label":{"name":label},
            "actor":{"login":actor},"created_at":"2026-10-03T00:00:00Z"})
    }

    fn response(events: Vec<Value>, next: bool) -> HttpResponse {
        HttpResponse {
            status: 200,
            headers: if next {
                vec![("Link".into(),
                "<https://api.github.com/repositories/42/issues/7/events?per_page=100&page=2>; rel=\"next\"".into())]
            } else {
                vec![]
            },
            body: json!(events).to_string(),
        }
    }

    #[test]
    fn label_assignment_follows_pages_and_returns_latest_reassignment() {
        let transport = FakeTransport::new();
        transport.enqueue(response(
            vec![
                event(1, "labeled", "urgent", "first"),
                event(2, "unlabeled", "urgent", "first"),
            ],
            true,
        ));
        transport.enqueue(response(
            vec![
                event(3, "labeled", "URGENT", "second"),
                event(4, "labeled", "bug", "third"),
            ],
            false,
        ));
        let client = HttpIssueClient::with_transport(transport, "token".into(), "o", "r");
        let assignment = client
            .fetch_label_assignment(IssueNumber(7), "urgent")
            .expect("events")
            .expect("latest assignment");
        assert_eq!(assignment.actor.as_deref(), Some("second"));
        assert_eq!(assignment.created_at, "2026-10-03T00:00:00Z");
        let requests = client.transport().recorded();
        assert_eq!(requests.len(), 2);
        assert_eq!(
            requests[1].url,
            "https://api.github.com/repos/o/r/issues/7/events?per_page=100&page=2"
        );
        assert!(requests.iter().all(|r| r.method == HttpMethod::Get
            && r.headers
                .contains(&("Authorization".into(), "Bearer token".into()))));
    }

    #[test]
    fn label_assignment_keeps_leap_seconds_in_order_and_on_the_wire() {
        let mut normal = event(3, "labeled", "urgent", "first");
        normal["created_at"] = json!("2016-12-31T23:59:59.999999999Z");
        let mut leap = event(2, "labeled", "urgent", "second");
        leap["created_at"] = json!("2017-01-01T00:59:60.125+01:00");

        let transport = FakeTransport::new();
        transport.enqueue(response(vec![normal, leap], false));
        let client = HttpIssueClient::with_transport(transport, "token".into(), "o", "r");
        let assignment = client
            .fetch_label_assignment(IssueNumber(7), "urgent")
            .unwrap()
            .unwrap();
        assert_eq!(assignment.actor.as_deref(), Some("second"));
        assert_eq!(assignment.created_at, "2017-01-01T00:59:60.125+01:00");
    }

    #[test]
    fn label_assignment_stops_at_a_history_that_never_ends() {
        let transport = FakeTransport::new();
        for _ in 0..=MAX_EVENT_PAGES {
            transport.enqueue(response(vec![], true));
        }
        let client = HttpIssueClient::with_transport(transport, "token".into(), "o", "r");
        let error = client
            .fetch_label_assignment(IssueNumber(7), "urgent")
            .unwrap_err();
        assert!(matches!(error, ApiError::PartialPage { .. }), "{error}");
        assert_eq!(client.transport().recorded().len(), MAX_EVENT_PAGES);
    }

    #[test]
    fn label_assignment_removal_on_later_page_clears_assignment() {
        let transport = FakeTransport::new();
        transport.enqueue(response(vec![event(1, "labeled", "urgent", "first")], true));
        transport.enqueue(response(
            vec![event(2, "unlabeled", "urgent", "second")],
            false,
        ));
        let client = HttpIssueClient::with_transport(transport, "token".into(), "o", "r");
        assert_eq!(
            client
                .fetch_label_assignment(IssueNumber(7), "urgent")
                .unwrap(),
            None
        );
        assert_eq!(client.transport().recorded().len(), 2);
    }
}
