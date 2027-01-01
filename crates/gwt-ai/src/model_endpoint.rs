//! A look at a model server the person runs or was given an address for:
//! which models it offers, and which API formats it speaks
//! (tools-and-accounts FR-015 to FR-018).
//!
//! Nothing here makes the server generate text. The list comes from
//! `GET /v1/models`. A format is recognized by sending its path a request
//! without the fields it requires: a server that speaks the format refuses
//! it, and one that does not has no such path. A path that no server has is
//! asked as well: a server that refuses that one too refuses everything, and
//! its refusals say nothing.

use std::{io::Read, net::IpAddr, time::Duration};

use reqwest::{
    blocking::{Client, RequestBuilder, Response},
    header::CONTENT_TYPE,
    redirect::Policy,
    StatusCode, Url,
};
use serde::{Deserialize, Serialize};

use crate::models_probe::parse_models_response;

const NO_SUCH_PATH: &str = "v1/gwt-asks-for-a-path-that-does-not-exist";
pub(crate) const TIMEOUT: Duration = Duration::from_secs(3);
/// Shorter, so that the end of it is told apart from a slow answer.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
/// More than any list of models needs, so that an answer without an end does
/// not fill the memory.
const MAX_BODY: u64 = 1024 * 1024;

/// Services that bill what is used. Their address is not a local model.
const PAID_SERVICES: &[&str] = &[
    "aliyuncs.com",
    "amazonaws.com",
    "anthropic.com",
    "azure.com",
    "cerebras.ai",
    "cohere.com",
    "deepseek.com",
    "fireworks.ai",
    "googleapis.com",
    "groq.com",
    "minimax.io",
    "mistral.ai",
    "moonshot.ai",
    "moonshot.cn",
    "openai.com",
    "openrouter.ai",
    "perplexity.ai",
    "together.ai",
    "together.xyz",
    "x.ai",
    "z.ai",
];

/// The API formats a tool can need from the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApiFormat {
    ChatCompletions,
    Responses,
    AnthropicMessages,
}

impl ApiFormat {
    pub const ALL: [Self; 3] = [
        Self::ChatCompletions,
        Self::Responses,
        Self::AnthropicMessages,
    ];

    fn path(self) -> &'static str {
        match self {
            Self::ChatCompletions => "v1/chat/completions",
            Self::Responses => "v1/responses",
            Self::AnthropicMessages => "v1/messages",
        }
    }
}

/// Why a look at the server ended without a result. None of them carries what
/// the server said, which can repeat the key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, thiserror::Error)]
#[serde(rename_all = "snake_case")]
pub enum EndpointProblem {
    #[error(
        "Enter an address that starts with http:// or https://, without a user name or a query."
    )]
    Address,
    #[error(
        "This service bills what is used. Add it with its API key instead of as a local model."
    )]
    PaidService,
    #[error("This key has characters a key cannot have.")]
    KeyFormat,
    #[error("Nothing answered at this address.")]
    Unreachable,
    #[error("The server took too long to answer.")]
    TimedOut,
    #[error("The server needs an API key.")]
    KeyNeeded,
    #[error("The server refused this API key.")]
    KeyRefused,
    #[error("The address leads to another one. Enter the address the server itself has.")]
    Redirected,
    #[error("The server answered, but not as one that offers models.")]
    NotModels,
    #[error("The service could not check the key right now. Try again later.")]
    NotNow,
}

/// What a look at the server found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EndpointLook {
    /// `None` for a server that lists no models: the name is typed then.
    pub models: Option<Vec<String>>,
    /// The formats the server speaks for certain.
    pub formats: Vec<ApiFormat>,
    /// The formats it gave no clear answer about.
    pub unclear: Vec<ApiFormat>,
}

/// The address of a model server, without a trailing `/v1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndpointAddress(Url);

impl EndpointAddress {
    /// Reads what the person typed. Both `http://host:1234` and
    /// `http://host:1234/v1` are the same server.
    pub fn parse(text: &str) -> Result<Self, EndpointProblem> {
        let mut url = Url::parse(text.trim()).map_err(|_| EndpointProblem::Address)?;
        let plain = matches!(url.scheme(), "http" | "https")
            && url.host_str().is_some_and(|host| !host.is_empty())
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none();
        if !plain {
            return Err(EndpointProblem::Address);
        }
        let path = url.path().trim_end_matches('/');
        let path = path.strip_suffix("/v1").unwrap_or(path).to_owned();
        url.set_path(&format!("{path}/"));
        Ok(Self(url))
    }

    /// The address without a trailing slash, as tools that add `/v1`
    /// themselves take it.
    pub fn root(&self) -> &str {
        self.0.as_str().trim_end_matches('/')
    }

    /// The address with `/v1`, as OpenAI-compatible clients take it.
    pub fn v1(&self) -> String {
        format!("{}/v1", self.root())
    }

    /// Whether the server is this computer.
    pub fn is_this_computer(&self) -> bool {
        let host = self.0.host_str().unwrap_or_default();
        host == "localhost"
            || host.ends_with(".localhost")
            || host
                .trim_matches(['[', ']'])
                .parse::<IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    }

    /// Whether a key sent there can be read on the way.
    pub fn sends_in_clear(&self) -> bool {
        self.0.scheme() == "http" && !self.is_this_computer()
    }

    /// Whether the address is known to belong to a service that bills.
    pub fn is_paid_service(&self) -> bool {
        self.0.host_str().is_some_and(|host| {
            let host = host.trim_end_matches('.');
            PAID_SERVICES.iter().any(|service| {
                host.strip_suffix(service)
                    .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
            })
        })
    }

    fn join(&self, path: &str) -> Url {
        self.0.join(path).expect("a fixed path joins any address")
    }
}

fn client_for<'a>(
    address: &EndpointAddress,
    key: Option<&'a str>,
) -> Result<(Client, Option<&'a str>), EndpointProblem> {
    if address.is_paid_service() {
        return Err(EndpointProblem::PaidService);
    }
    let key = key.map(str::trim).filter(|key| !key.is_empty());
    if key.is_some_and(|key| !key.bytes().all(|byte| byte.is_ascii_graphic())) {
        return Err(EndpointProblem::KeyFormat);
    }
    let mut client = Client::builder()
        .timeout(TIMEOUT)
        .connect_timeout(CONNECT_TIMEOUT)
        // A redirect would take the key to an address nobody entered.
        .redirect(Policy::none());
    if address.is_this_computer() {
        client = client.no_proxy();
    }
    let client = client.build().map_err(|_| EndpointProblem::Unreachable)?;
    Ok((client, key))
}

fn with_key(request: RequestBuilder, key: Option<&str>) -> RequestBuilder {
    match key {
        Some(key) => request.bearer_auth(key),
        None => request,
    }
}

fn ask_for_models(
    client: &Client,
    address: &EndpointAddress,
    key: Option<&str>,
) -> Result<Option<Vec<String>>, EndpointProblem> {
    let request = client.get(address.join("v1/models"));
    read_models(with_key(request, key).send(), key.is_some())
}

/// Only which models the server offers now, `None` when it lists none. It
/// blocks for up to the time limit of one request.
pub fn listed_models(
    address: &EndpointAddress,
    key: Option<&str>,
) -> Result<Option<Vec<String>>, EndpointProblem> {
    let (client, key) = client_for(address, key)?;
    ask_for_models(&client, address, key)
}

/// Looks at the server. It blocks for up to twice the time limit of one
/// request.
pub fn look_at_endpoint(
    address: &EndpointAddress,
    key: Option<&str>,
) -> Result<EndpointLook, EndpointProblem> {
    let (client, key) = client_for(address, key)?;
    let authorized = |request: RequestBuilder| with_key(request, key);
    let models = ask_for_models(&client, address, key)?;
    let ask = |path: &str| {
        let request = authorized(client.post(address.join(path)))
            .header(CONTENT_TYPE, "application/json")
            // Only the Messages format reads it.
            .header("anthropic-version", "2023-06-01")
            .body("{}");
        speaks(request.send())
    };
    let (refuses_everything, answers) = std::thread::scope(|scope| {
        let ask = &ask;
        let control = scope.spawn(move || ask(NO_SUCH_PATH) == Speaks::Yes);
        let asked = ApiFormat::ALL.map(|format| (format, scope.spawn(move || ask(format.path()))));
        (
            control.join().unwrap_or(true),
            asked.map(|(format, answer)| (format, answer.join().unwrap_or(Speaks::Unclear))),
        )
    });
    let answers = answers.map(|(format, speaks)| {
        let speaks = match speaks {
            Speaks::Yes if refuses_everything => Speaks::Unclear,
            speaks => speaks,
        };
        (format, speaks)
    });
    let of = |wanted: Speaks| {
        answers
            .iter()
            .filter(|(_, speaks)| *speaks == wanted)
            .map(|(format, _)| *format)
            .collect::<Vec<_>>()
    };
    if models.is_none() {
        // Servers may leave the list open and guard the rest, or the other
        // way round: the key is judged by whichever answers.
        if answers
            .iter()
            .any(|(_, speaks)| *speaks == Speaks::NotAllowed)
        {
            return Err(key_problem(key.is_some()));
        }
        if of(Speaks::Yes).is_empty() {
            return Err(EndpointProblem::NotModels);
        }
    }
    let mut unclear = of(Speaks::Unclear);
    unclear.extend(of(Speaks::NotAllowed));
    unclear.sort();
    Ok(EndpointLook {
        models,
        formats: of(Speaks::Yes),
        unclear,
    })
}

/// The models a company lists for `key` at `url`, an address gwt knows. `None`
/// when it answered without a list: the key is not confirmed then, and the
/// name of a model is typed. It blocks for up to the time limit of one
/// request.
pub fn list_company_models(url: &str, key: &str) -> Result<Option<Vec<String>>, EndpointProblem> {
    // Every company's keys look like this, and the key passes through a shell
    // of the tool later.
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.');
    let key = key.trim();
    if key.is_empty() {
        return Err(EndpointProblem::KeyNeeded);
    }
    if !key.bytes().all(plain) {
        return Err(EndpointProblem::KeyFormat);
    }
    let response = Client::builder()
        .timeout(TIMEOUT)
        .redirect(Policy::none())
        .build()
        .map_err(|_| EndpointProblem::Unreachable)?
        .get(url)
        .bearer_auth(key)
        .send()
        .map_err(|error| not_answered(&error))?;
    let status = response.status();
    if status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error() {
        return Err(EndpointProblem::NotNow);
    }
    if status == StatusCode::FORBIDDEN {
        // A key can be limited to other requests than this list.
        return Ok(None);
    }
    if status.is_redirection() || status == StatusCode::UNAUTHORIZED {
        return read_models(Ok(response), true);
    }
    let success = status.is_success();
    let body = read_body(response)?;
    if says_unauthorized(&body) {
        return Err(EndpointProblem::KeyRefused);
    }
    Ok(success.then(|| ids_in(&body)).flatten())
}

/// Some services refuse a key inside an answer that is a success for HTTP.
fn says_unauthorized(body: &str) -> bool {
    let Ok(answer) = serde_json::from_str::<serde_json::Value>(body) else {
        return false;
    };
    let is_401 =
        |value: &serde_json::Value| value.as_u64() == Some(401) || value.as_str() == Some("401");
    answer.get("code").is_some_and(is_401) || answer.pointer("/error/code").is_some_and(is_401)
}

fn key_problem(has_key: bool) -> EndpointProblem {
    if has_key {
        EndpointProblem::KeyRefused
    } else {
        EndpointProblem::KeyNeeded
    }
}

pub(crate) fn not_answered(error: &reqwest::Error) -> EndpointProblem {
    // A computer that is off takes no connection, which can look like one that
    // is slow. Only what took the connection is slow.
    if error.is_timeout() && !error.is_connect() {
        EndpointProblem::TimedOut
    } else {
        EndpointProblem::Unreachable
    }
}

/// The models, `None` when the server answers without a list.
fn read_models(
    answer: reqwest::Result<Response>,
    has_key: bool,
) -> Result<Option<Vec<String>>, EndpointProblem> {
    let response = answer.map_err(|error| not_answered(&error))?;
    let status = response.status();
    if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
        return Err(key_problem(has_key));
    }
    if status.is_redirection() {
        return Err(EndpointProblem::Redirected);
    }
    if !status.is_success() {
        return Ok(None);
    }
    Ok(ids_in(&read_body(response)?))
}

fn read_body(response: Response) -> Result<String, EndpointProblem> {
    let mut body = String::new();
    response
        .take(MAX_BODY)
        .read_to_string(&mut body)
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::TimedOut => EndpointProblem::TimedOut,
            _ => EndpointProblem::NotModels,
        })?;
    Ok(body)
}

fn ids_in(body: &str) -> Option<Vec<String>> {
    parse_models_response(body).ok().map(|models| {
        let mut ids: Vec<String> = Vec::with_capacity(models.len());
        for model in models {
            let id = model.id.trim().to_owned();
            if !id.is_empty() && !ids.contains(&id) {
                ids.push(id);
            }
        }
        ids
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Speaks {
    Yes,
    No,
    NotAllowed,
    Unclear,
}

/// Reads the answer to a request without its required fields. Only a refusal
/// of the request itself shows that the format is spoken: some servers answer
/// an unknown path with success.
fn speaks(answer: reqwest::Result<Response>) -> Speaks {
    match answer.map(|response| response.status()) {
        Ok(StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY) => Speaks::Yes,
        Ok(
            StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED | StatusCode::NOT_IMPLEMENTED,
        ) => Speaks::No,
        Ok(StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) => Speaks::NotAllowed,
        _ => Speaks::Unclear,
    }
}
