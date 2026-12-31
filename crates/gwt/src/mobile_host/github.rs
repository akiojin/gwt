//! The GitHub calls behind mobile connections (Issue #6476, FR-014 to FR-025).
//!
//! One private repository of the person's own holds one Issue per phone: the
//! phone rewrites the Issue body, this PC rewrites the Issue's one comment.
//! This PC uses the GitHub authentication gwt already has. A phone gets its
//! own token, limited by GitHub to that repository; the PC keeps it only to
//! revoke it, and to show it to the next phone if no phone took it. GitHub ends
//! every phone's token of the person when one is revoked. No error or log here carries a token, a body or a URL.

use reqwest::{header, Client, Method, RequestBuilder, Response, StatusCode};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};
use zeroize::Zeroizing;

/// The repository's fixed name and mark. A repository of this name without
/// the mark is somebody else's work and is never used.
pub const LINK_REPOSITORY: &str = "gwt-mobile-link";
pub const LINK_DESCRIPTION: &str =
    "Used by gwt to connect your phone. Holds no code; do not make it public.";
const ISSUE_TITLE: &str = "gwt mobile connection";
const EMPTY_BODY: &str = "{}";
const API_VERSION: &str = "2022-11-28";
const CALL_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
/// Below this much of the hourly allowance, gwt's own work goes first.
const LOW_ALLOWANCE: u64 = 500;
/// How many answers in a row may tell nothing while the person decides.
const PASSING_TROUBLES: u32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum GitHubError {
    #[error("GitHub could not be reached")]
    Unreachable,
    #[error("GitHub did not accept this PC's sign-in")]
    Unauthorized,
    #[error("GitHub no longer has the connection repository or its mailbox")]
    NotFound,
    #[error("This computer's GitHub account cannot see the repository your phones use; sign in to GitHub with the account that has it")]
    OtherAccount,
    #[error("The connection repository has a new address at GitHub")]
    Moved,
    #[error("GitHub asked gwt to wait {0} seconds")]
    Limited(u64),
    #[error("GitHub refused the request (HTTP {0}, {1})")]
    Refused(u16, Reason),
    #[error("GitHub answered in an unexpected form")]
    Invalid,
    #[error("a repository named gwt-mobile-link already exists and is not gwt's private one")]
    ForeignRepository,
    #[error("the phone's GitHub access reaches more than the connection repository")]
    TokenTooBroad,
    #[error("the GitHub approval was declined or expired")]
    NotApproved,
}

impl GitHubError {
    /// GitHub as a whole does not answer this PC now, so that the next call
    /// would fare no better.
    pub(super) fn ends_the_round(self) -> bool {
        matches!(
            self,
            Self::Unreachable
                | Self::Unauthorized
                | Self::OtherAccount
                | Self::Moved
                | Self::Limited(_)
        )
    }
}

/// The fixed names GitHub gives a refusal, from its documentation of the
/// device flow and of the REST API's `errors[].code`, and from RFC 6749. Only
/// these are ever shown or logged of an answer: other text could hold anything.
const REFUSAL_NAMES: [&str; 21] = [
    "access_denied",
    "authorization_pending",
    "bad_verification_code",
    "device_flow_disabled",
    "expired_token",
    "incorrect_client_credentials",
    "incorrect_device_code",
    "slow_down",
    "token_expired",
    "unsupported_grant_type",
    "unverified_user_email",
    "invalid_client",
    "invalid_grant",
    "invalid_request",
    "unauthorized_client",
    "already_exists",
    "invalid",
    "missing",
    "missing_field",
    "unprocessable",
    "custom",
];

/// What an answer that refused a call says of why.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Reason {
    /// One of [`REFUSAL_NAMES`].
    #[error("{0}")]
    Named(&'static str),
    #[error("a reason gwt does not know")]
    Unknown,
    #[error("no reason given")]
    Missing,
    #[error("not a JSON answer")]
    NotJson,
}

impl Reason {
    fn of_name(name: &str) -> Self {
        match REFUSAL_NAMES.into_iter().find(|known| *known == name) {
            Some(name) => Self::Named(name),
            None if name.is_empty() => Self::Missing,
            None => Self::Unknown,
        }
    }

    fn of_answer(answer: &serde_json::Value) -> Self {
        let codes = answer["errors"].as_array().into_iter().flatten();
        let mut reason = Self::Missing;
        for name in std::iter::once(&answer["error"]).chain(codes.map(|detail| &detail["code"])) {
            match name {
                serde_json::Value::Null => {}
                name => reason = Self::of_name(name.as_str().unwrap_or("not a name")),
            }
            if matches!(reason, Self::Named(_)) {
                break;
            }
        }
        reason
    }
}

/// What gwt asks GitHub for before it shows a QR code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairingStep {
    Repository,
    NewRepository,
    Code,
    Key,
    Reach,
    Mailbox,
}

impl std::fmt::Display for PairingStep {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Repository => "looking for the connection repository",
            Self::NewRepository => "creating the connection repository",
            Self::Code => "asking for the approval code",
            Self::Key => "asking for the phone's key",
            Self::Reach => "checking what the phone's key reaches",
            Self::Mailbox => "opening the phone's mailbox",
        })
    }
}

/// Where adding a phone stopped, and why.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{error} while gwt was {step}")]
pub struct PairingError {
    pub step: PairingStep,
    pub error: GitHubError,
}

impl PairingStep {
    pub(super) fn failed(self, error: GitHubError) -> PairingError {
        PairingError { step: self, error }
    }
}

/// The key GitHub gave out for one phone, not checked yet. The caller must
/// take back what [`GitHub::check_key`] refuses. Has no Debug implementation.
pub struct PhoneKey {
    pub token: Zeroizing<String>,
    expires: bool,
}

/// What GitHub counts apart. A wait it asks of one says nothing of the others.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Allowance {
    /// Calls with the person's sign-in, also a phone's key.
    Person,
    /// Asking for a phone's key.
    Approval,
    /// Withdrawing a key, which needs no sign-in.
    Withdrawal,
}

/// Until when GitHub asked gwt to stay away. Every call goes by it, whoever
/// asked for the call. It outlives one turn of phone connections, so that
/// turning them off and on is no way around it.
#[derive(Clone)]
pub struct GitHubWaits {
    now: fn() -> u64,
    until: Arc<[AtomicU64; 3]>,
}

/// An hour, and some for a clock that was put right meanwhile. A longer wait
/// is not believed: the clock was set back.
const LONGEST_WAIT: u64 = 3600 + 300;

impl GitHubWaits {
    pub fn new(now: fn() -> u64) -> Self {
        Self {
            now,
            until: Arc::default(),
        }
    }

    pub(super) fn now(&self) -> u64 {
        (self.now)()
    }

    /// Unix time when gwt may call again, while it may not.
    pub(super) fn until(&self, allowance: Allowance) -> Option<u64> {
        let until = self.until[allowance as usize].load(Ordering::Acquire);
        let left = until.checked_sub((self.now)())?;
        (1..=LONGEST_WAIT).contains(&left).then_some(until)
    }

    fn left(&self, allowance: Allowance) -> Result<(), GitHubError> {
        match self.until(allowance) {
            Some(until) => Err(GitHubError::Limited(
                until.saturating_sub((self.now)()).max(1),
            )),
            None => Ok(()),
        }
    }

    fn note<T>(
        &self,
        allowance: Allowance,
        answer: Result<T, GitHubError>,
    ) -> Result<T, GitHubError> {
        if let Err(GitHubError::Limited(seconds)) = answer {
            self.until[allowance as usize].store((self.now)() + seconds, Ordering::Release);
        }
        answer
    }
}

/// gwt's public GitHub App. None of these values is a secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MobileApp {
    pub client_id: String,
    /// `https://github.com/apps/<slug>`.
    pub slug: String,
    /// The origin that serves the phone's page.
    pub page_origin: String,
}

impl MobileApp {
    /// Where the person lets the App into the connection repository only.
    pub fn install_url(&self) -> String {
        format!("https://github.com/apps/{}/installations/new", self.slug)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinkRepository {
    /// Which repository it is: this stays when the person's name changes.
    pub id: u64,
    /// `owner/name`.
    pub full_name: String,
}

/// One phone's place in the repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Slot {
    pub issue: u64,
    pub comment: u64,
}

/// What the person types at GitHub to approve one phone.
pub struct DeviceApproval {
    pub user_code: String,
    pub verification_uri: String,
    pub expires_in: u64,
    device_code: Zeroizing<String>,
    interval: u64,
}

/// One look at every open mailbox.
#[derive(Debug, PartialEq, Eq)]
pub struct Look {
    /// `None`: nothing changed since the last look, at no cost.
    pub bodies: Option<Vec<(u64, String)>>,
    /// GitHub's minimum wait before the next look, if it gave one.
    pub wait: Option<u64>,
    /// Little of the hourly allowance is left.
    pub low: bool,
}

#[derive(Deserialize)]
struct Login {
    login: String,
}

#[derive(Deserialize)]
struct RepositoryView {
    id: u64,
    full_name: String,
    private: bool,
    description: Option<String>,
    owner: Login,
}

#[derive(Deserialize)]
struct IssueView {
    number: u64,
    body: Option<String>,
}

#[derive(Deserialize)]
struct Identified {
    id: u64,
}

#[derive(Deserialize)]
struct Installations {
    installations: Vec<Identified>,
}

#[derive(Deserialize)]
struct Repositories {
    total_count: u64,
    repositories: Vec<Identified>,
}

#[derive(Deserialize)]
struct DeviceCodeView {
    device_code: String,
    user_code: String,
    verification_uri: String,
    expires_in: u64,
    interval: u64,
}

/// GitHub may name a refusal in an answer that says 200, too.
#[derive(Deserialize)]
#[serde(untagged)]
enum DeviceCodeAnswer {
    Code(DeviceCodeView),
    Refused { error: String },
}

#[derive(Deserialize)]
struct TokenView {
    access_token: Option<String>,
    /// Present only when the App hands out tokens that expire.
    expires_in: Option<u64>,
    error: Option<String>,
}

/// GitHub's API and website origins.
#[derive(Debug, Clone)]
pub struct Endpoints {
    pub api: String,
    pub web: String,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            api: "https://api.github.com".into(),
            web: "https://github.com".into(),
        }
    }
}

/// Has no Debug implementation: it holds the PC's token.
pub struct GitHub {
    client: Client,
    endpoints: Endpoints,
    token: Zeroizing<String>,
    etag: Option<String>,
    /// Told of every call that spends the person's hourly allowance.
    meter: Arc<dyn Fn() + Send + Sync>,
    waits: GitHubWaits,
}

impl GitHub {
    pub fn new(
        endpoints: Endpoints,
        token: Zeroizing<String>,
        meter: Arc<dyn Fn() + Send + Sync>,
        waits: GitHubWaits,
    ) -> Result<Self, GitHubError> {
        let client = Client::builder()
            .user_agent("gwt")
            .timeout(CALL_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| GitHubError::Invalid)?;
        Ok(Self {
            client,
            endpoints,
            token,
            etag: None,
            meter,
            waits,
        })
    }

    /// For the one call that needs no sign-in: [`Self::revoke_token`].
    pub fn signed_out(
        endpoints: Endpoints,
        meter: Arc<dyn Fn() + Send + Sync>,
        waits: GitHubWaits,
    ) -> Result<Self, GitHubError> {
        Self::new(endpoints, Zeroizing::default(), meter, waits)
    }

    /// Send one call, unless GitHub asked gwt to wait with calls like it.
    async fn send(
        &self,
        allowance: Allowance,
        request: RequestBuilder,
    ) -> Result<Response, GitHubError> {
        self.waits.left(allowance)?;
        let answer = match request.send().await {
            Ok(response) => check(allowance, response).await,
            Err(_) => Err(GitHubError::Unreachable),
        };
        self.waits.note(allowance, answer)
    }

    fn api(&self, method: Method, path: &str, token: Option<&str>) -> RequestBuilder {
        let request = self
            .client
            .request(method, format!("{}{path}", self.endpoints.api))
            .header(header::ACCEPT, "application/vnd.github+json")
            .header("X-GitHub-Api-Version", API_VERSION);
        match token {
            Some(token) => request.bearer_auth(token),
            None => request,
        }
    }

    async fn own<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> Result<T, GitHubError> {
        self.waits.left(Allowance::Person)?;
        (self.meter)();
        let mut request = self.api(method, path, Some(&self.token));
        if let Some(body) = body {
            request = request.json(&body);
        }
        read(self.send(Allowance::Person, request).await?).await
    }

    /// The person's connection repository, or `None` if there is none yet.
    pub async fn find_repository(&self) -> Result<Option<LinkRepository>, GitHubError> {
        let me: Login = self.own(Method::GET, "/user", None).await?;
        let path = format!("/repos/{}/{LINK_REPOSITORY}", me.login);
        match self.own::<RepositoryView>(Method::GET, &path, None).await {
            Ok(found) => own_repository(found, &me.login).map(Some),
            Err(GitHubError::NotFound) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Create it. Only after the person agreed on this PC (FR-014), and only
    /// where [`Self::find_repository`] found none.
    pub async fn create_repository(&self) -> Result<LinkRepository, GitHubError> {
        let created: RepositoryView = self
            .own(
                Method::POST,
                "/user/repos",
                Some(serde_json::json!({
                    "name": LINK_REPOSITORY,
                    "description": LINK_DESCRIPTION,
                    "private": true,
                    "has_issues": true,
                    "has_projects": false,
                    "has_wiki": false,
                })),
            )
            .await?;
        let owner = created.owner.login.clone();
        own_repository(created, &owner)
    }

    /// A new empty mailbox.
    pub async fn open_slot(&self, repository: &LinkRepository) -> Result<Slot, GitHubError> {
        let issues = format!("/repos/{}/issues", repository.full_name);
        let issue: IssueView = self
            .own(
                Method::POST,
                &issues,
                Some(serde_json::json!({"title": ISSUE_TITLE, "body": EMPTY_BODY})),
            )
            .await?;
        let comment: Identified = self
            .own(
                Method::POST,
                &format!("{issues}/{}/comments", issue.number),
                Some(serde_json::json!({"body": EMPTY_BODY})),
            )
            .await?;
        Ok(Slot {
            issue: issue.number,
            comment: comment.id,
        })
    }

    /// Leave this PC's last word in a mailbox and close it for good.
    pub async fn close_slot(
        &self,
        repository: &LinkRepository,
        slot: Slot,
        ended: &str,
    ) -> Result<(), GitHubError> {
        match self.write_answer(repository, slot, ended).await {
            Ok(()) | Err(GitHubError::NotFound) => {}
            Err(error) => return Err(error),
        }
        let path = format!("/repos/{}/issues/{}", repository.full_name, slot.issue);
        self.own::<serde::de::IgnoredAny>(
            Method::PATCH,
            &path,
            Some(serde_json::json!({"body": EMPTY_BODY, "state": "closed"})),
        )
        .await?;
        Ok(())
    }

    pub async fn write_answer(
        &self,
        repository: &LinkRepository,
        slot: Slot,
        body: &str,
    ) -> Result<(), GitHubError> {
        let path = format!(
            "/repos/{}/issues/comments/{}",
            repository.full_name, slot.comment
        );
        self.own::<serde::de::IgnoredAny>(
            Method::PATCH,
            &path,
            Some(serde_json::json!({ "body": body })),
        )
        .await?;
        Ok(())
    }

    /// The numbers of the open mailboxes, of whichever computer.
    pub async fn open_mailboxes(
        &self,
        repository: &LinkRepository,
    ) -> Result<Vec<u64>, GitHubError> {
        let path = format!(
            "/repos/{}/issues?state=open&per_page=100",
            repository.full_name
        );
        let issues: Vec<IssueView> = self.own(Method::GET, &path, None).await?;
        Ok(issues.into_iter().map(|issue| issue.number).collect())
    }

    /// Look at every open mailbox. An unchanged answer costs no allowance.
    pub async fn look(&mut self, repository: &LinkRepository) -> Result<Look, GitHubError> {
        self.waits.left(Allowance::Person)?;
        let path = format!(
            "/repos/{}/issues?state=open&sort=created&direction=desc&per_page=100",
            repository.full_name
        );
        let mut request = self.api(Method::GET, &path, Some(&self.token));
        if let Some(etag) = &self.etag {
            request = request.header(header::IF_NONE_MATCH, etag);
        }
        let response = request.send().await.map_err(|_| GitHubError::Unreachable)?;
        let number = |name: &str| {
            response
                .headers()
                .get(name)
                .and_then(|value| value.to_str().ok()?.parse::<u64>().ok())
        };
        let wait = number("x-poll-interval");
        let low = number("x-ratelimit-remaining").is_some_and(|left| left < LOW_ALLOWANCE);
        if response.status() == StatusCode::NOT_MODIFIED {
            return Ok(Look {
                bodies: None,
                wait,
                low,
            });
        }
        (self.meter)();
        let response = self
            .waits
            .note(Allowance::Person, check(Allowance::Person, response).await)?;
        let etag = response
            .headers()
            .get(header::ETAG)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let issues: Vec<IssueView> = read(response).await?;
        self.etag = etag;
        Ok(Look {
            bodies: Some(
                issues
                    .into_iter()
                    .map(|issue| (issue.number, issue.body.unwrap_or_default()))
                    .collect(),
            ),
            wait,
            low,
        })
    }

    /// Ask GitHub for the code the person approves one phone with.
    pub async fn start_approval(&self, app: &MobileApp) -> Result<DeviceApproval, GitHubError> {
        let request = self
            .client
            .post(format!("{}/login/device/code", self.endpoints.web))
            .header(header::ACCEPT, "application/json")
            .form(&[("client_id", app.client_id.as_str())]);
        let view = match read(self.send(Allowance::Approval, request).await?).await? {
            DeviceCodeAnswer::Code(view) => view,
            DeviceCodeAnswer::Refused { error } => {
                return Err(GitHubError::Refused(200, Reason::of_name(&error)))
            }
        };
        // Shown to the person as a link: never anywhere but GitHub.
        let expected = format!("{}/login/device", self.endpoints.web);
        if view.verification_uri != expected {
            return Err(GitHubError::Invalid);
        }
        Ok(DeviceApproval {
            user_code: view.user_code,
            verification_uri: view.verification_uri,
            expires_in: view.expires_in,
            device_code: Zeroizing::new(view.device_code),
            interval: view.interval.max(1),
        })
    }

    /// Wait for the approval, then return the phone's key.
    pub async fn finish_approval(
        &self,
        app: &MobileApp,
        approval: DeviceApproval,
        repository: &LinkRepository,
        cancel: &AtomicBool,
    ) -> Result<PhoneKey, PairingError> {
        let failed = |error| PairingStep::Key.failed(error);
        let repository_id = repository.id.to_string();
        let mut interval = approval.interval;
        let mut troubles = 0;
        let deadline =
            tokio::time::Instant::now() + Duration::from_secs(approval.expires_in.min(900));
        loop {
            tokio::time::sleep(Duration::from_secs(interval)).await;
            if tokio::time::Instant::now() >= deadline || cancel.load(Ordering::Acquire) {
                return Err(failed(GitHubError::NotApproved));
            }
            let request = self
                .client
                .post(format!("{}/login/oauth/access_token", self.endpoints.web))
                .header(header::ACCEPT, "application/json")
                .form(&[
                    ("client_id", app.client_id.as_str()),
                    ("device_code", approval.device_code.as_str()),
                    ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                    ("repository_id", repository_id.as_str()),
                ]);
            let answer = match self.send(Allowance::Approval, request).await {
                Ok(response) => read::<TokenView>(response).await,
                Err(error) => Err(error),
            };
            let answer = match answer {
                Ok(answer) => answer,
                // The standard's status for these names is 400, GitHub's
                // documented one 200: the name counts, not the status.
                Err(error @ GitHubError::Refused(_, Reason::Named(name))) => {
                    interval += still_waiting(name, error).map_err(failed)?;
                    troubles = 0;
                    continue;
                }
                // GitHub said nothing of the approval, which still stands. A
                // few such answers may pass; more end it.
                Err(error @ (GitHubError::Unreachable | GitHubError::Refused(400, _)))
                    if troubles < PASSING_TROUBLES =>
                {
                    troubles += 1;
                    tracing::info!(step = %PairingStep::Key, %error, troubles, "asking GitHub again");
                    continue;
                }
                Err(error) => return Err(failed(error)),
            };
            if let Some(token) = answer.access_token.map(Zeroizing::new) {
                return Ok(PhoneKey {
                    token,
                    expires: answer.expires_in.is_some(),
                });
            }
            let name = answer.error.unwrap_or_default();
            let refused = GitHubError::Refused(200, Reason::of_name(&name));
            interval += still_waiting(&name, refused).map_err(failed)?;
            troubles = 0;
        }
    }

    /// A key must reach the connection repository, nothing else, and last.
    pub async fn check_key(
        &self,
        key: &PhoneKey,
        repository: &LinkRepository,
    ) -> Result<(), PairingError> {
        // The phone cannot renew a token, so an App set up to expire them
        // would silently stop working in hours.
        if key.expires {
            return Err(PairingStep::Key.failed(GitHubError::Invalid));
        }
        self.check_reach(&key.token, repository)
            .await
            .map_err(|error| PairingStep::Reach.failed(error))
    }

    /// GitHub silently ignores a `repository_id` the App cannot reach, so the
    /// token's real reach is read back.
    pub(super) async fn check_reach(
        &self,
        token: &str,
        repository: &LinkRepository,
    ) -> Result<(), GitHubError> {
        let request = self.api(Method::GET, "/user/installations?per_page=100", Some(token));
        let found: Installations = read(self.send(Allowance::Person, request).await?).await?;
        let mut reached = false;
        for installation in found.installations {
            let path = format!(
                "/user/installations/{}/repositories?per_page=2",
                installation.id
            );
            let list: Repositories = read(
                self.send(Allowance::Person, self.api(Method::GET, &path, Some(token)))
                    .await?,
            )
            .await?;
            match (list.total_count, list.repositories.as_slice()) {
                (0, []) => {}
                (1, [only]) if only.id == repository.id => reached = true,
                _ => return Err(GitHubError::TokenTooBroad),
            }
        }
        reached.then_some(()).ok_or(GitHubError::NotFound)
    }

    /// Revoke a phone's token, and with it every other one that the person's
    /// phones have for any computer: GitHub ends the App's whole authorization.
    /// GitHub takes this call without a sign-in.
    pub async fn revoke_token(&self, token: &str) -> Result<(), GitHubError> {
        let request = self
            .api(Method::POST, "/credentials/revoke", None)
            .json(&serde_json::json!({ "credentials": [token] }));
        self.send(Allowance::Withdrawal, request).await.map(|_| ())
    }
}

fn own_repository(found: RepositoryView, login: &str) -> Result<LinkRepository, GitHubError> {
    if !found.private
        || !found.owner.login.eq_ignore_ascii_case(login)
        || found.description.as_deref() != Some(LINK_DESCRIPTION)
        || found.full_name.split_once('/').map(|(_, name)| name) != Some(LINK_REPOSITORY)
    {
        return Err(GitHubError::ForeignRepository);
    }
    Ok(LinkRepository {
        id: found.id,
        full_name: found.full_name,
    })
}

/// By how much to slow down while the person has not decided yet, or what else
/// GitHub's name for its answer means.
fn still_waiting(name: &str, otherwise: GitHubError) -> Result<u64, GitHubError> {
    match name {
        "authorization_pending" => Ok(0),
        "slow_down" => Ok(5),
        "access_denied" | "expired_token" | "token_expired" => Err(GitHubError::NotApproved),
        _ => Err(otherwise),
    }
}

/// The answer if it is a success. Of a refused one only the status and the
/// [`Reason`] leave this function.
async fn check(allowance: Allowance, response: Response) -> Result<Response, GitHubError> {
    match refusal(&response) {
        None => return Ok(response),
        // Neither a sign-in nor the repository takes part in asking for a key.
        Some(GitHubError::Unauthorized | GitHubError::NotFound)
            if allowance == Allowance::Approval => {}
        // The person has another name at GitHub now. gwt follows no redirect.
        Some(GitHubError::Refused(301 | 307 | 308, _)) if allowance == Allowance::Person => {
            return Err(GitHubError::Moved)
        }
        Some(GitHubError::Refused(..)) => {}
        Some(error) => return Err(error),
    }
    let status = response.status().as_u16();
    // One key's refusal must not keep the next key waiting for its words.
    if allowance == Allowance::Withdrawal {
        return Err(GitHubError::Refused(status, Reason::Missing));
    }
    let reason = match read(response).await {
        Ok(answer) => Reason::of_answer(&answer),
        Err(GitHubError::Unreachable) => return Err(GitHubError::Unreachable),
        Err(_) => Reason::NotJson,
    };
    Err(GitHubError::Refused(status, reason))
}

fn refusal(response: &Response) -> Option<GitHubError> {
    let status = response.status();
    if status.is_success() {
        return None;
    }
    let number = |name: &str| {
        response
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok()?.parse::<u64>().ok())
    };
    if matches!(
        status,
        StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS
    ) {
        if let Some(wait) = number("retry-after") {
            return Some(GitHubError::Limited(wait.clamp(1, 3600)));
        }
        if number("x-ratelimit-remaining") == Some(0) {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_secs());
            let wait = number("x-ratelimit-reset").map_or(60, |reset| reset.saturating_sub(now));
            return Some(GitHubError::Limited(wait.clamp(1, 3600)));
        }
        if status == StatusCode::TOO_MANY_REQUESTS {
            return Some(GitHubError::Limited(60));
        }
    }
    Some(match status {
        StatusCode::UNAUTHORIZED => GitHubError::Unauthorized,
        StatusCode::NOT_FOUND | StatusCode::GONE => GitHubError::NotFound,
        status if status.is_server_error() => GitHubError::Unreachable,
        status => GitHubError::Refused(status.as_u16(), Reason::Missing),
    })
}

async fn read<T: DeserializeOwned>(mut response: Response) -> Result<T, GitHubError> {
    let mut bytes = Zeroizing::new(Vec::new());
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| GitHubError::Unreachable)?
    {
        if bytes.len() + chunk.len() > MAX_RESPONSE_BYTES {
            return Err(GitHubError::Invalid);
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| GitHubError::Invalid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_not_yet_and_slower_keep_waiting() {
        let otherwise = GitHubError::Refused(400, Reason::Missing);
        assert_eq!(still_waiting("authorization_pending", otherwise), Ok(0));
        assert_eq!(still_waiting("slow_down", otherwise), Ok(5));
        for ended in ["access_denied", "expired_token", "token_expired"] {
            let answer = still_waiting(ended, otherwise);
            assert_eq!(answer, Err(GitHubError::NotApproved), "{ended}");
        }
        for refused in ["incorrect_device_code", "", "something else"] {
            assert_eq!(still_waiting(refused, otherwise), Err(otherwise));
        }
    }
}
