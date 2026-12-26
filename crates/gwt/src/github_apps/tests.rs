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
    app_permissions,
    engine::{proposed_names, Engine, NextStep, RegistrationForm, TokenUse},
    github::GitHubApps,
    keys::{self, SecretStore},
    set_up_here, settled_here, web, worker, AppLedger, GithubAppsView, Identity, KeyState,
    RemovalStage, SetupStatus, APP_NAME_MAX, REGISTRATION_LIFETIME_SECS,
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
    /// The owner of the App that wrote the newest comment, with its body.
    comment: Option<(&'static str, &'static str)>,
    /// What gwt's gist says, and whether the login may use gists.
    gist: Option<Value>,
    no_gists: bool,
    /// The App's name after the person changed it on GitHub.
    renamed: bool,
    /// GitHub no longer accepts the key.
    key_refused: bool,
    /// How often GitHub still accepts the key before it refuses it.
    key_refused_after: Option<usize>,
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
            permissions: app_permissions()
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
                let mut sent = vec![0; length];
                reader.read_exact(&mut sent).unwrap();
                let sent = serde_json::from_slice(&sent).unwrap_or(Value::Null);
                let (status, body) = served.lock().unwrap().answer(&request, &sent);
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
    fn answer(&mut self, request: &str, sent: &Value) -> (u16, Value) {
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
            if let Some(left) = self.key_refused_after.as_mut() {
                self.key_refused = *left == 0;
                *left = left.saturating_sub(1);
            }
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
            (_, path) if path.starts_with("/gists") && self.no_gists => missing(),
            ("GET", "/gists") => (
                200,
                [json!({ "id": "other", "files": { "notes.md": {} } })]
                    .into_iter()
                    .chain(
                        self.gist
                            .iter()
                            .map(|_| json!({ "id": "g1", "files": { "gwt-github-app.json": {} } })),
                    )
                    .collect(),
            ),
            ("GET", "/gists/g1") => (200, self.gist.clone().unwrap()),
            ("POST", "/gists") | ("PATCH", "/gists/g1") => {
                assert_ne!(sent["public"], true);
                self.gist = Some(sent.clone());
                (201, Value::Null)
            }
            ("DELETE", "/gists/g1") => {
                self.gist = None;
                (204, Value::Null)
            }
            ("GET", "/user") => (200, json!({ "login": "octo" })),
            ("GET", "/users/octo" | "/users/someone") => (
                200,
                json!({ "type": if self.organization { "Organization" } else { "User" } }),
            ),
            ("GET", path) if path.starts_with("/users/") => {
                let login = path
                    .trim_start_matches("/users/")
                    .trim_end_matches("%5Bbot%5D");
                let name = if self.renamed { "renamed" } else { "gwt-octo" };
                if self.registered && login == name {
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
                        "id": 77, "slug": "gwt-octo", "name": "gwt-octo",
                        "owner": { "login": self.owner }, "pem": pem(),
                        "client_secret": CLIENT_SECRET, "webhook_secret": WEBHOOK_SECRET,
                    }),
                )
            }
            ("GET", "/app") => (200, {
                let name = if self.renamed { "renamed" } else { "gwt-octo" };
                json!({ "id": 77, "slug": name, "name": name, "owner": { "login": self.owner } })
            }),
            ("GET", "/app/installations") => {
                (200, self.installed.iter().map(installation).collect())
            }
            ("GET", "/repos/octo/tool/issues/comments") => (
                200,
                self.comment
                    .iter()
                    .map(|(owner, body)| {
                        json!({ "body": body, "performed_via_github_app": {
                            "id": 77, "slug": "gwt-octo", "name": "gwt-octo",
                            "owner": { "login": owner },
                        } })
                    })
                    .chain([json!({ "body": "hello", "performed_via_github_app": null })])
                    .collect(),
            ),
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
                    .map(|number| json!({ "number": number, "user": { "login": "gwt-octo[bot]" } }))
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
            usable: |_| Ok(()),
            login: || Some("person-login".to_string()),
            now: self.now,
        }
    }

    fn begin(&self) -> NextStep {
        self.engine().begin(REPOSITORY, Some(PROJECT)).unwrap()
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
        GithubAppsView::build(&self.ledger(), REPOSITORY, Some(PROJECT), None, self.now)
    }

    fn uses_app(&self) -> bool {
        self.view().identity == Identity::App
    }

    fn status(&self) -> SetupStatus {
        self.view().app.unwrap().status
    }

    /// The person confirmed the warning.
    fn remove(&self) {
        let record_id = self.ledger().active(REPOSITORY).unwrap().record_id.clone();
        self.engine().remove(&record_id).unwrap();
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

fn local() -> SocketAddr {
    "127.0.0.1:50000".parse().unwrap()
}

/// AC-012: the two presses on GitHub are all the person does.
#[test]
fn the_setup_needs_only_create_and_install() {
    let bench = Bench::new();
    let form = bench.form();
    assert_eq!(form.action, "https://github.com/settings/apps/new");
    assert_eq!(form.manifest["name"], "gwt-octo");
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
            url: "https://github.com/apps/gwt-octo/installations/new".into()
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
            url: "https://github.com/apps/gwt-octo/installations/new".into()
        }
    );

    bench.github.world().installed = vec![5];
    bench.engine().check(&form.record_id, None).unwrap();
    let app = bench.view().app.unwrap();
    assert_eq!(app.status, SetupStatus::Ready);
    assert_eq!(app.bot_login.as_deref(), Some("gwt-octo[bot]"));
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
        bench.view().app.unwrap().repair_url.as_deref(),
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
    assert_eq!(bench.ledger().apps[0].app.as_ref().unwrap().app_id, 77);

    // Another computer may use the App, so it gets a key and is not replaced.
    bench.keys.refuse_put_of_keys = false;
    assert_eq!(bench.begin(), NextStep::AddKey);
    assert!(bench.view().leftovers.is_empty());
    bench
        .engine()
        .add_key(REPOSITORY, Some(PROJECT), 77, &pem())
        .unwrap();
    assert_eq!(bench.ledger().apps.len(), 1);

    {
        let mut world = bench.github.world();
        world.installed = vec![5];
        world.permissions.remove("workflows");
        world.permissions.insert("issues".into(), "read".into());
    }
    bench.engine().check(&form.record_id, None).unwrap();
    let app = bench.view().app.unwrap();
    assert_eq!(app.status, SetupStatus::PermissionsMissing);
    assert_eq!(app.missing_permissions, ["issues", "workflows"]);
    assert_eq!(
        app.repair_url.as_deref(),
        Some("https://github.com/settings/apps/gwt-octo/permissions")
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

/// AC-026: nobody can make an App ready where its key cannot be kept, so the
/// first setup does not wait for one there.
#[test]
fn the_first_setup_waits_only_where_a_key_can_be_kept() {
    let home = tempfile::tempdir().unwrap();
    let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
    assert!(!set_up_here());
    assert_eq!(settled_here(), keys::unavailable().is_some());
}

/// AC-024: the first setup makes the App before any project is open, and the
/// person installs it when one is.
#[test]
fn the_app_is_made_before_a_project_is_open() {
    let bench = Bench::new();
    let mine = |bench: &Bench| {
        let view = GithubAppsView::build(&bench.ledger(), "", None, None, bench.now);
        assert!(view.app.is_none() && view.others.is_empty());
        view.mine
    };
    bench.engine().find("").unwrap();
    assert_eq!(mine(&bench).status, SetupStatus::NotCreated);
    assert_eq!(
        mine(&bench).account,
        "octo",
        "GitHub said whose login it is"
    );
    assert!(!bench.ledger().set_up());

    let NextStep::Register(form) = bench.engine().begin("", None).unwrap() else {
        panic!("the registration page opens")
    };
    assert_eq!(form.action, "https://github.com/settings/apps/new");
    assert_eq!(form.repository, None);
    assert_eq!(form.manifest["public"], false);
    assert_eq!(mine(&bench).status, SetupStatus::Waiting);
    let page = web::open(form.clone()).unwrap();
    let ticket = page.split_once("ticket=").unwrap().1;
    let web::Reply::Page { html, .. } = web::new_app(local(), Some("localhost:1"), Some(ticket))
    else {
        panic!("a page")
    };
    assert!(html.contains("Create GitHub App") && !html.contains("Install"));

    let created = web::created(
        local(),
        Some("localhost:1"),
        Some(form.state),
        Some(CODE.into()),
        |request| worker::run(&bench.engine(), request),
    );
    let web::Reply::Page { html, .. } = created else {
        panic!("no repository to install it on yet")
    };
    assert!(html.contains("The App was created"));
    assert_eq!(mine(&bench).status, SetupStatus::Created);
    assert!(bench.ledger().set_up());
    assert_eq!(bench.engine().begin("", None), Ok(NextStep::Ready));

    // A project of the same account opens: the same App, only to be installed.
    let NextStep::Open { url } = bench.begin() else {
        panic!("the installation page opens")
    };
    assert_eq!(url, "https://github.com/apps/gwt-octo/installations/new");
    bench.github.world().installed.push(5);
    let record_id = mine(&bench).record_id.unwrap();
    let engine = bench.engine();
    let checked = worker::run(
        &engine,
        worker::Request::Check {
            record_id,
            repository: None,
        },
    );
    assert_eq!(checked, worker::Answer::default());
    assert_eq!(bench.status(), SetupStatus::Ready);
    assert!(bench.uses_app());
    let view = bench.view();
    assert_eq!(view.mine.installed_on, [REPOSITORY]);
    assert_eq!(view.mine.status, SetupStatus::Created);
    assert_eq!(bench.github.requests("/app-manifests/"), 1);
    bench.assert_no_secret();
}

/// AC-024: on a second computer the App is found and only a key is added.
#[test]
fn a_second_computer_uses_the_same_app_before_a_project_is_open() {
    let first = Bench::new();
    let NextStep::Register(form) = first.engine().begin("", None).unwrap() else {
        panic!("the registration page opens")
    };
    first.engine().complete(&form.state, CODE).unwrap();
    assert!(first.ledger().apps[0].noted);

    let second = Bench {
        github: FakeGitHub {
            base: first.github.base.clone(),
            world: first.github.world.clone(),
        },
        ..Bench::new()
    };
    second.engine().find("").unwrap();
    let mine = |bench: &Bench| {
        GithubAppsView::build(&bench.ledger(), "", None, None, bench.now)
            .mine
            .status
    };
    assert_eq!(mine(&second), SetupStatus::KeyMissing);
    assert_eq!(second.engine().begin("", None), Ok(NextStep::AddKey));
    // gwt's own screen sends the file, and shows the outcome itself.
    let app = web::KnownApp {
        app_id: 77,
        name: "gwt-octo".into(),
        url: "https://github.com/settings/apps/gwt-octo/".into(),
    };
    let path = web::open_key("octo", None, Some(app)).unwrap();
    let ticket = path.split_once("ticket=").unwrap().1;
    let send = |key: &str| {
        let part = |name: &str, value: &str| {
            format!("--mark\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n")
        };
        let body = [
            part("ticket", ticket),
            part("answer", "json"),
            part("key", key),
        ]
        .concat();
        web::key_sent(
            local(),
            Some("127.0.0.1:1"),
            Some("multipart/form-data; boundary=mark"),
            format!("{body}--mark--\r\n").as_bytes(),
            |request| worker::run(&second.engine(), request),
        )
    };
    let web::Reply::Answer { error: Some(error) } = send("hello") else {
        panic!("a wrong file is refused")
    };
    assert!(error.contains("not a private key"));
    assert!(!second.ledger().set_up());
    assert_eq!(send(&pem()), web::Reply::Answer { error: None });
    assert!(second.ledger().set_up());
    assert_eq!(second.github.requests("/app-manifests/"), 1);

    // The key of this computer is deleted on GitHub: only its key is missing.
    second.github.world().key_refused = true;
    let record_id = second.ledger().apps[0].record_id.clone();
    second.engine().check(&record_id, Some("octo")).unwrap();
    assert_eq!(mine(&second), SetupStatus::KeyMissing);
    assert!(!second.ledger().set_up());
}

/// AC-025: one computer stops using the App, and the others go on.
#[test]
fn one_computer_stops_using_the_app() {
    let bench = Bench::new();
    let record_id = bench.ready();
    bench.engine().use_app(PROJECT, REPOSITORY).unwrap();
    bench
        .engine()
        .token(REPOSITORY, TokenUse::Operate)
        .expect("a saved token");
    // What an earlier version kept for its posts goes too.
    let kept = bench
        .keys
        .saved
        .borrow()
        .keys()
        .cloned()
        .collect::<Vec<_>>();
    let token = kept.iter().find(|name| name.contains("-operate-")).unwrap();
    bench
        .keys
        .put(&token.replace("-operate-", "-discuss-"), "{}")
        .unwrap();
    bench.engine().forget_key(&record_id).unwrap();
    assert!(
        bench.keys.saved.borrow().is_empty(),
        "neither key nor token"
    );
    assert_eq!(bench.status(), SetupStatus::KeyMissing);
    assert!(!bench.uses_app(), "its projects use the person's login");
    let ledger = bench.ledger();
    assert!(ledger.apps[0].removal.is_none() && ledger.apps[0].key_fingerprint.is_none());
    let world = bench.github.world();
    assert!(world.registered && world.installed == [5]);
    assert!(world.gist.is_some(), "the other computers still find it");
}

/// AC-024: without a login there is no account to make the App under.
#[test]
fn the_first_setup_needs_the_github_login() {
    let bench = Bench::new();
    let signed_out = Engine {
        login: || None,
        ..bench.engine()
    };
    assert_eq!(
        signed_out.begin("", None),
        Err("Sign in to GitHub first.".to_string())
    );
    assert_eq!(bench.ledger(), AppLedger::default());
    assert!(bench.github.world().seen.is_empty());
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
        assert!(bench.engine().begin(repository, Some(PROJECT)).is_err());
    }
    bench.keys.broken = true;
    assert!(bench.engine().begin(REPOSITORY, Some(PROJECT)).is_err());
    assert!(!bench.path.exists());
    assert_eq!(bench.github.world().seen.len(), 0);
}

#[test]
fn proposed_names_fit_github() {
    let account = "an-account-with-thirty-nine-characters1";
    for name in proposed_names(account)
        .iter()
        .chain(&proposed_names("octo"))
    {
        assert!(name.len() <= APP_NAME_MAX, "{name}");
        assert!(name.starts_with("gwt-") && !name.ends_with('-'), "{name}");
    }
    let bench = Bench::new();
    bench.github.world().taken_names = BTreeSet::from(["gwt-octo".to_string()]);
    let name = bench.form().manifest["name"].as_str().unwrap().to_string();
    assert!(name.starts_with("gwt-octo-"), "{name}");
}

/// AC-020: the owner's next repository needs no second App.
#[test]
fn another_repository_of_the_owner_uses_the_same_app() {
    let bench = Bench::new();
    bench.ready();
    let next = bench.engine().begin("octo/other", Some(PROJECT)).unwrap();
    assert_eq!(
        next,
        NextStep::Open {
            url: "https://github.com/apps/gwt-octo/installations/new".into()
        }
    );
    assert_eq!(bench.ledger().apps.len(), 1);
    // Another account's repository does.
    assert!(matches!(
        bench.engine().begin("someone/tool", Some(PROJECT)).unwrap(),
        NextStep::Register(_)
    ));
    assert_eq!(bench.view().others.len(), 1);
    assert_eq!(bench.view().others[0].account, "someone");
}

/// FR-048: gwt finds the App by what it wrote, and asks for a key of this
/// computer instead of a second App.
#[test]
fn another_computer_finds_the_app_by_what_it_wrote() {
    const WORK: &str = "text\n<!-- gwt-agent-work {} -->";
    let bench = Bench::new();
    bench.engine().find(REPOSITORY).unwrap();
    assert_eq!(bench.status(), SetupStatus::NotCreated, "nothing to find");
    for comment in [("someone", WORK), ("octo", "written by another App")] {
        bench.github.world().comment = Some(comment);
        bench.engine().find(REPOSITORY).unwrap();
        assert_eq!(bench.status(), SetupStatus::NotCreated, "{comment:?}");
    }

    bench.github.world().comment = Some(("octo", WORK));
    bench.engine().find(REPOSITORY).unwrap();
    let app = bench.view().app.unwrap();
    assert_eq!(app.status, SetupStatus::KeyMissing);
    assert_eq!(app.name.as_deref(), Some("gwt-octo"));
    assert_eq!(
        app.settings_url.as_deref(),
        Some("https://github.com/settings/apps/gwt-octo/")
    );
    assert_eq!(app.key_fingerprint, None);
    assert_eq!(bench.begin(), NextStep::AddKey);
    assert_eq!(bench.github.requests("/app-manifests/"), 0);

    // Without looking first, the setup finds it too.
    let other = Bench::new();
    other.github.world().comment = Some(("octo", WORK));
    assert_eq!(other.begin(), NextStep::AddKey);
    {
        let mut world = other.github.world();
        world.registered = true;
        world.installed = vec![5];
    }
    other
        .engine()
        .add_key(REPOSITORY, Some(PROJECT), 77, &pem())
        .unwrap();
    assert!(other.uses_app(), "the project it was set up from");

    // One the person removes here does not come back by itself.
    other.remove();
    other.engine().find(REPOSITORY).unwrap();
    assert_eq!(other.status(), SetupStatus::NotCreated);
}

/// FR-050: a computer that made the App leaves its number in the person's
/// secret gist, and another one finds it before anything was written.
#[test]
fn another_computer_finds_the_app_in_the_persons_gist() {
    let bench = Bench::new();
    let form = bench.form();
    assert!(bench.github.world().gist.is_none(), "no App, nothing noted");
    bench.engine().complete(&form.state, CODE).unwrap();
    let note = bench.github.world().gist.clone().unwrap().to_string();
    assert!(note.contains("gwt-octo") && note.contains("77"), "{note}");
    for secret in [
        CLIENT_SECRET,
        WEBHOOK_SECRET,
        CODE,
        "PRIVATE KEY",
        REPOSITORY,
    ] {
        assert!(!note.contains(secret), "the gist holds {secret}");
    }

    let other = Bench {
        github: FakeGitHub {
            base: bench.github.base.clone(),
            world: bench.github.world.clone(),
        },
        ..Bench::new()
    };
    other.engine().find(REPOSITORY).unwrap();
    assert_eq!(other.status(), SetupStatus::KeyMissing);
    assert_eq!(other.view().app.unwrap().name.as_deref(), Some("gwt-octo"));

    // The person renames the App: the next check corrects the note.
    {
        let mut world = bench.github.world();
        world.installed = vec![5];
        world.renamed = true;
    }
    bench.engine().check(&form.record_id, None).unwrap();
    assert_eq!(bench.view().app.unwrap().name.as_deref(), Some("renamed"));
    let note = bench.github.world().gist.clone().unwrap().to_string();
    assert!(
        note.contains("renamed") && !note.contains("gwt-octo\\"),
        "{note}"
    );

    // A file the person put there stays when the App goes.
    let gist = bench.github.world().gist.clone();
    bench.github.world().gist.as_mut().unwrap()["files"]["notes.md"] = json!({ "content": "mine" });
    let login = "person-login";
    let github = GitHubApps::new(&bench.github.base).unwrap();
    let mut noted = github.noted_apps(login).unwrap();
    noted.apps.clear();
    github.note_apps(login, &noted).unwrap();
    assert_eq!(bench.github.requests("DELETE /gists/"), 0);
    bench.github.world().gist = gist;

    // Removing the App takes it out, and gwt's gist goes with it.
    bench.remove();
    assert!(bench.github.world().gist.is_none());
    assert_eq!(bench.github.requests("DELETE /gists/other"), 0);
}

#[test]
fn an_old_note_or_a_login_without_gists_does_not_stop_the_setup() {
    let bench = Bench::new();
    bench.ready();
    // The person deleted the App on GitHub: the note is left behind.
    bench.github.world().registered = false;
    let other = Bench {
        github: FakeGitHub {
            base: bench.github.base.clone(),
            world: bench.github.world.clone(),
        },
        ..Bench::new()
    };
    other.engine().find(REPOSITORY).unwrap();
    assert_eq!(other.status(), SetupStatus::NotCreated);
    assert!(matches!(other.begin(), NextStep::Register(_)));

    let without = Bench::new();
    without.github.world().no_gists = true;
    let record_id = without.ready();
    assert!(!without.ledger().apps[0].noted);
    without.github.world().no_gists = false;
    without.engine().check(&record_id, None).unwrap();
    assert!(without.ledger().apps[0].noted, "noted at the next check");
}

/// FR-048: deleting one key on GitHub stops one computer, which then asks for
/// a new key of the same App.
#[test]
fn a_key_deleted_on_github_is_replaced_without_a_new_app() {
    let bench = Bench::new();
    let record_id = bench.ready();
    bench.github.world().key_refused = true;
    bench.engine().check(&record_id, None).unwrap();
    assert_eq!(bench.status(), SetupStatus::KeyMissing);
    assert_eq!(bench.begin(), NextStep::AddKey);
    bench.github.world().key_refused = false;
    bench
        .engine()
        .add_key(REPOSITORY, None, 77, &pem())
        .unwrap();
    assert_eq!(bench.status(), SetupStatus::Ready);
    assert_eq!(bench.ledger().apps.len(), 1);
}

/// AC-021: another computer adds a key, and GitHub decides whether it fits.
#[test]
fn another_computer_adds_a_key_of_the_same_app() {
    let bench = Bench::new();
    {
        let mut world = bench.github.world();
        world.registered = true;
        world.installed = vec![5];
    }
    let refused = |app_id, key: &str, reason: &str| {
        let error = bench
            .engine()
            .add_key(REPOSITORY, Some(PROJECT), app_id, key)
            .unwrap_err();
        assert!(error.contains(reason), "{error}");
        assert!(!bench.path.exists() || bench.ledger().apps.is_empty());
        assert!(bench.keys.saved.borrow().is_empty());
    };
    refused(78, &pem(), "names no App");
    refused(
        77,
        "-----BEGIN RSA PRIVATE KEY-----\nAAAA",
        "does not accept",
    );
    bench.github.world().key_refused = true;
    refused(77, &pem(), "does not accept");
    bench.github.world().key_refused = false;
    bench.github.world().owner = "someone".into();
    refused(77, &pem(), "does not belong to octo");
    bench.github.world().owner = "octo".into();

    let next = bench
        .engine()
        .add_key(REPOSITORY, Some(PROJECT), 77, &pem())
        .unwrap();
    assert_eq!(next, NextStep::Ready);
    assert_eq!(bench.status(), SetupStatus::Ready);
    assert_eq!(bench.github.requests("/app-manifests/"), 0);
    bench.assert_no_secret();
    assert_eq!(
        bench.view().app.unwrap().key_fingerprint.as_deref(),
        Some("SHA256:+sin9SgRJfTh3r3E6535oEb8Q11WkZQ9w93wQJxVtPY=")
    );
    // One App for the account: a different one does not slip in.
    let error = bench
        .engine()
        .add_key(REPOSITORY, Some(PROJECT), 78, &pem())
        .unwrap_err();
    assert!(error.contains("already uses another App"), "{error}");
}

/// AC-015, AC-016: uninstalled first, then the key, then the person's step.
#[test]
fn removing_the_app_clears_it_away_in_order() {
    let bench = Bench::new();
    let record_id = bench.ready();
    {
        let mut world = bench.github.world();
        world.installed = vec![5, 6];
        world.open_items = vec![12, 34];
        world.seen.clear();
    }
    bench.remove();

    assert!(bench.github.world().installed.is_empty());
    assert!(bench.keys.saved.borrow().is_empty());
    // A new setup does not get the old App.
    assert_eq!(bench.status(), SetupStatus::NotCreated);
    let left = bench.view().leftovers.remove(0);
    assert_eq!(left.stage, RemovalStage::DeleteRegistration);
    assert_eq!(left.name, "gwt-octo");
    assert_eq!(
        left.delete_url,
        "https://github.com/settings/apps/gwt-octo/advanced"
    );
    assert!(left.can_keep && !left.installation_may_remain && !left.unconfirmed);
    assert_eq!(
        bench.ledger().written_by_removed_apps[REPOSITORY],
        BTreeSet::from([12, 34])
    );
    bench.assert_no_secret();

    // It stays listed until the person says so, and nothing asks GitHub again.
    let asked = bench.github.world().seen.len();
    bench.engine().advance_due().unwrap();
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
    bench.remove();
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
    bench.engine().advance_due().unwrap();
    assert_eq!(bench.github.world().installed, [6]);
    bench.now += 60;
    bench.engine().advance_due().unwrap();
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
    bench.remove();
    assert!(bench.keys.saved.borrow().is_empty());
    assert!(bench.ledger().apps.is_empty());
}

#[test]
fn a_refused_key_says_that_an_installation_may_remain() {
    let bench = Bench::new();
    let record_id = bench.ready();
    bench.github.world().key_refused = true;
    bench.remove();
    let left = &bench.view().leftovers[0];
    assert_eq!(left.stage, RemovalStage::Uninstall);
    assert!(left.installation_may_remain && !left.can_keep);
    assert_eq!(bench.keys.saved.borrow().len(), 1);
    // Deleting the registration uninstalls the App too.
    bench.engine().confirm_deleted(&record_id).unwrap();
    assert!(bench.keys.saved.borrow().is_empty());
}

#[test]
fn an_app_removed_during_the_setup_stays_unconfirmed() {
    let bench = Bench::new();
    let form = bench.form();
    bench.remove();
    let left = &bench.view().leftovers[0];
    assert!(left.unconfirmed);
    assert_eq!(left.name, "gwt-octo");
    assert_eq!(left.delete_url, "https://github.com/settings/apps");
    assert!(bench.engine().complete(&form.state, CODE).is_err());
    assert_eq!(bench.github.requests("/app-manifests/"), 0);
}

/// FR-041: the warning names the projects that go back to the person's login.
#[test]
fn removing_the_app_gives_its_projects_back_to_the_login() {
    let bench = Bench::new();
    bench.ready();
    bench.engine().use_app(PROJECT, REPOSITORY).unwrap();
    assert_eq!(bench.view().app.unwrap().used_by, [REPOSITORY]);
    bench.remove();
    assert!(!bench.uses_app());
    assert!(bench.ledger().projects.is_empty());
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
        web::Reply::Answer { .. } => panic!("a page"),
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
        web::Reply::Redirect("https://github.com/apps/gwt-octo/installations/new".into())
    );
    let cancelled = html(web::created(local(), host, None, None, |_| {
        panic!("asked gwtd")
    }));
    assert!(cancelled.contains("Start the setup again"));
}

/// FR-048: the key goes from the form to gwtd and into no page.
#[test]
fn the_key_page_takes_one_key_from_this_computer() {
    let bench = Bench::new();
    bench.github.world().registered = true;
    let host = Some("127.0.0.1:8080");
    let html = |reply: web::Reply| match reply {
        web::Reply::Page { html, .. } => html,
        web::Reply::Redirect(url) => panic!("redirected to {url}"),
        web::Reply::Answer { .. } => panic!("a page"),
    };
    // A known App needs no number, only the file.
    let known = web::KnownApp {
        app_id: 77,
        name: "gwt-octo".into(),
        url: "https://github.com/settings/apps/gwt-octo/".into(),
    };
    let path = web::open_key(REPOSITORY, None, Some(known)).unwrap();
    let ticket = path.split_once("?ticket=").unwrap().1;
    let form = html(web::key_form(local(), host, Some(ticket)));
    assert!(form.contains("href=\"https://github.com/settings/apps/gwt-octo/\""));
    assert!(!form.contains("app_id"), "{form}");

    let path = web::open_key(REPOSITORY, Some(PROJECT), None).unwrap();
    let ticket = path.split_once("?ticket=").unwrap().1.to_string();
    assert!(html(web::key_form(local(), host, Some(&ticket))).contains("name=\"key\""));
    let elsewhere: SocketAddr = "192.0.2.4:50000".parse().unwrap();
    assert!(!html(web::key_form(elsewhere, host, Some(&ticket))).contains("<form"));

    let send = |peer, ticket: &str, app_id: &str, key: &str, asked: &mut usize| {
        let body: String = [
            ("ticket\"", ticket),
            ("app_id\"", app_id),
            (
                "key\"; filename=\"a.pem\"\r\nContent-Type: application/octet-stream",
                key,
            ),
        ]
        .iter()
        .map(|(name, value)| {
            format!("--mark\r\nContent-Disposition: form-data; name=\"{name}\r\n\r\n{value}\r\n")
        })
        .chain(["--mark--\r\n".to_string()])
        .collect();
        let page = html(web::key_sent(
            peer,
            host,
            Some("multipart/form-data; boundary=mark"),
            body.as_bytes(),
            |request| {
                *asked += 1;
                worker::run(&bench.engine(), request)
            },
        ));
        assert!(!page.contains("PRIVATE KEY"));
        page
    };
    let mut asked = 0;
    assert!(send(elsewhere, &ticket, "77", &pem(), &mut asked).contains("computer it runs on"));
    assert!(send(local(), "other", "77", &pem(), &mut asked).contains("no longer valid"));
    assert!(send(local(), &ticket, "x", &pem(), &mut asked).contains("not right"));
    assert!(send(local(), &ticket, "77", "hello", &mut asked).contains("not right"));
    assert_eq!(asked, 0);
    assert!(send(local(), &ticket, "78", &pem(), &mut asked).contains("was not added"));
    // The person deletes the key on GitHub while gwt is still checking it.
    bench.github.world().key_refused_after = Some(1);
    let refused = send(local(), &ticket, "77", &pem(), &mut asked);
    assert!(refused.contains("no longer accepts this key"), "{refused}");
    {
        let mut world = bench.github.world();
        world.key_refused_after = None;
        world.key_refused = false;
    }
    let done = send(local(), &ticket, "77", &pem(), &mut asked);
    assert!(done.contains("/apps/gwt-octo/installations/new"), "{done}");
    assert_eq!(bench.keys.saved.borrow().len(), 1);
    // The address works once.
    assert!(send(local(), &ticket, "77", &pem(), &mut asked).contains("no longer valid"));
    assert_eq!(asked, 3);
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
    assert!(bench.engine().begin(REPOSITORY, Some(PROJECT)).is_err());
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
    let token = |bench: &Bench, use_| bench.engine().token(REPOSITORY, use_);
    assert!(token(&bench, TokenUse::Operate)
        .unwrap_err()
        .contains("not set up"));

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
        refusal.contains("gwt's App") && refusal.contains("503"),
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
    bench.engine().token(REPOSITORY, TokenUse::Operate).unwrap();
    bench.remove();
    let left: Vec<_> = bench.keys.saved.borrow().keys().cloned().collect();
    assert!(left.is_empty(), "{left:?} {:?}", bench.ledger().apps);
    assert!(bench.engine().token(REPOSITORY, TokenUse::Operate).is_err());
}

/// AC-003, FR-006 to FR-008, FR-012: each use asks for no more than it needs,
/// and none may change the repository's rules or pass a review.
#[test]
fn a_token_carries_only_the_permissions_of_its_use() {
    let operate = TokenUse::Operate.permissions();
    assert_eq!(operate.get("issues"), Some(&"write"));
    assert_eq!(operate.get("discussions"), None);
    assert_eq!(
        TokenUse::Service.permissions().get("discussions"),
        Some(&"write")
    );
    assert_eq!(
        TokenUse::Push.permissions(),
        BTreeMap::from([
            ("contents", "write"),
            ("metadata", "read"),
            ("workflows", "write")
        ])
    );
    assert!(TokenUse::Read
        .permissions()
        .values()
        .all(|level| *level == "read"));
    assert!(!app_permissions().contains_key("administration"));
    assert_eq!(app_permissions()["checks"], "read");
}

/// AC-009, FR-015, FR-029, FR-031: a project is switched only when GitHub
/// confirms the App, and goes back at once.
#[test]
fn a_project_is_switched_only_when_the_app_is_ready() {
    let mut bench = Bench::new();
    let use_app = |bench: &Bench| bench.engine().use_app(PROJECT, REPOSITORY);
    assert!(use_app(&bench).unwrap_err().contains("no GitHub App"));
    let record_id = bench.ready();
    assert!(!bench.uses_app(), "the App alone changes nothing");
    bench.github.world().signed_commits = true;
    assert!(use_app(&bench).unwrap_err().contains("signed commits"));
    assert!(!bench.uses_app());
    bench.github.world().signed_commits = false;
    use_app(&bench).unwrap();
    assert!(bench.uses_app());

    // GitHub's word counts, not the last record.
    bench.engine().use_login(PROJECT).unwrap();
    assert!(!bench.uses_app());
    bench.github.world().installed.clear();
    assert!(use_app(&bench).unwrap_err().contains("not ready"));

    // The project the setup was started from switches by itself, once.
    bench.github.world().installed = vec![5];
    bench.engine().check(&record_id, None).unwrap();
    assert_eq!(bench.begin(), NextStep::Ready);
    bench.github.world().signed_commits = true;
    let start = |bench: &Bench| bench.engine().start_projects(&record_id);
    assert!(start(&bench).unwrap_err().contains("signed commits"));
    bench.github.world().signed_commits = false;
    start(&bench).unwrap();
    assert!(!bench.uses_app(), "it was said once and is not retried");
    assert_eq!(bench.begin(), NextStep::Ready);
    start(&bench).unwrap();
    assert!(bench.uses_app());
    bench.engine().use_login(PROJECT).unwrap();

    // Going back also ends a setup that has not switched the project yet.
    assert_eq!(bench.begin(), NextStep::Ready);
    bench.engine().use_login(PROJECT).unwrap();
    start(&bench).unwrap();
    assert!(!bench.uses_app(), "the person's choice stays");

    // Going back needs neither GitHub nor a key.
    bench.github.world().installed = vec![5];
    use_app(&bench).unwrap();
    bench.keys.broken = true;
    bench.github.world().key_refused = true;
    bench.engine().use_login(PROJECT).unwrap();
    assert!(!bench.uses_app());
}
