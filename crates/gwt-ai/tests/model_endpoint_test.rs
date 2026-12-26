//! tools-and-accounts AC-011 to AC-013, against servers made up for the test.

use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{Arc, Mutex},
};

use gwt_ai::{
    list_company_models, listed_models, look_at_endpoint, ApiFormat, EndpointAddress,
    EndpointProblem,
};

const LIST: &str = r#"{"object":"list","data":[{"id":"small"},{"id":"large"},{"id":"small"}]}"#;

/// One request as the server received it.
#[derive(Debug, Clone)]
struct Asked {
    path: String,
    key: Option<String>,
    body: String,
}

struct Server {
    address: EndpointAddress,
    asked: Arc<Mutex<Vec<Asked>>>,
}

impl Server {
    /// Answers each path with its status line and body, and any other path
    /// with `otherwise`. It stays up as long as the test runs.
    fn start(answers: &[(&str, &str, &str)], otherwise: &str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let address = format!("http://{}", listener.local_addr().expect("address"));
        let asked = Arc::new(Mutex::new(Vec::new()));
        let answers: HashMap<String, (String, String)> = answers
            .iter()
            .map(|(path, status, body)| ((*path).into(), ((*status).into(), (*body).into())))
            .collect();
        let (seen, otherwise) = (Arc::clone(&asked), otherwise.to_owned());
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let request = read(&stream);
                let (status, body) = answers
                    .get(&request.path)
                    .cloned()
                    .unwrap_or((otherwise.clone(), "{}".into()));
                seen.lock().unwrap().push(request);
                reply(stream, &status, &body);
            }
        });
        Self {
            address: EndpointAddress::parse(&address).expect("address"),
            asked,
        }
    }

    fn asked(&self) -> Vec<Asked> {
        self.asked.lock().unwrap().clone()
    }
}

fn read(stream: &TcpStream) -> Asked {
    let mut reader = BufReader::new(stream);
    let mut first = String::new();
    reader.read_line(&mut first).expect("request line");
    let (mut key, mut length) = (None, 0);
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).expect("header");
        let Some((name, value)) = line.trim().split_once(':') else {
            break;
        };
        match name.to_ascii_lowercase().as_str() {
            "authorization" => key = Some(value.trim().to_owned()),
            "content-length" => length = value.trim().parse().expect("length"),
            _ => {}
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).expect("body");
    Asked {
        path: first.split(' ').nth(1).expect("path").to_owned(),
        key,
        body: String::from_utf8(body).expect("text"),
    }
}

fn reply(mut stream: TcpStream, status: &str, body: &str) {
    let length = body.len();
    // The client may have left already.
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}"
    );
}

const FORMATS: [(ApiFormat, &str); 3] = [
    (ApiFormat::ChatCompletions, "/v1/chat/completions"),
    (ApiFormat::Responses, "/v1/responses"),
    (ApiFormat::AnthropicMessages, "/v1/messages"),
];

#[test]
fn each_format_is_told_apart_without_asking_for_text() {
    for (format, path) in FORMATS {
        let server = Server::start(
            &[
                ("/v1/models", "200 OK", LIST),
                (path, "400 Bad Request", "{}"),
            ],
            "404 Not Found",
        );
        let look = look_at_endpoint(&server.address, None).expect("look");
        assert_eq!(look.models, Some(vec!["small".into(), "large".into()]));
        assert_eq!(look.formats, [format]);
        assert!(look.unclear.is_empty());
        for asked in server.asked() {
            assert_eq!(asked.key, None);
            assert!(
                asked.body.is_empty() || asked.body == "{}",
                "nothing to answer is sent: {asked:?}"
            );
        }
    }
}

#[test]
fn a_server_that_answers_every_path_alike_speaks_nothing_for_certain() {
    for otherwise in ["200 OK", "400 Bad Request", "500 Internal Server Error"] {
        let server = Server::start(&[("/v1/models", "200 OK", LIST)], otherwise);
        let look = look_at_endpoint(&server.address, None).expect("look");
        assert!(look.formats.is_empty(), "{otherwise}");
        assert_eq!(look.unclear, ApiFormat::ALL, "{otherwise}");
    }
}

#[test]
fn a_server_without_a_list_is_used_with_a_typed_name() {
    let server = Server::start(
        &[("/v1/responses", "422 Unprocessable Entity", "{}")],
        "404 Not Found",
    );
    let look = look_at_endpoint(&server.address, None).expect("look");
    assert_eq!(look.models, None);
    assert_eq!(look.formats, [ApiFormat::Responses]);
}

#[test]
fn the_key_goes_with_every_request_and_its_problems_have_their_own_reason() {
    let open = Server::start(&[("/v1/models", "200 OK", LIST)], "404 Not Found");
    look_at_endpoint(&open.address, Some(" secret-key ")).expect("look");
    let asked = open.asked();
    assert_eq!(asked.len(), 5);
    for asked in asked {
        assert_eq!(asked.key.as_deref(), Some("Bearer secret-key"));
        assert!(!asked.path.contains("secret") && !asked.body.contains("secret"));
    }

    let guarded = Server::start(&[], "401 Unauthorized");
    let look = |key| look_at_endpoint(&guarded.address, key);
    assert_eq!(look(None), Err(EndpointProblem::KeyNeeded));
    assert_eq!(look(Some("  ")), Err(EndpointProblem::KeyNeeded));
    assert_eq!(look(Some("wrong")), Err(EndpointProblem::KeyRefused));
    assert_eq!(look(Some("two words")), Err(EndpointProblem::KeyFormat));
}

#[test]
fn a_look_before_a_start_asks_for_the_list_alone() {
    let server = Server::start(&[("/v1/models", "200 OK", LIST)], "404 Not Found");
    let models = listed_models(&server.address, Some("sk-key")).unwrap();
    assert_eq!(models.unwrap(), ["small", "large"]);
    let asked = server.asked();
    assert_eq!(asked.len(), 1);
    assert!(asked[0].key.as_deref().unwrap().ends_with("sk-key"));

    let guarded = Server::start(&[], "401 Unauthorized");
    assert_eq!(
        listed_models(&guarded.address, None),
        Err(EndpointProblem::KeyNeeded)
    );
    let without_a_list = Server::start(&[], "404 Not Found");
    assert_eq!(listed_models(&without_a_list.address, None), Ok(None));
}

#[test]
fn a_server_that_guards_only_its_answers_still_asks_for_the_key() {
    let guarded = Server::start(&[("/v1/models", "404 Not Found", "{}")], "401 Unauthorized");
    assert_eq!(
        look_at_endpoint(&guarded.address, None),
        Err(EndpointProblem::KeyNeeded)
    );
}

#[test]
fn a_redirect_is_reported_and_never_gets_the_key() {
    let other = Server::start(&[("/v1/models", "200 OK", LIST)], "404 Not Found");
    let status = format!(
        "307 Temporary Redirect\r\nLocation: {}/v1/models",
        other.address.root()
    );
    let server = Server::start(&[("/v1/models", &status, "")], "404 Not Found");
    assert_eq!(
        look_at_endpoint(&server.address, Some("secret-key")),
        Err(EndpointProblem::Redirected)
    );
    assert!(other.asked().is_empty());
}

#[test]
fn nobody_there_no_answer_and_no_models_read_differently() {
    let free = TcpListener::bind("127.0.0.1:0").expect("bind");
    let gone = format!("http://{}", free.local_addr().expect("address"));
    // Taken connections that are never answered.
    let silent = EndpointAddress::parse(&gone).expect("address");
    assert_eq!(
        look_at_endpoint(&silent, None),
        Err(EndpointProblem::TimedOut)
    );
    drop(free);
    assert_eq!(
        look_at_endpoint(&silent, None),
        Err(EndpointProblem::Unreachable)
    );
    let page = Server::start(
        &[("/v1/models", "200 OK", "<html></html>")],
        "404 Not Found",
    );
    assert_eq!(
        look_at_endpoint(&page.address, None),
        Err(EndpointProblem::NotModels)
    );
}

#[test]
fn an_address_is_read_in_the_ways_people_write_it() {
    for text in [
        "http://127.0.0.1:1234",
        " http://127.0.0.1:1234/ ",
        "http://127.0.0.1:1234/v1",
        "http://127.0.0.1:1234/v1/",
    ] {
        let address = EndpointAddress::parse(text).expect(text);
        assert_eq!(address.root(), "http://127.0.0.1:1234", "{text}");
        assert_eq!(address.v1(), "http://127.0.0.1:1234/v1", "{text}");
    }
    let nested = EndpointAddress::parse("https://models.example.test/team/v1").expect("nested");
    assert_eq!(nested.v1(), "https://models.example.test/team/v1");
    for text in [
        "",
        "127.0.0.1:1234",
        "ftp://example.test",
        "file:///etc/hosts",
        "http://name:secret@example.test",
        "http://example.test/?key=secret",
        "http://example.test/#v1",
    ] {
        assert_eq!(
            EndpointAddress::parse(text),
            Err(EndpointProblem::Address),
            "{text}"
        );
    }
}

#[test]
fn only_a_plain_connection_to_another_computer_sends_in_the_clear() {
    let clear = |text: &str| EndpointAddress::parse(text).expect(text).sends_in_clear();
    assert!(clear("http://192.168.0.5:8000"));
    assert!(clear("http://models.example.test"));
    for text in [
        "https://models.example.test",
        "http://localhost:11434",
        "http://127.0.0.2:8000",
        "http://[::1]:8000",
    ] {
        assert!(!clear(text), "{text}");
    }
}

#[test]
fn a_service_that_bills_is_not_a_local_model() {
    for text in [
        "https://api.openai.com/v1",
        "https://API.Z.AI/api/anthropic",
        "https://openrouter.ai/api/v1",
        "https://api.anthropic.com.",
    ] {
        let address = EndpointAddress::parse(text).expect(text);
        assert_eq!(
            look_at_endpoint(&address, Some("key")),
            Err(EndpointProblem::PaidService),
            "{text}"
        );
    }
    for text in ["https://notz.ai", "https://openai.com.example.test"] {
        let address = EndpointAddress::parse(text).expect(text);
        assert!(!address.is_paid_service(), "{text}");
    }
}

/// runtime-environment-model FR-036, for a company whose address gwt knows.
#[test]
fn the_list_of_a_company_tells_whether_it_takes_the_key() {
    use EndpointProblem as Problem;
    let found = |models: &[&str]| Ok(Some(models.iter().map(|id| (*id).to_owned()).collect()));
    for (status, body, expected) in [
        ("200 OK", LIST, found(&["small", "large"])),
        ("401 Unauthorized", "{}", Err(Problem::KeyRefused)),
        // Some refuse the key inside an answer that is a success for HTTP.
        (
            "200 OK",
            r#"{"code":401,"msg":"token expired or incorrect","success":false}"#,
            Err(Problem::KeyRefused),
        ),
        (
            "400 Bad Request",
            r#"{"error":{"code":"401","message":"wrong"}}"#,
            Err(Problem::KeyRefused),
        ),
        ("429 Too Many Requests", "{}", Err(Problem::NotNow)),
        ("503 Service Unavailable", "{}", Err(Problem::NotNow)),
        ("302 Found", "{}", Err(Problem::Redirected)),
        // It answered, and says nothing of the key.
        ("403 Forbidden", "{}", Ok(None)),
        ("404 Not Found", "{}", Ok(None)),
        ("200 OK", "<html>", Ok(None)),
    ] {
        let server = Server::start(&[("/models", status, body)], "404 Not Found");
        let url = format!("{}/models", server.address.root());
        assert_eq!(
            list_company_models(&url, " sk-key_1 "),
            expected,
            "{status} {body}"
        );
        let asked = server.asked();
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].key.as_deref(), Some("Bearer sk-key_1"));
    }
    for (key, expected) in [
        (" ", Problem::KeyNeeded),
        ("sk key", Problem::KeyFormat),
        ("sk-$(id)", Problem::KeyFormat),
    ] {
        assert_eq!(
            list_company_models("http://127.0.0.1:9/models", key),
            Err(expected)
        );
    }
}
