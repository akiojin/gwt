//! Whether a service takes an API key (the runtime-environment-model
//! specification, FR-036). Only the list of models is read, which costs
//! nothing.

use reqwest::{blocking::Client, redirect::Policy, StatusCode};

use crate::model_endpoint::{not_answered, EndpointProblem, TIMEOUT};

/// A service that bills what a key uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyService {
    Anthropic,
    OpenAi,
}

impl KeyService {
    pub fn name(self) -> &'static str {
        match self {
            Self::Anthropic => "Anthropic",
            Self::OpenAi => "OpenAI",
        }
    }

    fn root(self) -> &'static str {
        match self {
            Self::Anthropic => "https://api.anthropic.com",
            Self::OpenAi => "https://api.openai.com",
        }
    }
}

/// Asks the service about `key`. It blocks for up to the time limit of one
/// request.
pub fn check_api_key(service: KeyService, key: &str) -> Result<(), EndpointProblem> {
    check_at(service.root(), service, key)
}

fn check_at(root: &str, service: KeyService, key: &str) -> Result<(), EndpointProblem> {
    // Every service's keys look like this, and the key passes through a shell
    // of the tool later.
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.');
    if key.is_empty() || !key.bytes().all(plain) {
        return Err(EndpointProblem::KeyFormat);
    }
    let request = Client::builder()
        .timeout(TIMEOUT)
        // A redirect would take the key to an address nobody entered.
        .redirect(Policy::none())
        .build()
        .map_err(|_| EndpointProblem::Unreachable)?
        .get(format!("{root}/v1/models"));
    let request = match service {
        KeyService::Anthropic => request
            .header("x-api-key", key)
            .header("anthropic-version", "2023-06-01"),
        KeyService::OpenAi => request.bearer_auth(key),
    };
    let status = request
        .send()
        .map_err(|error| not_answered(&error))?
        .status();
    match status {
        // A key can be limited to other requests than this list.
        status if status.is_success() || status == StatusCode::FORBIDDEN => Ok(()),
        StatusCode::UNAUTHORIZED => Err(EndpointProblem::KeyRefused),
        _ => Err(EndpointProblem::NotNow),
    }
}

#[cfg(test)]
mod tests {
    use std::{
        io::{Read, Write},
        net::TcpListener,
    };

    use super::*;

    /// Answers one request with `status` and returns what was asked.
    fn answered(
        status: &str,
        service: KeyService,
        key: &str,
    ) -> (Result<(), EndpointProblem>, String) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let root = format!("http://{}", listener.local_addr().unwrap());
        let answer = format!("HTTP/1.1 {status}\r\ncontent-length: 0\r\nlocation: {root}/elsewhere\r\nconnection: close\r\n\r\n");
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut asked = Vec::new();
            let mut part = [0; 1024];
            while !asked.ends_with(b"\r\n\r\n") {
                let read = stream.read(&mut part).unwrap();
                assert_ne!(read, 0);
                asked.extend_from_slice(&part[..read]);
            }
            stream.write_all(answer.as_bytes()).unwrap();
            String::from_utf8(asked).unwrap().to_ascii_lowercase()
        });
        let result = check_at(&root, service, key);
        (result, server.join().unwrap())
    }

    #[test]
    fn each_service_gets_its_key_the_way_it_documents_and_only_lists_models() {
        for (service, header) in [
            (KeyService::Anthropic, "x-api-key: sk-key_1"),
            (KeyService::OpenAi, "authorization: bearer sk-key_1"),
        ] {
            let (result, asked) = answered("200 OK", service, "sk-key_1");
            assert_eq!(result, Ok(()));
            assert!(asked.starts_with("get /v1/models http/1.1"), "{asked}");
            assert!(asked.contains(header), "{asked}");
        }
    }

    #[test]
    fn what_went_wrong_is_told_apart() {
        for (status, expected) in [
            ("401 Unauthorized", Err(EndpointProblem::KeyRefused)),
            ("403 Forbidden", Ok(())),
            ("302 Found", Err(EndpointProblem::NotNow)),
            ("429 Too Many Requests", Err(EndpointProblem::NotNow)),
            ("529 Overloaded", Err(EndpointProblem::NotNow)),
        ] {
            assert_eq!(answered(status, KeyService::OpenAi, "sk-key").0, expected);
        }
        for key in ["", "sk key", "sk-key;rm", "sk-$(id)", "sk-\u{e9}"] {
            assert_eq!(
                check_api_key(KeyService::Anthropic, key),
                Err(EndpointProblem::KeyFormat)
            );
        }
        let closed = TcpListener::bind("127.0.0.1:0").unwrap().local_addr();
        let root = format!("http://{}", closed.unwrap());
        assert_eq!(
            check_at(&root, KeyService::OpenAi, "sk-key"),
            Err(EndpointProblem::Unreachable)
        );
    }
}
