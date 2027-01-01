//! tools-and-accounts AC-009 to AC-011, against a server and a credential
//! store made up for the test.

use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    sync::{Arc, Mutex},
};

use super::*;

thread_local! {
    /// Stands in for the list of models of every company.
    pub(super) static MODELS_URL: RefCell<Option<String>> = const { RefCell::new(None) };
}

const KEY: &str = "example-key-000000001234";

#[derive(Default)]
struct Keys {
    saved: RefCell<BTreeMap<String, String>>,
    locked: Cell<bool>,
}

impl SecretStore for Keys {
    fn put(&self, name: &str, secret: &str) -> std::result::Result<(), String> {
        if self.locked.get() {
            return Err("the store is locked".into());
        }
        self.saved.borrow_mut().insert(name.into(), secret.into());
        Ok(())
    }
    fn get(&self, name: &str) -> std::result::Result<Option<String>, String> {
        Ok(self.saved.borrow().get(name).cloned())
    }
    fn delete(&self, name: &str) -> std::result::Result<(), String> {
        if self.locked.get() {
            return Err("the store is locked".into());
        }
        self.saved.borrow_mut().remove(name);
        Ok(())
    }
}

/// How the made-up server behaves now.
#[derive(Clone)]
struct Behaviour {
    models: Vec<&'static str>,
    speaks: &'static str,
    /// The only key it accepts, or none at all.
    key: Option<&'static str>,
}

/// A server that lists models and speaks one format.
fn server(behaviour: Behaviour) -> (String, Arc<Mutex<Behaviour>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let address = format!("http://{}", listener.local_addr().expect("address"));
    let behaviour = Arc::new(Mutex::new(behaviour));
    let current = Arc::clone(&behaviour);
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream.try_clone().expect("stream"));
            let mut first = String::new();
            reader.read_line(&mut first).expect("request");
            let (mut key, mut length) = (None, 0);
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).expect("header");
                let Some((name, value)) = line.trim().split_once(':') else {
                    break;
                };
                if name.eq_ignore_ascii_case("authorization") {
                    let value = value.trim().strip_prefix("Bearer ");
                    key = value.map(str::to_owned);
                } else if name.eq_ignore_ascii_case("content-length") {
                    length = value.trim().parse().expect("length");
                }
            }
            reader
                .read_exact(&mut vec![0; length])
                .expect("request body");
            let now = current.lock().unwrap().clone();
            let path = first.split(' ').nth(1).expect("path");
            let (status, body) = if now.key.is_some() && key.as_deref() != now.key {
                ("401 Unauthorized", String::new())
            } else if path == "/v1/models" {
                let data: Vec<_> = now
                    .models
                    .iter()
                    .map(|id| serde_json::json!({ "id": id }))
                    .collect();
                ("200 OK", serde_json::json!({ "data": data }).to_string())
            } else if path == now.speaks {
                ("400 Bad Request", String::new())
            } else {
                ("404 Not Found", String::new())
            };
            let length = body.len();
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}"
            );
        }
    });
    (address, behaviour)
}

fn open_server() -> Behaviour {
    Behaviour {
        models: vec!["small", "large"],
        speaks: "/v1/responses",
        key: None,
    }
}

fn new<'a>(address: &'a str, key: Option<&'a str>) -> NewModelServer<'a> {
    NewModelServer {
        place: Place::Address(address),
        name: "",
        key,
        model: Some("small"),
        phone: None,
    }
}

fn saved_text() -> String {
    fs::read_to_string(path()).expect("saved file")
}

#[test]
fn a_server_is_added_with_and_without_a_key() {
    let home = tempfile::tempdir().expect("home");
    let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
    let keys = Keys::default();
    let (address, _) = server(open_server());

    // A computer without a credential store can still add one without a key.
    keys.locked.set(true);
    let plain = add(&keys, &new(&format!("{address}/v1/"), Some("  "))).expect("no key");
    assert_eq!(plain.key_end, None);
    assert_eq!(plain.address, address);
    assert_eq!(plain.name, address.trim_start_matches("http://"));
    assert_eq!(plain.models, Some(vec!["small".into(), "large".into()]));
    assert_eq!(plain.tools(), ["codex"]);
    assert_eq!(plain.not_ready(), None);
    assert!(matches!(
        add(&keys, &new(&address, Some(KEY))),
        Err(ModelServerError::KeyStore(_))
    ));
    assert_eq!(
        list().expect("list"),
        std::slice::from_ref(&plain),
        "a row without its key is not saved"
    );

    keys.locked.set(false);
    let keyed = add(&keys, &new(&address, Some(KEY))).expect("key");
    assert_eq!(keyed.key_end.as_deref(), Some("1234"));
    assert_eq!(key_of(&keys, &keyed).expect("key").as_deref(), Some(KEY));
    assert_eq!(key_of(&keys, &plain).expect("no key"), None);
    assert!(!saved_text().contains("example-key"));
    assert!(!format!("{keyed:?}").contains("example-key"));
    assert_eq!(list().expect("list"), [plain, keyed]);
}

#[test]
fn a_key_is_changed_only_once_the_server_accepts_it() {
    let home = tempfile::tempdir().expect("home");
    let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
    let keys = Keys::default();
    let (address, behaviour) = server(open_server());
    let id = add(&keys, &new(&address, None)).expect("add").id;

    behaviour.lock().unwrap().key = Some(KEY);
    let problem = |result: Result<ModelServer>| match result {
        Err(ModelServerError::Server(problem)) => problem,
        other => panic!("expected a problem of the server: {other:?}"),
    };
    assert_eq!(problem(refresh(&keys, &id)), EndpointProblem::KeyNeeded);
    assert_eq!(
        problem(set_key(&keys, &id, Some("another-wrong-key"))),
        EndpointProblem::KeyRefused
    );
    assert!(keys.saved.borrow().is_empty());

    let keyed = set_key(&keys, &id, Some(KEY)).expect("key");
    assert_eq!(keyed.key_end.as_deref(), Some("1234"));
    refresh(&keys, &id).expect("the saved key is used");
    keys.saved.borrow_mut().clear();
    assert!(matches!(
        refresh(&keys, &id),
        Err(ModelServerError::KeyStore(_))
    ));
    set_key(&keys, &id, Some(KEY)).expect("a key that went missing is entered again");

    assert_eq!(
        problem(set_key(&keys, &id, None)),
        EndpointProblem::KeyNeeded
    );
    assert_eq!(keys.saved.borrow().len(), 1);
    behaviour.lock().unwrap().key = None;
    assert_eq!(set_key(&keys, &id, None).expect("removed").key_end, None);
    assert!(keys.saved.borrow().is_empty());
    keys.locked.set(true);
    set_key(&keys, &id, None).expect("no key to remove");
}

#[test]
fn a_chosen_model_stays_when_the_server_drops_it() {
    let home = tempfile::tempdir().expect("home");
    let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
    let keys = Keys::default();
    let (address, behaviour) = server(open_server());
    let unchosen = NewModelServer {
        model: None,
        phone: None,
        ..new(&address, None)
    };
    let added = add(&keys, &unchosen).expect("add");
    assert_eq!(added.not_ready(), Some(NotReady::NoModel));
    let chosen = choose_model(&added.id, " large ").expect("choose");
    assert_eq!(
        (chosen.model.as_deref(), chosen.not_ready()),
        (Some("large"), None)
    );

    assert_eq!(rename(&added.id, " Desk ").expect("rename").name, "Desk");
    let host = address.split("://").nth(1).unwrap();
    assert_eq!(rename(&added.id, " ").expect("rename").name, host);

    behaviour.lock().unwrap().models = vec!["small"];
    let gone = refresh(&keys, &added.id).expect("refresh");
    assert_eq!(gone.model.as_deref(), Some("large"));
    assert_eq!(gone.not_ready(), Some(NotReady::ModelGone));
    assert!(matches!(
        choose_model(&added.id, " "),
        Err(ModelServerError::ModelName)
    ));

    // A server that lists nothing takes the typed name as it is.
    let typed = ModelServer {
        models: None,
        ..gone
    };
    assert_eq!(typed.not_ready(), None);
    let mute = ModelServer {
        formats: Vec::new(),
        ..typed
    };
    assert_eq!(mute.not_ready(), Some(NotReady::NoTool));
}

#[test]
fn deleting_a_server_takes_its_key_along() {
    let home = tempfile::tempdir().expect("home");
    let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
    let keys = Keys::default();
    let (address, _) = server(open_server());
    let first = add(&keys, &new(&address, Some(KEY))).expect("first");
    let second = add(&keys, &new(&address, None)).expect("second");

    keys.locked.set(true);
    assert!(matches!(
        delete(&keys, &first.id),
        Err(ModelServerError::KeyStore(_))
    ));
    assert_eq!(
        list().expect("list").len(),
        2,
        "a key left behind stays reachable"
    );
    keys.locked.set(false);
    delete(&keys, &first.id).expect("delete");
    assert!(keys.saved.borrow().is_empty());
    assert_eq!(list().expect("list"), [second]);
    assert!(matches!(
        delete(&keys, &first.id),
        Err(ModelServerError::Unknown)
    ));
}

/// hermes-llm-endpoint-selection AC-6: gwt keeps the servers in a file of its
/// own, and the settings Hermes has of the person are only read.
#[test]
fn a_server_comes_changes_and_goes_without_touching_the_settings_of_hermes() {
    let home = tempfile::tempdir().expect("home");
    let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
    let own = home.path().join(".hermes");
    let text = "# mine\nmodel:\n  provider: custom:desk\ncustom_providers:\n\
                \x20 - {name: desk, base_url: 'http://127.0.0.1:1/v1'}\n";
    fs::create_dir_all(&own).unwrap();
    fs::write(own.join("config.yaml"), text).unwrap();
    let unchanged = |step: &str| {
        let now = fs::read_to_string(own.join("config.yaml")).unwrap();
        assert_eq!(now, text, "{step}");
        assert_eq!(fs::read_dir(&own).unwrap().count(), 1, "{step}");
    };
    let keys = Keys::default();
    let (address, _) = server(open_server());

    let id = add(&keys, &new(&address, Some(KEY))).expect("add").id;
    unchanged("add");
    choose_model(&id, "large").expect("choose");
    rename(&id, "Desk").expect("rename");
    set_key(&keys, &id, None).expect("remove the key");
    refresh(&keys, &id).expect("refresh");
    unchanged("edit");
    delete(&keys, &id).expect("delete");
    assert!(list().expect("list").is_empty());
    unchanged("delete");
}

#[test]
fn each_format_opens_the_tools_that_speak_it() {
    assert_eq!(tools_for(&[]), [""; 0]);
    assert_eq!(tools_for(&[ApiFormat::ChatCompletions]), [""; 0]);
    assert_eq!(tools_for(&[ApiFormat::Responses]), ["codex"]);
    assert_eq!(tools_for(&[ApiFormat::AnthropicMessages]), ["claude"]);
    // A GLM plan works without ZCode (tools-and-accounts FR-055).
    assert_eq!(tools_of(OtherCompany::ZAi), ["claude", "codex"]);
}

#[test]
fn a_file_of_a_newer_gwt_is_left_alone() {
    let home = tempfile::tempdir().expect("home");
    let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
    let newer = r#"{"schema_version":99,"servers":[]}"#;
    fs::create_dir_all(path().parent().unwrap()).unwrap();
    fs::write(path(), newer).unwrap();
    let (address, _) = server(open_server());
    let keys = Keys::default();
    assert!(matches!(
        add(&keys, &new(&address, Some(KEY))),
        Err(ModelServerError::Io(_))
    ));
    assert_eq!(saved_text(), newer);
    assert!(keys.saved.borrow().is_empty(), "no key without a row");
}

#[test]
fn a_server_that_cannot_take_work_now_says_why_before_a_start() {
    let home = tempfile::tempdir().expect("home");
    let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
    let keys = Keys::default();
    let (address, behaviour) = server(Behaviour {
        key: Some(KEY),
        ..open_server()
    });
    let saved = add(&keys, &new(&address, Some(KEY))).expect("with a key");
    assert_eq!(not_answering(&saved, Some(KEY)), None);

    let refused = not_answering(&saved, Some("another-key")).expect("refused");
    assert!(refused.contains("refused this API key"), "{refused}");
    behaviour.lock().unwrap().models = vec!["large"];
    assert_eq!(
        not_answering(&saved, Some(KEY)),
        Some(NotReady::ModelGone.to_string())
    );

    let free = TcpListener::bind("127.0.0.1:0").expect("bind");
    let gone = format!("http://{}", free.local_addr().expect("address"));
    drop(free);
    let stopped = ModelServer {
        address: gone,
        name: "Desk".into(),
        ..saved
    };
    let reason = not_answering(&stopped, Some(KEY)).expect("stopped");
    assert!(reason.contains("Desk does not answer"), "{reason}");
    assert!(!reason.contains(KEY));
}

/// tools-and-accounts FR-034, runtime-environment-model FR-035 to FR-039.
#[test]
fn a_key_of_another_company_is_added_without_an_address() {
    let home = tempfile::tempdir().expect("home");
    let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
    let keys = Keys::default();
    let (address, behaviour) = server(Behaviour {
        models: vec!["glm-5.4", "glm-5.3-flash"],
        speaks: "",
        key: Some(KEY),
    });
    MODELS_URL.set(Some(format!("{address}/v1/models")));
    let new = |key| NewModelServer {
        place: Place::Company(OtherCompany::ZAi),
        name: "",
        key,
        model: Some("glm-5.4"),
        phone: None,
    };
    for (key, expected) in [
        (None, EndpointProblem::KeyNeeded),
        (Some("sk-wrong-key-0000"), EndpointProblem::KeyRefused),
        (Some("sk key"), EndpointProblem::KeyFormat),
    ] {
        match add(&keys, &new(key)) {
            Err(ModelServerError::Server(problem)) => assert_eq!(problem, expected),
            other => panic!("{key:?}: {other:?}"),
        }
    }
    assert!(list().expect("list").is_empty());

    let added = add(&keys, &new(Some(KEY))).expect("add");
    assert_eq!(added.name, "Z.ai …1234");
    assert!(!added.has_given_name());
    assert_eq!(added.tools(), ["claude", "codex"]);
    assert_eq!(added.not_ready(), None);
    assert_eq!((added.address.as_str(), added.formats.len()), ("", 0));
    assert_eq!(key_of(&keys, &added).expect("key").as_deref(), Some(KEY));
    assert!(!saved_text().contains(KEY));
    assert!(matches!(
        add(&keys, &new(Some(KEY))),
        Err(ModelServerError::Added(name)) if name == "Z.ai …1234"
    ));

    // The key cannot be taken away, only replaced.
    assert!(set_key(&keys, &added.id, None).is_err());
    let other = "sk-another-key-5678";
    behaviour.lock().unwrap().key = Some(other);
    let replaced = set_key(&keys, &added.id, Some(other)).expect("replace");
    assert_eq!(replaced.name, "Z.ai …5678");
    behaviour.lock().unwrap().models = vec!["glm-6"];
    let gone = refresh(&keys, &added.id).expect("refresh");
    assert_eq!(gone.not_ready(), Some(NotReady::ModelGoneAtCompany));
    assert_eq!(not_answering(&gone, Some(KEY)), None, "not one to start");

    let mut config = gwt_agent::AgentLaunchBuilder::new(AgentId::Codex).build();
    let before = config.args.clone();
    let unknown = ModelServer {
        company: Some("of-a-newer-gwt".into()),
        ..gone
    };
    assert_eq!(unknown.tools(), [""; 0]);
    assert!(unknown.connect(&mut config, Some(KEY)).is_err());
    assert_eq!(config.args, before);
    MODELS_URL.set(None);
}

/// tools-and-accounts FR-043: the switch alone decides. A key takes work from
/// when the person adds it, and one from an earlier gwt from when they turn it
/// on: an update starts no use that nobody asked for.
#[test]
fn a_key_takes_work_once_the_person_added_it_or_turned_it_on() {
    let home = tempfile::tempdir().expect("home");
    let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
    fs::create_dir_all(path().parent().unwrap()).unwrap();
    let earlier = serde_json::json!({"schema_version": 1, "servers": [{
        "id": "model-server-a", "name": "Z.ai …1234", "company": "zai", "key_end": "1234",
        "model": "glm-5.3"}]});
    fs::write(path(), earlier.to_string()).unwrap();
    let keys = Keys::default();
    let (address, _) = server(Behaviour {
        models: vec!["glm-5.3"],
        speaks: "",
        key: None,
    });
    MODELS_URL.set(Some(format!("{address}/v1/models")));
    let new = NewModelServer {
        place: Place::Company(OtherCompany::DeepSeek),
        name: "",
        key: Some("sk-another-company"),
        model: Some("glm-5.3"),
        phone: None,
    };
    let added = add(&keys, &new).expect("add");
    MODELS_URL.set(None);
    let state = || -> Vec<(bool, bool)> {
        let servers = list().expect("list");
        let state = |key: &ModelServer| (key.takes_work_by_itself(), key.waits_to_be_turned_on());
        servers.iter().map(state).collect()
    };
    assert!(added.takes_work_by_itself());
    assert_eq!(state(), [(false, true), (true, false)]);
    turn_on("model-server-a").expect("turned on");
    assert_eq!(state(), [(true, false); 2]);
}
