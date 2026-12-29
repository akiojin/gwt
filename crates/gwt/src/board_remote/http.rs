//! Production HTTP client for remote Board providers (SPEC-2963 FR-014).
//!
//! Uses `reqwest::blocking` — the established HTTP client across this codebase
//! (gwt-core update, gwt-github, embedded_server). It runs requests on
//! reqwest's dedicated background runtime thread, so the synchronous
//! [`HttpClient`] / [`FormPoster`] traits are safe to call from both the sync
//! hook/CLI paths and the async GUI handlers.

use std::time::Duration;

use reqwest::blocking::Client;

use super::oauth::FormPoster;
use super::slack::{HttpClient, HttpResponse};

const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

fn request_timeout() -> std::result::Result<Duration, String> {
    let Some(deadline) = gwt_core::operation_deadline::current() else {
        return Ok(DEFAULT_REQUEST_TIMEOUT);
    };
    let remaining = deadline.saturating_duration_since(std::time::Instant::now());
    if remaining.is_zero() {
        return Err("operation deadline expired before remote Board request".to_string());
    }
    Ok(remaining.min(DEFAULT_REQUEST_TIMEOUT))
}

fn request_error(error: reqwest::Error) -> String {
    if error.is_timeout() {
        "remote Board request timed out".to_string()
    } else {
        error.to_string()
    }
}

/// Blocking reqwest-backed implementation of the remote HTTP traits.
pub struct ReqwestHttpClient {
    client: Client,
}

impl ReqwestHttpClient {
    /// Build a client with a sensible request timeout.
    pub fn new() -> Self {
        let client = Client::builder()
            .timeout(DEFAULT_REQUEST_TIMEOUT)
            .build()
            .unwrap_or_else(|_| Client::new());
        Self { client }
    }

    /// Build without allowing reqwest's cold runtime/TLS initialization to
    /// outlive an active hook deadline. Managed hooks are short-lived
    /// processes, so a process-global lazy client cannot make prompt reads
    /// warm across events.
    pub fn new_with_operation_deadline() -> std::result::Result<Self, String> {
        let client = build_client_with_operation_deadline(|| {
            Client::builder()
                .timeout(DEFAULT_REQUEST_TIMEOUT)
                .build()
                .map_err(|error| format!("build remote Board client failed: {error}"))
        })?;
        Ok(Self { client })
    }
}

fn build_client_with_operation_deadline(
    build: impl FnOnce() -> std::result::Result<Client, String> + Send + 'static,
) -> std::result::Result<Client, String> {
    let Some(deadline) = gwt_core::operation_deadline::current() else {
        return build();
    };
    let remaining = deadline.saturating_duration_since(std::time::Instant::now());
    if remaining.is_zero() {
        return Err("operation deadline expired before remote Board client build".to_string());
    }
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    gwt_core::named_thread::spawn("gwt-http-client", move || {
        let _ = sender.send(build());
    });
    match receiver.recv_timeout(remaining) {
        Ok(result) => result,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            Err("operation deadline expired during remote Board client build".to_string())
        }
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            Err("remote Board client build worker disconnected".to_string())
        }
    }
}

impl Default for ReqwestHttpClient {
    fn default() -> Self {
        Self::new()
    }
}

fn retry_after_seconds(response: &reqwest::blocking::Response) -> Option<u64> {
    response
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|raw| raw.trim().parse().ok())
}

impl HttpClient for ReqwestHttpClient {
    fn get(
        &self,
        url: &str,
        bearer: &str,
        query: &[(&str, &str)],
    ) -> std::result::Result<HttpResponse, String> {
        let timeout = request_timeout()?;
        let response = self
            .client
            .get(url)
            .bearer_auth(bearer)
            .query(query)
            .timeout(timeout)
            .send()
            .map_err(request_error)?;
        let status = response.status().as_u16();
        let retry_after = retry_after_seconds(&response);
        let body = response.text().map_err(request_error)?;
        Ok(HttpResponse {
            status,
            body,
            retry_after,
        })
    }

    fn post_form(
        &self,
        url: &str,
        bearer: &str,
        params: &[(&str, &str)],
    ) -> std::result::Result<HttpResponse, String> {
        let timeout = request_timeout()?;
        let response = self
            .client
            .post(url)
            .bearer_auth(bearer)
            .form(params)
            .timeout(timeout)
            .send()
            .map_err(request_error)?;
        let status = response.status().as_u16();
        let retry_after = retry_after_seconds(&response);
        let body = response.text().map_err(request_error)?;
        Ok(HttpResponse {
            status,
            body,
            retry_after,
        })
    }

    fn post_json(
        &self,
        url: &str,
        bearer: &str,
        body: &str,
    ) -> std::result::Result<HttpResponse, String> {
        let timeout = request_timeout()?;
        let response = self
            .client
            .post(url)
            .bearer_auth(bearer)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body.to_string())
            .timeout(timeout)
            .send()
            .map_err(request_error)?;
        let status = response.status().as_u16();
        let retry_after = retry_after_seconds(&response);
        let body = response.text().map_err(request_error)?;
        Ok(HttpResponse {
            status,
            body,
            retry_after,
        })
    }

    fn patch_json(
        &self,
        url: &str,
        bearer: &str,
        body: &str,
    ) -> std::result::Result<HttpResponse, String> {
        let timeout = request_timeout()?;
        let response = self
            .client
            .patch(url)
            .bearer_auth(bearer)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body.to_string())
            .timeout(timeout)
            .send()
            .map_err(request_error)?;
        let status = response.status().as_u16();
        let retry_after = retry_after_seconds(&response);
        let body = response.text().map_err(request_error)?;
        Ok(HttpResponse {
            status,
            body,
            retry_after,
        })
    }
}

impl FormPoster for ReqwestHttpClient {
    fn post_form(&self, url: &str, params: &[(&str, &str)]) -> std::result::Result<String, String> {
        let timeout = request_timeout()?;
        let response = self
            .client
            .post(url)
            .form(params)
            .timeout(timeout)
            .send()
            .map_err(request_error)?;
        response.text().map_err(request_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    /// One-shot loopback HTTP server: serves `responses` in order, one per
    /// accepted connection, then the thread exits. Parallel-safe (binds an
    /// ephemeral port; no shared state, no env).
    struct TestServer {
        base: String,
        handle: Option<thread::JoinHandle<()>>,
    }

    impl TestServer {
        fn start(responses: Vec<String>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let handle = thread::spawn(move || {
                for body in responses {
                    let Ok((mut stream, _)) = listener.accept() else {
                        return;
                    };
                    // Small requests fit a single read; we only need to drain
                    // enough that the client's write completes before we reply.
                    let mut buf = [0u8; 4096];
                    let _ = stream.read(&mut buf);
                    let _ = stream.write_all(body.as_bytes());
                    let _ = stream.flush();
                }
            });
            Self {
                base: format!("http://127.0.0.1:{port}"),
                handle: Some(handle),
            }
        }

        fn join(mut self) {
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }

        /// Accept one request and hold the reply until `release` fires. The
        /// reply is only written after [`STALLED_PEER_GUARD`] when nobody
        /// releases it, so a client that ignores its deadline receives it and
        /// the test fails on the outcome instead of hanging.
        fn start_held(response: String, release: std::sync::mpsc::Receiver<()>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let handle = thread::spawn(move || {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                // test-hygiene: allow-wall-clock-deadline Hang guard; the test releases the peer as soon as the client has returned.
                if release.recv_timeout(STALLED_PEER_GUARD).is_ok() {
                    return;
                }
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.flush();
            });
            Self {
                base: format!("http://127.0.0.1:{port}"),
                handle: Some(handle),
            }
        }
    }

    fn http_response(headers: &[&str], body: &str) -> String {
        let mut out = String::from("HTTP/1.1 200 OK\r\n");
        for header in headers {
            out.push_str(header);
            out.push_str("\r\n");
        }
        out.push_str(&format!("Content-Length: {}\r\n", body.len()));
        out.push_str("Connection: close\r\n\r\n");
        out.push_str(body);
        out
    }

    /// A port that is guaranteed closed: bind then immediately drop the
    /// listener so a connect attempt is refused (covers the send-error paths).
    fn closed_port() -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    }

    #[test]
    fn reqwest_client_exercises_all_verbs() {
        let server = TestServer::start(vec![
            http_response(&["Retry-After: 30"], "GET_OK"),
            http_response(&[], "FORM_OK"),
            http_response(&[], "JSON_OK"),
            http_response(&[], "POSTER_OK"),
        ]);
        let base = server.base.clone();
        // Default::default() path.
        let client = ReqwestHttpClient::default();

        let get = HttpClient::get(&client, &base, "tok", &[("a", "b")]).unwrap();
        assert_eq!(get.status, 200);
        assert_eq!(get.body, "GET_OK");
        assert_eq!(get.retry_after, Some(30));

        let form = HttpClient::post_form(&client, &base, "tok", &[("k", "v")]).unwrap();
        assert_eq!(form.body, "FORM_OK");
        assert_eq!(form.retry_after, None);

        let json = client.post_json(&base, "tok", "{\"x\":1}").unwrap();
        assert_eq!(json.body, "JSON_OK");

        let poster = FormPoster::post_form(&client, &base, &[("k", "v")]).unwrap();
        assert_eq!(poster, "POSTER_OK");

        server.join();
    }

    #[test]
    fn send_failures_surface_as_errors() {
        let client = ReqwestHttpClient::new();
        let dead = format!("http://127.0.0.1:{}/x", closed_port());
        assert!(HttpClient::get(&client, &dead, "t", &[]).is_err());
        assert!(HttpClient::post_form(&client, &dead, "t", &[("k", "v")]).is_err());
        assert!(client.post_json(&dead, "t", "{}").is_err());
        assert!(FormPoster::post_form(&client, &dead, &[("k", "v")]).is_err());
    }

    /// How long a stalled test peer stays stalled when nobody releases it.
    /// Shorter than `DEFAULT_REQUEST_TIMEOUT`, so a caller that ignores the
    /// scoped deadline observes the peer's late answer rather than its own
    /// default timeout, and the tests below tell the two apart by outcome.
    const STALLED_PEER_GUARD: Duration = Duration::from_secs(10);

    #[test]
    fn scoped_operation_deadline_bounds_remote_board_requests() {
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let server = TestServer::start_held(http_response(&[], "TOO_LATE"), release_rx);
        let client = ReqwestHttpClient::new();
        // test-hygiene: allow-short-duration Scoped deadline the request waits out against a peer held until release; a late start only shortens the wait.
        let hook_budget = Duration::from_millis(40);
        let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
            // test-hygiene: allow-wall-clock-deadline The scoped deadline is the contract under test.
            std::time::Instant::now() + hook_budget,
        );

        // The peer answers only once released below, so an error here means
        // the request stopped at the scoped deadline while the peer was still
        // silent. Without the clamp the peer's guard elapses first and the
        // late 200 arrives as `Ok`.
        let error = match HttpClient::get(&client, &server.base, "tok", &[]) {
            Ok(_) => panic!("remote Board request must honor the scoped deadline"),
            Err(error) => error,
        };

        assert!(
            error.contains("timed out") || error.contains("deadline"),
            "{error}"
        );
        release_tx.send(()).expect("release the held peer");
        server.join();
    }

    #[test]
    fn scoped_operation_deadline_bounds_cold_remote_client_construction() {
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        // test-hygiene: allow-short-duration Scoped deadline the build waits out against a builder held until release; a late start only shortens the wait.
        let hook_budget = Duration::from_millis(30);
        let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
            // test-hygiene: allow-wall-clock-deadline The scoped deadline is the contract under test.
            std::time::Instant::now() + hook_budget,
        );

        // The builder returns only once released below. A deadline error
        // therefore proves the call came back while the builder was still
        // running; an inline build would surface "late builder" instead.
        let error = build_client_with_operation_deadline(move || {
            // test-hygiene: allow-wall-clock-deadline Hang guard; the test releases the builder as soon as the call has returned.
            let _ = release_rx.recv_timeout(STALLED_PEER_GUARD);
            Err("late builder".to_string())
        })
        .expect_err("cold client construction must stop at the hook deadline");

        assert!(error.contains("deadline"), "{error}");
        drop(release_tx);
    }
}
