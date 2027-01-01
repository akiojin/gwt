//! The window in which the person at this PC lets a phone in (Issue #6476,
//! FR-018, FR-029).
//!
//! gwt's screen only asks for this window. It belongs to a process of its own
//! that gwt starts, because a native window needs that process's main thread
//! and must not hold up gwt's event loop.

use super::handshake::{PairingDesk, WaitingPhone};
use serde::{Deserialize, Serialize};
use std::{
    io::{Read as _, Write as _},
    process::Stdio,
    time::Duration,
};

/// `gwt <this>` shows the window for the phone described on its input.
pub const WINDOW_ARG: &str = "__phone-window";
const TITLE: &str = "gwt: allow a phone";
const ALLOW: &str = "Allow this phone";
const ALLOWED: &str = "allowed";
const DECLINED: &str = "declined";
const MAX_REQUEST_BYTES: u64 = 4 * 1024;
const LOOK_EVERY: Duration = Duration::from_millis(250);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    name: String,
    check_code: String,
}

fn prompt(request: &Request) -> String {
    let (first, last) = request
        .check_code
        .split_at_checked(3)
        .unwrap_or((&request.check_code, ""));
    format!(
        "Does your phone show this number now?\n\n{first} {last}\n\nPhone: \u{201c}{}\u{201d}\n\nThe phone will see one project\u{2019}s terminals, tasks and talk with the PM. It can type into the terminals, write to the PM and answer every question, also those that let gwt act. If you did not ask for this, choose Cancel.",
        request.name
    )
}

/// The process started by [`ask`]. Call on the main thread, before anything
/// else starts. Returns the exit code.
pub fn run_window() -> i32 {
    let mut input = Vec::new();
    let read = std::io::stdin()
        .take(MAX_REQUEST_BYTES)
        .read_to_end(&mut input);
    let Some(request) = read
        .ok()
        .and_then(|_| serde_json::from_slice::<Request>(&input).ok())
    else {
        eprintln!("no phone was named");
        return 2;
    };
    match crate::provider_reset::native::confirm_in_front(TITLE, ALLOW, &prompt(&request)) {
        Ok(allowed) => {
            println!("{}", if allowed { ALLOWED } else { DECLINED });
            0
        }
        Err(reason) => {
            eprintln!("{reason}");
            1
        }
    }
}

/// Show the window and wait for the person. The window closes when the phone
/// is no longer waiting. Blocking.
pub fn ask(phone: &WaitingPhone, desk: &PairingDesk) -> Result<bool, String> {
    let unavailable = |error: std::io::Error| format!("gwt could not open its window: {error}");
    let program = std::env::current_exe().map_err(unavailable)?;
    let mut window = gwt_core::process::hidden_command(program)
        .arg(WINDOW_ARG)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(unavailable)?;
    let request = serde_json::to_vec(&Request {
        name: phone.name.clone(),
        check_code: phone.check_code.clone(),
    })
    .map_err(|error| error.to_string())?;
    let written = window
        .stdin
        .take()
        .map(|mut input| input.write_all(&request));
    let ended = loop {
        match window.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if matches!(written, Some(Ok(()))) && desk.is_waiting(&phone.request_id) => {
                std::thread::sleep(LOOK_EVERY);
            }
            _ => break None,
        }
    };
    if ended.is_none() {
        let _ = window.kill();
    }
    let output = window.wait_with_output().map_err(unavailable)?;
    if ended.is_none() {
        return Err("the phone is no longer waiting".into());
    }
    match String::from_utf8_lossy(&output.stdout).trim() {
        ALLOWED if output.status.success() => Ok(true),
        DECLINED if output.status.success() => Ok(false),
        _ => {
            let reason = String::from_utf8_lossy(&output.stderr);
            let reason = reason.lines().last().unwrap_or_default().trim();
            Err(if reason.is_empty() {
                "gwt could not open its window".into()
            } else {
                reason.chars().take(200).collect()
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_names_the_phone_and_its_number() {
        let text = prompt(&Request {
            name: "iPhone".into(),
            check_code: "012345".into(),
        });
        assert!(text.contains("012 345") && text.contains("iPhone"));
    }
}
