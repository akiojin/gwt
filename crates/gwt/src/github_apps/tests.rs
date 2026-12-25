//! The setup and the removal against a stand-in for GitHub.

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener},
    path::PathBuf,
    sync::{Arc, Mutex},
};

use serde_json::{json, Value};

use super::{
    engine::{proposed_names, Engine, NextStep, RegistrationForm, TokenUse},
    github::GitHubApps,
    keys::SecretStore,
    web, worker, AppHolder, AppLedger, GithubAppsView, KeyState, RemovalStage, SetupStatus,
    APP_NAME_MAX, REGISTRATION_LIFETIME_SECS,
};

const REPOSITORY: &str = "octo/tool";
const PROJECT: &str = "0123456789abcdef";
const NOW: u64 = 1_800_000_000;
/// Marks that must never leave the key store or GitHub (AC-017).
const CLIENT_SECRET: &str = "mark-client-secret";
const WEBHOOK_SECRET: &str = "mark-webhook-secret";
const TOKEN: &str = "ghs_mark-token";
const CODE: &str = "markcode12345";

fn pem() -> String {
    format!(
        "-----BEGIN RSA PRIVATE KEY-----\n{}\n-----END RSA PRIVATE KEY-----\n",
        include_str!("../../tests/fixtures/review_check/throwaway_rsa_pkcs1_der.b64").trim()
    )
}

#[derive(Default)]
struct World {
    taken_names: BTreeSet<String>,
    organization: bool,
    owner: String,
    /// The registration GitHub holds.
    registered: bool,
    installed: Vec<u64>,
    permissions: BTreeMap<String, String>,
    open_items: Vec<u64>,
    /// Answers the next matching request with this status.
    fail: Option<(&'static str, u16)>,
    /// GitHub no longer accepts the key.
    key_refused: bool,
    signed_commits: bool,
    seen: Vec<String>,
}

struct FakeGitHub {
    base: String,
    world: Arc<Mutex<World>>,
}

impl FakeGitHub {
    fn start() -> Self {
        let world = Arc::new(Mutex::new(World {
            owner: "octo".into(),
            permissions: AppHolder::Pm
                .permissions()
                .into_iter()
                .map(|(name, level)| (name.to_string(), level.to_string()))
                .collect(),
            ..World::default()
        }));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let served = world.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut reader = BufReader::new(stream.unwrap());
                let (mut line, mut length) = (String::new(), 0);
                reader.read_line(&mut line).unwrap();
                let request = line.trim_end().trim_end_matches(" HTTP/1.1").to_string();
                loop {
                    let mut header = String::new();
                    reader.read_line(&mut header).unwrap();
                    if header.trim().is_empty() {
                        break;
                    }
                    if let Some(value) = header.to_ascii_lowercase().strip_prefix("content-length:")
                    {
                        length = value.trim().parse().unwrap();
                    }
                }
                reader.read_exact(&mut vec![0; length]).unwrap();
                let (status, body) = served.lock().unwrap().answer(&request);
                let body = body.to_string();
                write!(
                    reader.get_mut(),
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        Self { base, world }
    }

    fn world(&self) -> std::sync::MutexGuard<'_, World> {
        self.world.lock().unwrap()
    }

    fn requests(&self, needle: &str) -> usize {
        self.world()
            .seen
            .iter()
            .filter(|request| request.contains(needle))
            .count()
    }
}

impl World {
    fn answer(&mut self, request: &str) -> (u16, Value) {
        self.seen.push(request.to_string());
        if let Some((part, status)) = self.fail {
            if request.contains(part) {
                self.fail = None;
                return (status, json!({ "message": "made to fail" }));
            }
        }
        let missing = || (404, json!({ "message": "Not Found" }));
        let (method, path) = request.split_once(' ').unwrap();
        let path = path.split('?').next().unwrap();
        if path.starts_with("/app/") || path == "/app" || path.ends_with("/installation") {
            if self.key_refused {
                return (
                    401,
                    json!({ "message": "A JSON web token could not be decoded" }),
                );
            }
            if !self.registered {
                return missing();
            }
        }
        let installation =
            |id: &u64| json!({ "id": id, "permissions": self.permissions, "suspended_at": null });
        match (method, path) {
            ("GET", "/users/octo") => (
                200,
                json!({ "type": if self.organization { "Organization" } else { "User" } }),
            ),
            ("GET", path) if path.starts_with("/users/") => {
                let login = path
                    .trim_start_matches("/users/")
                    .trim_end_matches("%5Bbot%5D");
                if self.registered && login == "sage-gwt" {
                    (200, json!({ "id": 4242 }))
                } else if self.taken_names.contains(login) {
                    (200, json!({ "id": 1 }))
                } else {
                    missing()
                }
            }
            ("POST", path) if path.starts_with("/app-manifests/") => {
                self.registered = true;
                (
                    201,
                    json!({
                        "id": 77, "slug": "sage-gwt", "name": "Sage-gwt",
                        "owner": { "login": self.owner }, "pem": pem(),
                        "client_secret": CLIENT_SECRET, "webhook_secret": WEBHOOK_SECRET,
                    }),
                )
            }
            ("GET", "/app") => (200, json!({ "id": 77 })),
            ("GET", "/app/installations") => {
                (200, self.installed.iter().map(installation).collect())
            }
            ("GET", "/repos/octo/tool") => (200, json!({ "default_branch": "main" })),
            ("GET", path) if path.starts_with("/repos/octo/tool/rules/branches/") => (
                200,
                if self.signed_commits {
                    json!([{ "type": "required_signatures" }])
                } else {
                    json!([{ "type": "deletion" }])
                },
            ),
            ("GET", "/repos/octo/tool/installation") => self
                .installed
                .first()
                .map_or_else(missing, |id| (200, installation(id))),
            ("DELETE", path) => {
                let id: u64 = path.rsplit('/').next().unwrap().parse().unwrap();
                self.installed.retain(|installed| *installed != id);
                (202, Value::Null)
            }
            ("POST", path) if path.ends_with("/access_tokens") => (201, json!({ "token": TOKEN })),
            ("GET", "/installation/repositories") => (
                200,
                json!({ "repositories": [{ "full_name": REPOSITORY }] }),
            ),
            ("GET", "/repos/octo/tool/issues") => (
                200,
                self.open_items
                    .iter()
                    .map(|number| json!({ "number": number, "user": { "login": "sage-gwt[bot]" } }))
                    .chain([json!({ "number": 999, "user": { "login": "someone" } })])
                    .collect(),
            ),
            _ => missing(),
        }
    }
}

#[derive(Default)]
struct Keys {
    saved: RefCell<BTreeMap<String, String>>,
    refuse_put_of_keys: bool,
    broken: bool,
}

impl SecretStore for Keys {
    fn put(&self, name: &str, secret: &str) -> Result<(), String> {
        if self.broken || (self.refuse_put_of_keys && secret.contains("PRIVATE KEY")) {
            return Err("the store is locked".into());
        }
        self.saved.borrow_mut().insert(name.into(), secret.into());
        Ok(())
    }
    fn get(&self, name: &str) -> Result<Option<String>, String> {
        Ok(self.saved.borrow().get(name).cloned())
    }
    fn delete(&self, name: &str) -> Result<(), String> {
        self.saved.borrow_mut().remove(name);
        Ok(())
    }
}

struct Bench {
    _home: tempfile::TempDir,
    path: PathBuf,
    github: FakeGitHub,
    keys: Keys,
    now: u64,
}

impl Bench {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        Self {
            path: home.path().join("machine-state/github-apps.json"),
            _home: home,
            github: FakeGitHub::start(),
            keys: Keys::default(),
            now: NOW,
        }
    }

    /// A new engine for every call, as every call is a new `gwtd`.
    fn engine(&self) -> Engine<'_> {
        Engine {
            ledger_path: self.path.clone(),
            keys: &self.keys,
            github: GitHubApps::new(&self.github.base).unwrap(),
            now: self.now,
        }
    }

    fn begin(&self) -> NextStep {
        self.engine().begin(&sage(), "Sage", REPOSITORY).unwrap()
    }

    fn form(&self) -> RegistrationForm {
        match self.begin() {
            NextStep::Register(form) => form,
            other => panic!("expected the registration page, got {other:?}"),
        }
    }

    /// Through "Create GitHub App" and "Install".
    fn ready(&self) -> String {
        let form = self.form();
        self.engine().complete(&form.state, CODE).unwrap();
        self.github.world().installed = vec![5];
        self.engine().check(&form.record_id, None).unwrap();
        assert_eq!(self.status(), SetupStatus::Ready);
        form.record_id
    }

    fn ledger(&self) -> AppLedger {
        super::load(&self.path).unwrap()
    }

    fn view(&self) -> GithubAppsView {
        GithubAppsView::build(
            &self.ledger(),
            REPOSITORY,
            Some(PROJECT),
            &[(sage(), "Sage".into())],
            None,
            self.now,
        )
    }

    fn status(&self) -> SetupStatus {
        self.view().holders[0].status
    }

    fn delete_agent(&self) {
        let everyone_else = BTreeSet::from(["other".to_string()]);
        if self.engine().remove_absent(&everyone_else).unwrap() {
            self.engine().advance_due().unwrap();
        }
    }

    fn assert_no_secret(&self) {
        let ledger = std::fs::read_to_string(&self.path).unwrap();
        let view = serde_json::to_string(&self.view()).unwrap();
        let key = pem().lines().nth(1).unwrap()[..40].to_string();
        for secret in [CLIENT_SECRET, WEBHOOK_SECRET, TOKEN, CODE, key.as_str()] {
            assert!(!ledger.contains(secret), "the record holds {secret}");
            assert!(!view.contains(secret), "the screen gets {secret}");
        }
    }
}

fn sage() -> AppHolder {
    AppHolder::Member {
        member_id: "sage".into(),
    }
}

fn local() -> SocketAddr {
    "127.0.0.1:50000".parse().unwrap()
}

/// AC-012: the two presses on GitHub are all the person does.
#[test]
fn the_setup_needs_only_create_and_install() {
    let bench = Bench::new();
    let form = bench.form();
    assert_eq!(form.action, "https://github.com/settings/apps/new");
    assert_eq!(form.manifest["name"], "sage-gwt");
    assert_eq!(form.manifest["public"], false);
    assert_eq!(form.manifest["hook_attributes"]["active"], false);
    assert_eq!(form.manifest["default_events"], json!([]));
    assert_eq!(
        form.manifest["default_permissions"],
        json!({
            "actions": "write", "checks": "read", "contents": "write", "discussions": "write",
            "issues": "write", "metadata": "read", "pull_requests": "write",
            "statuses": "read", "workflows": "write",
        })
    );
    assert_eq!(bench.status(), SetupStatus::Waiting);

    assert_eq!(
        bench.engine().complete(&form.state, CODE).unwrap(),
        NextStep::Open {
            url: "https://github.com/apps/sage-gwt/installations/new".into()
        }
    );
    assert_eq!(bench.status(), SetupStatus::NotInstalled);
    assert_eq!(bench.keys.saved.borrow().len(), 1);

    // The browser's word that it was installed is not enough.
    bench.engine().check(&form.record_id, None).unwrap();
    assert_eq!(bench.status(), SetupStatus::NotInstalled);
    assert_eq!(
        bench.begin(),
        NextStep::Open {
            url: "https://github.com/apps/sage-gwt/installations/new".into()
        }
    );

    bench.github.world().installed = vec![5];
    bench.engine().check(&form.record_id, None).unwrap();
    let holder = &bench.view().holders[0];
    assert_eq!(holder.status, SetupStatus::Ready);
    assert_eq!(holder.bot_login.as_deref(), Some("sage-gwt[bot]"));
    assert_eq!(bench.ledger().apps[0].bot_user_id, Some(4242));
    assert_eq!(bench.begin(), NextStep::Ready);
    bench.assert_no_secret();
}

/// AC-013: a return gwt did not ask for reaches neither GitHub nor the record.
#[test]
fn a_return_is_used_once_within_the_hour() {
    let mut bench = Bench::new();
    let refused = |bench: &Bench, state: &str, code: &str| {
        let before = std::fs::read(&bench.path).unwrap();
        assert!(bench.engine().complete(state, code).is_err());
        assert_eq!(std::fs::read(&bench.path).unwrap(), before);
        assert_eq!(bench.github.requests("/app-manifests/"), 0);
    };
    let replaced = bench.form().state;
    let form = bench.form();
    refused(&bench, "someone-else", CODE);
    refused(&bench, &replaced, CODE);
    refused(&bench, &form.state, "../../user");
    bench.now += REGISTRATION_LIFETIME_SECS;
    refused(&bench, &form.state, CODE);
    assert_eq!(bench.status(), SetupStatus::NotReturned);
    assert_eq!(
        bench.view().holders[0].repair_url.as_deref(),
        Some("https://github.com/settings/apps")
    );

    let form = bench.form();
    bench.engine().complete(&form.state, CODE).unwrap();
    assert!(bench.engine().complete(&form.state, CODE).is_err());
    assert_eq!(bench.github.requests("/app-manifests/"), 1);
}

/// A return that met a network fault is tried again by reloading the page.
#[test]
fn a_return_survives_a_temporary_fault() {
    let bench = Bench::new();
    let form = bench.form();
    bench.github.world().fail = Some(("/app-manifests/", 502));
    let error = bench.engine().complete(&form.state, CODE).unwrap_err();
    assert!(error.contains("502") && !error.contains(CODE), "{error}");
    assert_eq!(bench.status(), SetupStatus::Waiting);
    bench.engine().complete(&form.state, CODE).unwrap();
    assert_eq!(bench.status(), SetupStatus::NotInstalled);
}

/// AC-014: each way to stop halfway has its own state and repair.
#[test]
fn every_unfinished_setup_says_what_is_missing() {
    let mut bench = Bench::new();
    assert_eq!(bench.status(), SetupStatus::NotCreated);

    // The key could not be saved: the App on GitHub is known, not forgotten.
    bench.keys.refuse_put_of_keys = true;
    let form = bench.form();
    assert!(bench.engine().complete(&form.state, CODE).is_err());
    assert_eq!(bench.status(), SetupStatus::KeyMissing);
    let lost = bench.ledger().apps[0].clone();
    assert_eq!(lost.app.as_ref().unwrap().app_id, 77);

    // Starting again clears the lost App away and makes another one.
    bench.keys.refuse_put_of_keys = false;
    let form = bench.form();
    assert_ne!(form.record_id, lost.record_id);
    bench.engine().complete(&form.state, CODE).unwrap();
    bench.engine().advance_due().unwrap();
    let left = &bench.view().leftovers;
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].record_id, lost.record_id);
    assert!(left[0].installation_may_remain && !left[0].can_keep);

    {
        let mut world = bench.github.world();
        world.installed = vec![5];
        world.permissions.remove("workflows");
        world.permissions.insert("issues".into(), "read".into());
    }
    bench.engine().check(&form.record_id, None).unwrap();
    let holder = &bench.view().holders[0];
    assert_eq!(holder.status, SetupStatus::PermissionsMissing);
    assert_eq!(holder.missing_permissions, ["issues", "workflows"]);
    assert_eq!(
        holder.repair_url.as_deref(),
        Some("https://github.com/settings/apps/sage-gwt/permissions")
    );
}

#[test]
fn an_app_of_another_account_is_not_used() {
    let bench = Bench::new();
    bench.github.world().owner = "someone".into();
    let form = bench.form();
    assert!(bench.engine().complete(&form.state, CODE).is_err());
    assert_eq!(bench.status(), SetupStatus::WrongAccount);
    // Its key is here, so it is cleared away like any other App.
    assert_eq!(bench.ledger().apps[0].key, KeyState::Stored);
}

#[test]
fn an_organization_registers_the_app_under_itself() {
    let bench = Bench::new();
    bench.github.world().organization = true;
    assert_eq!(
        bench.form().action,
        "https://github.com/organizations/octo/settings/apps/new"
    );
}

/// AC-018: nothing is made on GitHub when the key would have no place.
#[test]
fn no_setup_starts_without_a_key_store_or_a_repository() {
    let mut bench = Bench::new();
    for repository in ["", "octo", "octo/", "octo/tool/x", "octo/..", "o?x/tool"] {
        assert!(bench.engine().begin(&sage(), "Sage", repository).is_err());
    }
    bench.keys.broken = true;
    assert!(bench.engine().begin(&sage(), "Sage", REPOSITORY).is_err());
    assert!(!bench.path.exists());
    assert_eq!(bench.github.world().seen.len(), 0);
}

#[test]
fn proposed_names_fit_github() {
    assert_eq!(
        proposed_names("Sage", "octo")[..2],
        ["sage-gwt", "sage-gwt-octo"]
    );
    assert_eq!(proposed_names("律", "octo")[0], "agent-gwt");
    assert_eq!(
        proposed_names("Mr. Bug  Fixer", "octo")[0],
        "mr-bug-fixer-gwt"
    );
    for label in ["Sage", "律", "A very long agent name that goes on and on"] {
        for name in proposed_names(label, "an-account-with-thirty-nine-characters1") {
            assert!(name.len() <= APP_NAME_MAX, "{name}");
            assert!(!name.starts_with('-') && !name.ends_with('-'), "{name}");
        }
    }
    let bench = Bench::new();
    bench.github.world().taken_names = BTreeSet::from(["sage-gwt".to_string()]);
    assert_eq!(bench.form().manifest["name"], "sage-gwt-octo");
}

/// AC-015, AC-016: uninstalled first, then the key, then the person's step.
#[test]
fn deleting_the_agent_clears_its_app_away_in_order() {
    let bench = Bench::new();
    let record_id = bench.ready();
    {
        let mut world = bench.github.world();
        world.installed = vec![5, 6];
        world.open_items = vec![12, 34];
        world.seen.clear();
    }
    bench.delete_agent();

    assert!(bench.github.world().installed.is_empty());
    assert!(bench.keys.saved.borrow().is_empty());
    // An agent made again under the same ID does not get the old App.
    assert_eq!(bench.status(), SetupStatus::NotCreated);
    let left = bench.view().leftovers.remove(0);
    assert_eq!(left.stage, RemovalStage::DeleteRegistration);
    assert_eq!(
        (left.label.as_str(), left.name.as_str()),
        ("Sage", "Sage-gwt")
    );
    assert_eq!(
        left.delete_url,
        "https://github.com/settings/apps/sage-gwt/advanced"
    );
    assert!(left.can_keep && !left.installation_may_remain && !left.unconfirmed);
    assert_eq!(
        bench.ledger().written_by_removed_apps[REPOSITORY],
        BTreeSet::from([12, 34])
    );
    bench.assert_no_secret();

    // It stays listed until the person says so, and nothing asks GitHub again.
    let asked = bench.github.world().seen.len();
    bench.delete_agent();
    assert_eq!(bench.github.world().seen.len(), asked);
    assert_eq!(bench.view().leftovers.len(), 1);
    bench.engine().confirm_deleted(&record_id).unwrap();
    assert!(bench.ledger().apps.is_empty());
    assert_eq!(bench.ledger().written_by_removed_apps.len(), 1);
}

/// AC-015: a removal that failed halfway keeps the key and goes on later.
#[test]
fn a_failed_removal_keeps_the_key_and_continues() {
    let mut bench = Bench::new();
    let record_id = bench.ready();
    bench.github.world().installed = vec![5, 6];
    bench.github.world().fail = Some(("DELETE /app/installations/6", 500));
    bench.delete_agent();
    assert_eq!(bench.github.world().installed, [6]);
    assert_eq!(bench.keys.saved.borrow().len(), 1);
    let left = &bench.view().leftovers[0];
    assert_eq!(left.stage, RemovalStage::Uninstall);
    assert!(left.error.as_deref().unwrap().contains("500"));
    assert!(!left.can_keep);
    assert!(bench.engine().keep_registration(&record_id).is_err());
    // While the App still writes, the person's word is checked with GitHub.
    assert!(bench.engine().confirm_deleted(&record_id).is_err());

    // Not before its time, then by itself.
    bench.delete_agent();
    assert_eq!(bench.github.world().installed, [6]);
    bench.now += 60;
    bench.delete_agent();
    assert!(bench.github.world().installed.is_empty());
    assert!(bench.keys.saved.borrow().is_empty());
    assert_eq!(
        bench.view().leftovers[0].stage,
        RemovalStage::DeleteRegistration
    );
    bench.engine().keep_registration(&record_id).unwrap();
    assert!(bench.view().leftovers.is_empty());
    assert_eq!(bench.ledger().apps.len(), 1);
}

#[test]
fn a_registration_that_is_already_gone_leaves_nothing_behind() {
    let bench = Bench::new();
    bench.ready();
    bench.github.world().registered = false;
    bench.delete_agent();
    assert!(bench.keys.saved.borrow().is_empty());
    assert!(bench.ledger().apps.is_empty());
}

#[test]
fn a_refused_key_says_that_an_installation_may_remain() {
    let bench = Bench::new();
    let record_id = bench.ready();
    bench.github.world().key_refused = true;
    bench.delete_agent();
    let left = &bench.view().leftovers[0];
    assert_eq!(left.stage, RemovalStage::Uninstall);
    assert!(left.installation_may_remain && !left.can_keep);
    assert_eq!(bench.keys.saved.borrow().len(), 1);
    // Deleting the registration uninstalls the App too.
    bench.engine().confirm_deleted(&record_id).unwrap();
    assert!(bench.keys.saved.borrow().is_empty());
}

#[test]
fn an_agent_deleted_during_the_setup_leaves_an_unconfirmed_app() {
    let bench = Bench::new();
    let form = bench.form();
    bench.delete_agent();
    let left = &bench.view().leftovers[0];
    assert!(left.unconfirmed);
    assert_eq!(left.name, "sage-gwt");
    assert_eq!(left.delete_url, "https://github.com/settings/apps");
    assert!(bench.engine().complete(&form.state, CODE).is_err());
    assert_eq!(bench.github.requests("/app-manifests/"), 0);
}

/// The PM's and gwt's own Apps belong to no agent.
#[test]
fn deleting_agents_never_touches_the_shared_apps() {
    let bench = Bench::new();
    for holder in [AppHolder::Pm, AppHolder::Gwtd] {
        bench.engine().begin(&holder, "pm", REPOSITORY).unwrap();
    }
    bench.delete_agent();
    assert!(bench.view().leftovers.is_empty());
    assert_eq!(AppHolder::Gwtd.permissions().get("workflows"), None);
    for holder in [AppHolder::Pm, AppHolder::Gwtd, sage()] {
        assert!(!holder.permissions().contains_key("administration"));
    }
}

/// AC-018: the pages work only in a browser on this computer.
#[test]
fn the_pages_answer_only_this_computer() {
    let bench = Bench::new();
    let form = bench.form();
    let path = web::open(form.clone()).unwrap();
    let ticket = path.split_once("?ticket=").unwrap().1.to_string();
    assert!(!path.contains(&form.state));
    let host = Some("127.0.0.1:8080");
    let html = |reply: web::Reply| match reply {
        web::Reply::Page { html, .. } => html,
        web::Reply::Redirect(url) => panic!("redirected to {url}"),
    };
    let sent = html(web::new_app(local(), host, Some(&ticket)));
    assert!(sent.contains("action=\"https://github.com/settings/apps/new?state="));
    assert!(sent.contains("http://127.0.0.1:8080/github-app/created"));
    assert!(sent.contains(&form.state));

    let elsewhere: SocketAddr = "192.0.2.4:50000".parse().unwrap();
    for (peer, host) in [
        (elsewhere, host),
        (local(), Some("evil.example:8080")),
        (local(), None),
    ] {
        assert!(!html(web::new_app(peer, host, Some(&ticket))).contains("<form"));
        let page = web::created(peer, host, Some("s".into()), Some("c".into()), |_| {
            panic!("asked gwtd")
        });
        assert!(html(page).contains("on the computer it runs on"));
    }
    assert!(!html(web::new_app(local(), host, Some("other"))).contains("<form"));

    let reply = web::created(
        local(),
        host,
        Some(form.state),
        Some(CODE.into()),
        |request| worker::run(&bench.engine(), request),
    );
    assert_eq!(
        reply,
        web::Reply::Redirect("https://github.com/apps/sage-gwt/installations/new".into())
    );
    let cancelled = html(web::created(local(), host, None, None, |_| {
        panic!("asked gwtd")
    }));
    assert!(cancelled.contains("Start the setup again"));
}

/// AC-018: an agent's own session cannot ask for a setup or a removal, and an
/// unreadable request is not repeated in the answer.
#[test]
fn an_agents_session_is_refused() {
    let request = serde_json::to_string(&worker::Request::AdvanceDue).unwrap();
    {
        let _seat = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            "session-1",
        );
        assert!(worker::answer(&request)
            .error
            .unwrap()
            .starts_with("An agent cannot"));
    }
    let _person = gwt_core::test_support::ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_ID_ENV);
    let error = worker::answer(&format!("{{\"code\":\"{CODE}\""))
        .error
        .unwrap();
    assert!(!error.contains(CODE));
}

#[test]
fn an_unreadable_record_is_not_replaced() {
    let bench = Bench::new();
    std::fs::create_dir_all(bench.path.parent().unwrap()).unwrap();
    std::fs::write(&bench.path, "{\"schema_version\":9}").unwrap();
    assert!(bench.engine().begin(&sage(), "Sage", REPOSITORY).is_err());
    assert_eq!(
        std::fs::read_to_string(&bench.path).unwrap(),
        "{\"schema_version\":9}"
    );
}

/// AC-005, AC-008, NF-001: one token serves every write for 50 minutes; when
/// GitHub gives none, the write stops and says why.
#[test]
fn a_token_is_reused_and_a_refusal_stops_the_write() {
    const ISSUED: &str = "POST /app/installations/5/access_tokens";
    let mut bench = Bench::new();
    let token = |bench: &Bench, use_| bench.engine().token(&sage(), REPOSITORY, use_);
    assert!(token(&bench, TokenUse::Operate)
        .unwrap_err()
        .contains("no GitHub App"));

    bench.ready();
    let before = bench.github.requests(ISSUED);
    for _ in 0..3 {
        assert_eq!(token(&bench, TokenUse::Operate).unwrap(), TOKEN);
    }
    assert_eq!(bench.github.requests(ISSUED), before + 1);
    token(&bench, TokenUse::Push).unwrap();
    assert_eq!(bench.github.requests(ISSUED), before + 2);
    bench.assert_no_secret();

    bench.now += 50 * 60;
    bench.github.world().fail = Some(("access_tokens", 503));
    let refusal = token(&bench, TokenUse::Operate).unwrap_err();
    assert!(
        refusal.contains("as Sage") && refusal.contains("503"),
        "{refusal}"
    );
    assert_eq!(bench.status(), SetupStatus::WriteStopped);
    let asked = bench.github.requests(ISSUED);
    let refusal = token(&bench, TokenUse::Operate).unwrap_err();
    assert!(refusal.contains("tries again in 1 min"), "{refusal}");
    assert_eq!(
        bench.github.requests(ISSUED),
        asked,
        "no request while it waits"
    );

    bench.now += 60;
    assert_eq!(token(&bench, TokenUse::Operate).unwrap(), TOKEN);
    assert_eq!(bench.status(), SetupStatus::Ready);
}

/// AC-016: an App that is being removed gives no token, not even a saved one.
#[test]
fn a_removed_app_leaves_no_token() {
    let bench = Bench::new();
    bench.ready();
    bench
        .engine()
        .token(&sage(), REPOSITORY, TokenUse::Operate)
        .unwrap();
    bench.delete_agent();
    let left: Vec<_> = bench.keys.saved.borrow().keys().cloned().collect();
    assert!(left.is_empty(), "{left:?} {:?}", bench.ledger().apps);
    assert!(bench
        .engine()
        .token(&sage(), REPOSITORY, TokenUse::Operate)
        .is_err());
}

/// FR-006 to FR-008, FR-012: each use asks for no more than it needs.
#[test]
fn a_token_carries_only_the_permissions_of_its_use() {
    let operate = TokenUse::Operate.permissions(&sage());
    assert_eq!(operate.get("issues"), Some(&"write"));
    assert_eq!(operate.get("discussions"), None);
    assert_eq!(
        TokenUse::Operate
            .permissions(&AppHolder::Gwtd)
            .get("discussions"),
        Some(&"write")
    );
    assert_eq!(
        TokenUse::Push.permissions(&sage()),
        BTreeMap::from([
            ("contents", "write"),
            ("metadata", "read"),
            ("workflows", "write")
        ])
    );
    assert_eq!(
        TokenUse::Discuss.permissions(&sage()),
        BTreeMap::from([("discussions", "write"), ("metadata", "read")])
    );
    assert!(TokenUse::Read
        .permissions(&sage())
        .values()
        .all(|level| *level == "read"));
}

/// AC-009, FR-015, FR-029, FR-031: a project is switched only when GitHub
/// confirms everyone, and goes back at once.
#[test]
fn a_project_is_switched_only_when_everyone_is_ready() {
    let mut bench = Bench::new();
    bench.ready();
    let everyone = [
        (sage(), "Sage".to_string()),
        (AppHolder::Gwtd, "gwtd".to_string()),
    ];
    let separate = |bench: &Bench| bench.engine().separate(PROJECT, REPOSITORY, &everyone);
    let refusal = separate(&bench).unwrap_err();
    assert!(refusal.ends_with(": gwtd."), "{refusal}");
    assert!(!bench.view().separate);

    let NextStep::Register(form) = bench
        .engine()
        .begin(&AppHolder::Gwtd, "gwtd", REPOSITORY)
        .unwrap()
    else {
        panic!("gwtd has no App yet");
    };
    bench.engine().complete(&form.state, CODE).unwrap();
    bench.github.world().signed_commits = true;
    assert!(separate(&bench).unwrap_err().contains("signed commits"));
    bench.github.world().signed_commits = false;
    separate(&bench).unwrap();
    assert!(bench.view().separate);

    // GitHub's word counts, not the last record.
    bench.engine().rejoin(PROJECT).unwrap();
    assert!(!bench.view().separate);
    bench.github.world().installed.clear();
    assert!(separate(&bench).unwrap_err().contains("Sage, gwtd"));

    // Going back needs neither GitHub nor a key.
    bench.github.world().installed = vec![5];
    separate(&bench).unwrap();
    bench.keys.broken = true;
    bench.github.world().key_refused = true;
    bench.engine().rejoin(PROJECT).unwrap();
    assert!(!bench.view().separate);
}
