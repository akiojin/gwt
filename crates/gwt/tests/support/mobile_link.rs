//! A local GitHub stand-in and a PC whose phone connections use it
//! (Issue #6476). The stand-in answers only the calls the feature makes and
//! refuses what GitHub would refuse: an unknown token, a phone's token outside
//! the connection repository, and anything after a revocation. As GitHub does,
//! it ends every phone's token when one is revoked.

use axum::{
    body::Bytes,
    extract::{Path, State},
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    routing::{get, patch, post},
    Json, Router,
};
use gwt::{
    agent_capability::AgentCapabilityRegistry,
    mobile_connection::MobileInputRequest,
    mobile_host::{
        github::{Endpoints, GitHubWaits, MobileApp, LINK_DESCRIPTION, LINK_REPOSITORY},
        link::LinkSetup,
        panel::{PanelAction, PanelContext},
        MobileHost,
    },
    mobile_project::{MobileProjectRequest, MobileProjectRow},
    mobile_screen::{MobileScreenRequest, ScreenFiles, UploadStep},
    mobile_transport::MobileSessionLauncher,
    persistence::{default_workspace_state, ProjectKind},
    project_transport::{ClientHub, ClientScope, OutboundEvent, TransportEvent, TransportState},
    protocol::{BackendEvent, ProjectTabView, WorkspaceView},
};
use gwt_core::repo_hash::ProjectKey;
use serde_json::{json, Value};
use std::{
    cell::RefCell,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, MutexGuard,
    },
    time::Duration,
};
use zeroize::Zeroizing;

pub const PC_TOKEN: &str = "stand-in";
/// Another account of the person's, which has no repository.
const OTHER_TOKEN: &str = "stand-in-other";
const OTHER: &str = "octo-other";
pub const OWNER: &str = "octo-person";
/// The same person's name after they changed it at GitHub.
pub const NEW_NAME: &str = "octo-renamed";
pub const PAGE_ORIGIN: &str = "https://phone.gwt.test";
pub const PROJECT: &str = "0123456789abcdef";
/// Another project that is open on the same computer.
pub const SECOND_PROJECT: &str = "fedcba9876543210";
pub const PANE: &str = "claude-1";
const REPOSITORY_ID: u64 = 77;

pub struct Mailbox {
    pub number: u64,
    pub comment: u64,
    pub body: String,
    pub answer: String,
    pub open: bool,
}

#[derive(Default)]
pub struct GitHubState {
    pub repository: Option<Value>,
    pub mailboxes: Vec<Mailbox>,
    /// Phones' tokens that still work.
    pub tokens: Vec<String>,
    pub revoked: Vec<String>,
    /// The person approves at once unless a test says otherwise.
    pub declined: bool,
    /// Another repository the phone's token reaches.
    pub too_broad: bool,
    pub expiring_tokens: bool,
    pub down: bool,
    /// The PC used up its hourly allowance: seconds until GitHub answers again.
    pub limited: Option<u64>,
    /// The same for withdrawing keys, which GitHub counts apart.
    pub withdrawals_limited: Option<u64>,
    /// The person has not approved the phone at GitHub yet.
    pub undecided: bool,
    /// Answers given once each instead of the usual one, to the first call
    /// whose `METHOD /path` starts like this. A string is sent as it is,
    /// and in place of `null` the connection breaks after the status.
    pub answers: Vec<(&'static str, u16, Value)>,
    /// Calls that start like this get no answer until it is taken away.
    pub stalled: Option<&'static str>,
    /// A mailbox GitHub refuses to change, as for a locked conversation.
    pub frozen: Option<u64>,
    /// The list still shows mailboxes that were just closed.
    pub list_lags: bool,
    /// The person has [`NEW_NAME`] now. The old address leads to the new one.
    pub renamed: bool,
    /// Somebody else has the person's old name now, and there is nothing of
    /// the person's under it.
    pub name_taken: bool,
    /// A mailbox that somebody moved to another repository.
    pub transferred: Option<u64>,
    /// A mailbox that somebody deleted at GitHub.
    pub deleted: Option<u64>,
    /// Bumped by every write: the answer to `If-None-Match`.
    pub version: u64,
    /// `METHOD /path status` of every call.
    pub calls: Vec<String>,
    issued: u64,
}

#[derive(Clone, Default)]
pub struct GitHub(pub Arc<Mutex<GitHubState>>);

impl GitHub {
    pub fn lock(&self) -> MutexGuard<'_, GitHubState> {
        self.0.lock().unwrap()
    }

    pub fn router(&self) -> Router {
        let repo = "/repos/{owner}/{name}";
        Router::new()
            .route("/user", get(login))
            .route("/user/repos", post(create_repository))
            .route(repo, get(read_repository))
            .route(
                &format!("{repo}/issues"),
                get(list_issues).post(create_issue),
            )
            .route(&format!("{repo}/issues/{{number}}"), patch(write_issue))
            .route(
                &format!("{repo}/issues/{{number}}/comments"),
                post(create_comment),
            )
            .route(
                &format!("{repo}/issues/comments/{{id}}"),
                get(read_comment).patch(write_comment),
            )
            .route("/user/installations", get(installations))
            .route("/user/installations/{id}/repositories", get(reached))
            .route("/credentials/revoke", post(revoke))
            .route("/login/device/code", post(device_code))
            .route("/login/oauth/access_token", post(access_token))
            .layer(axum::middleware::from_fn_with_state(self.clone(), admit))
            .with_state(self.clone())
    }
}

/// What the browser may read across origins, as GitHub's API allows it.
fn shared(mut response: Response) -> Response {
    let headers = response.headers_mut();
    for (name, value) in [
        (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
        (header::ACCESS_CONTROL_EXPOSE_HEADERS, "ETag"),
        (
            header::ACCESS_CONTROL_ALLOW_HEADERS,
            "Authorization, Content-Type, If-None-Match, X-GitHub-Api-Version",
        ),
        (
            header::ACCESS_CONTROL_ALLOW_METHODS,
            "GET, POST, PATCH, PUT, DELETE",
        ),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    response
}

async fn admit(
    State(github): State<GitHub>,
    request: axum::extract::Request,
    next: Next,
) -> Response {
    if request.method() == Method::OPTIONS {
        return shared(StatusCode::NO_CONTENT.into_response());
    }
    let (method, path) = (request.method().clone(), request.uri().path().to_owned());
    let token = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok()?.strip_prefix("Bearer "))
        .map(str::to_owned);
    let open = path.starts_with("/login/") || path == "/credentials/revoke";
    let limited = {
        let state = github.lock();
        match path.as_str() {
            "/credentials/revoke" => state.withdrawals_limited,
            _ => state.limited.filter(|_| token.as_deref() == Some(PC_TOKEN)),
        }
    };
    let refused = {
        let state = github.lock();
        let phone = token
            .as_ref()
            .is_some_and(|token| state.tokens.contains(token));
        if state.down {
            Some(StatusCode::BAD_GATEWAY)
        } else if limited.is_some() {
            Some(StatusCode::TOO_MANY_REQUESTS)
        } else if state.name_taken && path.starts_with(&format!("/repos/{OWNER}/")) {
            Some(StatusCode::NOT_FOUND)
        } else if (state.renamed && path.starts_with(&format!("/repos/{OWNER}/")))
            || state
                .transferred
                .is_some_and(|issue| path.ends_with(&format!("/issues/{issue}")))
        {
            Some(StatusCode::MOVED_PERMANENTLY)
        } else if token.as_deref() == Some(OTHER_TOKEN) {
            // What another account may not see is not there for it.
            path.starts_with("/repos/").then_some(StatusCode::NOT_FOUND)
        } else if open || token.as_deref() == Some(PC_TOKEN) {
            None
        } else if !phone {
            Some(StatusCode::UNAUTHORIZED)
        } else if path.starts_with(&format!("/repos/{OWNER}/{LINK_REPOSITORY}/issues"))
            || path.starts_with(&format!("/repos/{NEW_NAME}/{LINK_REPOSITORY}/issues"))
            || path.starts_with("/user/installations")
        {
            None
        } else {
            Some(StatusCode::NOT_FOUND)
        }
    };
    let call = format!("{method} {path}");
    let stalls = || {
        let stalled = github.lock().stalled;
        stalled.is_some_and(|start| call.starts_with(start))
    };
    while stalls() {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let scripted = {
        let mut state = github.lock();
        let at = state
            .answers
            .iter()
            .position(|(start, ..)| call.starts_with(start));
        at.map(|at| state.answers.remove(at))
    };
    let mut response = match (scripted, refused) {
        (Some((_, status, body)), _) => {
            let status = StatusCode::from_u16(status).unwrap();
            match body {
                Value::Null => {
                    let broken = std::io::Error::other("the connection broke");
                    let body = futures_util::stream::iter([Ok("{"), Err(broken)]);
                    (status, axum::body::Body::from_stream(body)).into_response()
                }
                Value::String(text) => (status, text).into_response(),
                body => (status, Json(body)).into_response(),
            }
        }
        (None, Some(status)) => status.into_response(),
        (None, None) => next.run(request).await,
    };
    if let Some(seconds) = limited {
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from(seconds));
    }
    github
        .lock()
        .calls
        .push(format!("{method} {path} {}", response.status().as_u16()));
    shared(response)
}

async fn login(State(github): State<GitHub>, headers: HeaderMap) -> Json<Value> {
    let other = headers[header::AUTHORIZATION] == format!("Bearer {OTHER_TOKEN}").as_str();
    let person = match github.lock().renamed {
        true => NEW_NAME,
        false => OWNER,
    };
    Json(json!({"login": if other { OTHER } else { person }}))
}

async fn create_repository(State(github): State<GitHub>, Json(body): Json<Value>) -> Response {
    assert_eq!(body["private"], true, "the repository must be private");
    let view = json!({
        "id": REPOSITORY_ID,
        "full_name": format!("{OWNER}/{}", body["name"].as_str().unwrap()),
        "private": true,
        "description": body["description"],
        "owner": {"login": OWNER},
    });
    github.lock().repository = Some(view.clone());
    (StatusCode::CREATED, Json(view)).into_response()
}

async fn read_repository(State(github): State<GitHub>) -> Response {
    let state = github.lock();
    match state.repository.clone() {
        Some(mut view) => {
            if state.renamed {
                view["full_name"] = json!(format!("{NEW_NAME}/{LINK_REPOSITORY}"));
                view["owner"]["login"] = json!(NEW_NAME);
            }
            Json(view).into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn list_issues(State(github): State<GitHub>, headers: HeaderMap) -> Response {
    let state = github.lock();
    let etag = format!("\"v{}\"", state.version);
    if headers
        .get(header::IF_NONE_MATCH)
        .is_some_and(|seen| *seen == etag.as_str())
    {
        return (StatusCode::NOT_MODIFIED, [(header::ETAG, etag)]).into_response();
    }
    let open: Vec<_> = state
        .mailboxes
        .iter()
        .filter(|mailbox| mailbox.open || state.list_lags)
        .map(|mailbox| json!({"number": mailbox.number, "body": mailbox.body}))
        .collect();
    ([(header::ETAG, etag)], Json(open)).into_response()
}

async fn create_issue(State(github): State<GitHub>, Json(body): Json<Value>) -> Response {
    let mut state = github.lock();
    let number = state.mailboxes.len() as u64 + 1;
    let body = body["body"].as_str().unwrap().to_owned();
    state.mailboxes.push(Mailbox {
        number,
        comment: 0,
        body: body.clone(),
        answer: String::new(),
        open: true,
    });
    state.version += 1;
    (
        StatusCode::CREATED,
        Json(json!({"number": number, "body": body})),
    )
        .into_response()
}

async fn create_comment(
    State(github): State<GitHub>,
    Path((_, _, number)): Path<(String, String, u64)>,
    Json(body): Json<Value>,
) -> Response {
    let mut state = github.lock();
    let mailbox = &mut state.mailboxes[number as usize - 1];
    mailbox.comment = 9_000 + number;
    mailbox.answer = body["body"].as_str().unwrap().to_owned();
    (StatusCode::CREATED, Json(json!({"id": mailbox.comment}))).into_response()
}

async fn write_issue(
    State(github): State<GitHub>,
    Path((_, _, number)): Path<(String, String, u64)>,
    Json(body): Json<Value>,
) -> Response {
    let mut state = github.lock();
    if state.frozen == Some(number) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if state.deleted == Some(number) {
        return StatusCode::GONE.into_response();
    }
    let mailbox = &mut state.mailboxes[number as usize - 1];
    if let Some(text) = body["body"].as_str() {
        text.clone_into(&mut mailbox.body);
    }
    if let Some(wanted) = body["state"].as_str() {
        mailbox.open = wanted == "open";
    }
    state.version += 1;
    Json(json!({"number": number})).into_response()
}

async fn read_comment(
    State(github): State<GitHub>,
    Path((_, _, id)): Path<(String, String, u64)>,
    headers: HeaderMap,
) -> Response {
    let state = github.lock();
    let Some(mailbox) = state.mailboxes.iter().find(|mailbox| mailbox.comment == id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let etag = format!("\"{}\"", hex_digest(&mailbox.answer));
    if headers
        .get(header::IF_NONE_MATCH)
        .is_some_and(|seen| *seen == etag.as_str())
    {
        return (StatusCode::NOT_MODIFIED, [(header::ETAG, etag)]).into_response();
    }
    (
        [(header::ETAG, etag)],
        Json(json!({"body": mailbox.answer})),
    )
        .into_response()
}

async fn write_comment(
    State(github): State<GitHub>,
    Path((_, _, id)): Path<(String, String, u64)>,
    Json(body): Json<Value>,
) -> Response {
    let mut state = github.lock();
    let mailbox = state
        .mailboxes
        .iter_mut()
        .find(|mailbox| mailbox.comment == id)
        .expect("a known comment");
    body["body"]
        .as_str()
        .unwrap()
        .clone_into(&mut mailbox.answer);
    Json(json!({"id": id})).into_response()
}

async fn installations() -> Json<Value> {
    Json(json!({"total_count": 1, "installations": [{"id": 5}]}))
}

async fn reached(State(github): State<GitHub>) -> Json<Value> {
    let mut repositories = vec![json!({"id": REPOSITORY_ID})];
    if github.lock().too_broad {
        repositories.push(json!({"id": 78}));
    }
    Json(json!({"total_count": repositories.len(), "repositories": repositories}))
}

async fn revoke(State(github): State<GitHub>, Json(body): Json<Value>) -> StatusCode {
    let mut state = github.lock();
    for token in body["credentials"].as_array().unwrap() {
        let token = token.as_str().unwrap().to_owned();
        if state.tokens.contains(&token) {
            state.tokens.clear();
        }
        state.revoked.push(token);
    }
    StatusCode::ACCEPTED
}

async fn device_code(headers: HeaderMap) -> Json<Value> {
    let host = headers[header::HOST].to_str().unwrap();
    Json(json!({
        "device_code": "device-code",
        "user_code": "WXYZ-1234",
        "verification_uri": format!("http://{host}/login/device"),
        "expires_in": 900,
        "interval": 1,
    }))
}

async fn access_token(State(github): State<GitHub>, form: Bytes) -> Json<Value> {
    let form = String::from_utf8(form.to_vec()).unwrap();
    assert!(
        form.contains(&format!("repository_id={REPOSITORY_ID}")),
        "the phone's token must be limited to the connection repository"
    );
    let mut state = github.lock();
    if state.declined {
        return Json(json!({"error": "access_denied"}));
    }
    if state.undecided {
        return Json(json!({"error": "authorization_pending"}));
    }
    state.issued += 1;
    let token = format!("ghu_phone_{}", state.issued);
    state.tokens.push(token.clone());
    let mut view = json!({"access_token": token, "token_type": "bearer", "scope": ""});
    if state.expiring_tokens {
        view["expires_in"] = json!(28_800);
    }
    Json(view)
}

pub fn hex_digest(data: impl AsRef<[u8]>) -> String {
    use sha2::{Digest as _, Sha256};
    hex::encode(Sha256::digest(data))
}

pub fn existing_repository(private: bool, description: Option<&str>) -> Value {
    json!({
        "id": REPOSITORY_ID,
        "full_name": format!("{OWNER}/{LINK_REPOSITORY}"),
        "private": private,
        "description": description,
        "owner": {"login": OWNER},
    })
}

pub fn own_repository() -> Value {
    existing_repository(true, Some(LINK_DESCRIPTION))
}

/// A PC with one project tab, whose terminal echoes what a phone types.
#[derive(Clone)]
pub struct Pc {
    host: Arc<Mutex<MobileHost>>,
    launcher: MobileSessionLauncher,
    /// What the Project's screens on this PC share with the phone.
    pub hub: ClientHub,
    home: std::path::PathBuf,
    /// A home that is gone with this PC.
    _own_home: Option<Arc<tempfile::TempDir>>,
    endpoint: String,
    now: fn() -> u64,
    github_waits: GitHubWaits,
    /// Calls that spent the hourly allowance.
    pub spent: Arc<Mutex<u32>>,
    /// The PC lost its own GitHub sign-in.
    pub signed_out: Arc<AtomicBool>,
    /// The PC is signed in to GitHub as another account.
    pub other_account: Arc<AtomicBool>,
    /// While set, key presses wait here as if the terminal did not take them.
    pub held: Arc<Mutex<Option<Vec<Arc<MobileInputRequest>>>>>,
    /// What the PC's screens on a phone asked for, in order.
    pub asked: Arc<Mutex<Vec<MobileScreenRequest>>>,
    /// The person's answer in the PC's own window; `None` leaves it open.
    pub window: Arc<Mutex<Option<Result<bool, String>>>>,
    _stop: Arc<tokio::sync::watch::Sender<bool>>,
}

impl Pc {
    pub fn new(endpoint: String, now: fn() -> u64) -> Self {
        let own = tempfile::tempdir().unwrap();
        let mut pc = Self::at(own.path().to_owned(), endpoint, now);
        pc._own_home = Some(Arc::new(own));
        pc
    }

    /// The PC of this home, whose phones another gwt there takes over.
    pub fn at(home: std::path::PathBuf, endpoint: String, now: fn() -> u64) -> Self {
        let hub = ClientHub::default();
        let events = hub.clone();
        let held = Arc::<Mutex<Option<Vec<Arc<MobileInputRequest>>>>>::default();
        let holding = held.clone();
        let asked = Arc::<Mutex<Vec<MobileScreenRequest>>>::default();
        let hearing = asked.clone();
        let transport = TransportState::new(
            hub.clone(),
            AgentCapabilityRegistry::default(),
            "test".into(),
            Arc::new(move |event| {
                if let (TransportEvent::MobileInput(request), Some(held)) =
                    (&event, holding.lock().unwrap().as_mut())
                {
                    held.push(request.clone());
                    return;
                }
                if let TransportEvent::MobileProject(MobileProjectRequest::Screen(request)) = event
                {
                    hearing.lock().unwrap().push(*request);
                    return;
                }
                runtime_event(event, &events, now);
            }),
        );
        // A browser on the PC already shows the terminal at this size.
        let project = ProjectKey::parse(PROJECT).unwrap();
        hub.register_scoped("browser".into(), ClientScope::Project(project));
        hub.record_pane_grid("browser", PANE, 100, 30).unwrap();
        let (stop, stopped) = tokio::sync::watch::channel(false);
        Self {
            host: Arc::default(),
            hub: hub.clone(),
            launcher: MobileSessionLauncher::new(
                tokio::runtime::Handle::current(),
                transport,
                hub,
                stopped,
                now,
            ),
            home,
            _own_home: None,
            endpoint,
            now,
            github_waits: GitHubWaits::new(now),
            spent: Arc::default(),
            signed_out: Arc::default(),
            other_account: Arc::default(),
            held,
            asked,
            window: Arc::new(Mutex::new(Some(Ok(true)))),
            _stop: Arc::new(stop),
        }
    }

    /// Turn phone connections off and on again.
    /// Whether the PC would still carry out what a phone's screen asked.
    pub fn still_allows(&self, request: &MobileScreenRequest) -> bool {
        let authority = self.host.lock().unwrap().authorization().clone();
        request.access.is_open(&authority, (self.now)())
    }

    pub async fn turn_off_and_on(&self) {
        self.panel(json!({"action": "disable"})).unwrap();
        self.turn_on().await;
    }

    /// Make the PC's private storage refuse every write, or accept it again.
    /// It never keeps phones inside a repository, on any system.
    pub fn refuse_writes(&self, refuse: bool) {
        let marker = self.home.join(".gwt/mobile/host/.git");
        if refuse {
            std::fs::write(marker, "").unwrap();
        } else {
            std::fs::remove_file(marker).unwrap();
        }
    }

    /// Where gwt keeps the phones' keys and those to withdraw.
    pub fn kept_keys(&self) -> std::path::PathBuf {
        self.home.join(".gwt/mobile/host/link.json")
    }

    /// How often GitHub refused to withdraw which key.
    pub fn refused_keys(&self) -> std::path::PathBuf {
        self.home.join(".gwt/mobile/host/refused-keys.json")
    }

    /// The times that gwt keeps of when a phone was connected last.
    pub fn kept_times(&self) -> std::path::PathBuf {
        self.home.join(".gwt/mobile/host/last-connected.json")
    }

    /// Stand a folder where the list of phones is written, or take it away.
    pub fn block_device_list(&self, block: bool) {
        let list = self.home.join(".gwt/mobile/host/devices.json");
        if block {
            let _ = std::fs::remove_file(&list);
            std::fs::create_dir(list).unwrap();
        } else {
            std::fs::remove_dir(list).unwrap();
        }
    }

    /// Turn phone connections on, once the ones before have closed.
    pub async fn turn_on(&self) {
        for _ in 0..50 {
            if self.panel(json!({"action": "enable"})).is_ok() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("the PC stayed off");
    }

    /// gwt ends, by quitting or for an update, and starts again.
    pub async fn restart(&self) {
        self.end();
        self.start().await;
    }

    pub fn end(&self) {
        let mut host = self.host.lock().unwrap();
        host.disable();
        *host = MobileHost::default();
    }

    /// As the app does it: once at the start, and again as long as it is told.
    pub async fn start(&self) {
        // The gwt that ended is gone in the meantime.
        if self.resume(true) {
            self.start_again().await;
        }
    }

    pub async fn start_again(&self) {
        tokio::time::sleep(Duration::from_millis(500)).await;
        while self.resume(false) {
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    /// A second gwt of the same person on this computer.
    pub fn other_gwt(&self) -> Self {
        Self {
            host: Arc::default(),
            ..self.clone()
        }
    }

    pub fn resume(&self, is_start: bool) -> bool {
        let setup = self.setup();
        let mut host = self.host.lock().unwrap();
        host.resume(&self.launcher, &self.home, || Some(setup(app())), is_start)
    }

    /// Whether phone connections would come back after a restart.
    pub fn stays_on(&self) -> bool {
        self.home.join(".gwt/mobile/host/turned-on.json").exists()
    }

    fn setup(&self) -> impl Fn(MobileApp) -> LinkSetup {
        let (endpoint, spent) = (self.endpoint.clone(), self.spent.clone());
        let signed_out = self.signed_out.clone();
        let other_account = self.other_account.clone();
        let waits = self.github_waits.clone();
        move |app: MobileApp| {
            let (spent, signed_out) = (spent.clone(), signed_out.clone());
            let other_account = other_account.clone();
            let mut setup = LinkSetup::new(
                app,
                Arc::new(move || {
                    let token = if other_account.load(Ordering::Acquire) {
                        OTHER_TOKEN
                    } else {
                        PC_TOKEN
                    };
                    (!signed_out.load(Ordering::Acquire)).then(|| Zeroizing::new(token.to_owned()))
                }),
                Arc::new(move || *spent.lock().unwrap() += 1),
                waits.clone(),
            );
            setup.endpoints = Endpoints {
                api: endpoint.clone(),
                web: endpoint.clone(),
            };
            setup.stun = Vec::new();
            setup.waits = [Duration::from_millis(200); 2];
            setup
        }
    }

    pub fn panel(&self, action: Value) -> Result<Value, String> {
        let action: PanelAction = serde_json::from_value(action).expect("a panel action");
        let setup = self.setup();
        let asked = RefCell::new(Vec::new());
        let context = PanelContext {
            launcher: &self.launcher,
            home: &self.home,
            app: Some(app()),
            setup: &setup,
            window: &|phone, _| asked.borrow_mut().push(phone.request_id),
            // The test answers that one itself (`answer_widening`).
            widen: &|_| {},
        };
        let mut host = self.host.lock().unwrap();
        let view = host.panel(action, &context);
        for request_id in asked.take() {
            if let Some(answer) = self.window.lock().unwrap().clone() {
                host.answer_phone(&request_id, answer, (self.now)());
            }
        }
        view.map(|view| serde_json::to_value(view).unwrap())
    }

    /// Answer the window that was left open.
    pub fn answer(&self, request_id: &str, answer: Result<bool, String>) {
        let mut host = self.host.lock().unwrap();
        host.answer_phone(request_id, answer, (self.now)());
    }

    /// Answer the window for a phone that may get every project.
    pub fn answer_widening(&self, phone: &str, answer: Result<bool, String>) {
        let mut host = self.host.lock().unwrap();
        host.answer_widening(phone, answer, (self.now)());
    }

    /// What an earlier gwt left: each phone is allowed the one project of its
    /// code. Its list of phones has nothing that it would not know.
    pub fn narrow_phones(&self) {
        let folder = self.home.join(".gwt/mobile/host");
        let list = std::fs::read_to_string(folder.join("devices.json")).unwrap();
        assert!(!list.contains("all_projects"));
        std::fs::remove_file(folder.join("all-projects.json")).unwrap();
    }
}

fn app() -> MobileApp {
    MobileApp {
        client_id: "Iv1.test".into(),
        slug: "gwt-test".into(),
        page_origin: PAGE_ORIGIN.into(),
    }
}

fn runtime_event(event: TransportEvent, hub: &ClientHub, now: fn() -> u64) {
    match event {
        TransportEvent::MobileResync(request) => {
            let _ = request.reply.try_send(project_tab(&request.project));
            let snapshot = BackendEvent::TerminalSnapshot {
                id: PANE.into(),
                data_base64: base64("ready$ ".as_bytes()),
            };
            hub.dispatch(vec![OutboundEvent::reply(request.client_id, snapshot)
                .with_terminal_project(request.project)]);
        }
        TransportEvent::MobileInput(request) => {
            let project = request.project().clone();
            let accepted =
                request.dispatch(|| Some(project.clone()), now, |_, data| Ok(data.to_owned()));
            if let Ok(data) = accepted {
                hub.dispatch(vec![OutboundEvent::project(
                    project,
                    BackendEvent::TerminalOutput {
                        id: PANE.into(),
                        data_base64: base64(data.as_bytes()),
                    },
                )]);
            }
        }
        TransportEvent::MobileProject(MobileProjectRequest::Projects { reply }) => {
            let open = [
                (PROJECT, "Kitchen garden", 0),
                (SECOND_PROJECT, "Greenhouse", 2),
            ];
            let rows = open.map(|(key, name, waiting)| MobileProjectRow {
                key: key.into(),
                name: name.into(),
                mark: None,
                running: 0,
                tasks: Vec::new(),
                waiting: Some(waiting),
            });
            let _ = reply.try_send(rows.into());
        }
        TransportEvent::MobileProject(MobileProjectRequest::ScreenFiles { reply }) => {
            let files = ScreenFiles::new([("/", "<html>"), ("/app.js", "start();")]).unwrap();
            reply.try_send(Arc::new(files)).unwrap();
        }
        // It keeps a file under what is in it.
        TransportEvent::MobileProject(MobileProjectRequest::ScreenUpload { upload, .. }) => {
            std::thread::spawn(move || {
                let (mut bytes, mut parts) = (Vec::new(), upload.parts.lock().unwrap());
                while let Some(part) = parts.blocking_recv() {
                    bytes.extend(part);
                    let written = UploadStep::Written(bytes.len() as u64);
                    upload.steps.blocking_send(written).unwrap();
                    if bytes.len() as u64 == upload.size {
                        let kept = format!("{} {}", upload.name, hex_digest(&bytes));
                        upload.steps.blocking_send(UploadStep::Kept(kept)).unwrap();
                        return;
                    }
                }
            });
        }
        // The program in the terminal draws itself anew.
        TransportEvent::MobileProject(MobileProjectRequest::Resize {
            project,
            window,
            cols,
            rows,
        }) => {
            hub.dispatch(vec![OutboundEvent::project(
                project,
                BackendEvent::TerminalOutput {
                    id: window,
                    data_base64: base64(format!("drawn at {cols}x{rows}").as_bytes()),
                },
            )]);
        }
        _ => {}
    }
}

fn base64(bytes: &[u8]) -> String {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    STANDARD.encode(bytes)
}

fn project_tab(project: &ProjectKey) -> ProjectTabView {
    ProjectTabView {
        id: "tab-1".into(),
        project_key: project.to_string(),
        title: "Kitchen garden".into(),
        project_root: "/project".into(),
        place_names: Vec::new(),
        project_scope: project.to_string(),
        kind: ProjectKind::Git,
        workspace: WorkspaceView {
            launches: Default::default(),
            not_resumed: Default::default(),
            windows: default_workspace_state().windows,
            work_items: Vec::new(),
        },
        running_agent_count: 0,
        running_agents: Vec::new(),
        execution: None,
    }
}

pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}
