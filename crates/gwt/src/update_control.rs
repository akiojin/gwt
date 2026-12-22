//! Explicit CLI updates hand their staged version to the owning GUI.

use serde::{Deserialize, Serialize};

use crate::cli::tray::lock::TrayLockFile;

pub const UPDATE_APPLY_CONTROL_PATH: &str = "/internal/update/apply";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateApplyControlRequest {
    pub version: String,
}

/// A successful response acknowledges dispatch, not completion of the update.
pub fn request_apply(owner: &TrayLockFile, version: &str) -> Result<(), String> {
    let status = crate::local_control::post(
        owner,
        UPDATE_APPLY_CONTROL_PATH,
        &UpdateApplyControlRequest {
            version: version.to_string(),
        },
    )?;
    if status != reqwest::StatusCode::ACCEPTED {
        // A remote body or request error can reflect credentials. Report only
        // the status and let the CLI name the existing recovery actions.
        return Err(format!(
            "the running GUI refused the update request (HTTP {})",
            status.as_u16()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
        time::Duration,
    };

    #[test]
    fn update_control_refuses_remote_urls_redirects_and_incompatible_residents() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut owner = TrayLockFile {
            pid: std::process::id(),
            url: format!("http://{}/", listener.local_addr().unwrap()),
            started_at: gwt_core::timestamp::UtcTimestamp::now(),
            version: "9.122.0".to_string(),
            control_token: Some("private-control-token".to_string()),
        };
        let server = std::thread::spawn(move || {
            for status in [307, 401] {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut reader = BufReader::new(&mut stream);
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    assert!(reader.read_line(&mut line).unwrap() > 0);
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse::<u64>().unwrap();
                    }
                }
                std::io::copy(&mut reader.take(length), &mut std::io::sink()).unwrap();
                let body = "private-control-token";
                write!(stream, "HTTP/1.1 {status} Refused\r\nLocation: http://192.0.2.1/\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
        });
        for status in [307, 401] {
            let error = request_apply(&owner, "99.0.0").unwrap_err();
            assert!(error.contains(&format!("HTTP {status}")), "{error}");
            assert!(!error.contains("private-control-token"));
        }
        server.join().unwrap();
        for url in [
            "http://192.0.2.1/",
            "http://localhost/",
            "https://127.0.0.1/",
            "http://user@127.0.0.1/",
        ] {
            owner.url = url.to_string();
            assert!(request_apply(&owner, "99.0.0")
                .unwrap_err()
                .contains("loopback"));
        }
        owner.url = "http://[::1]:0/".to_string();
        assert!(!request_apply(&owner, "99.0.0")
            .unwrap_err()
            .contains("loopback"));
        owner.control_token = None;
        assert!(request_apply(&owner, "99.0.0")
            .unwrap_err()
            .contains("restart it"));
    }
}
