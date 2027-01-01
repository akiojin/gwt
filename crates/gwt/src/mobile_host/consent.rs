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
const WIDEN_TITLE: &str = "gwt: all projects on a phone";
const WIDEN: &str = "Allow all projects";
const ALLOWED: &str = "allowed";
const DECLINED: &str = "declined";
const MAX_REQUEST_BYTES: u64 = 4 * 1024;
const LOOK_EVERY: Duration = Duration::from_millis(250);

const ALL_PROJECTS: &str = "Every project on this computer, also one you add later. In each, the phone sees the terminals, the tasks and the talk with the PM. It can type into the terminals, write to the PM and answer every question, also those that let gwt act.";

/// What the window asks about one phone.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    /// A new phone.
    LetIn { name: String, check_code: String },
    /// One that is allowed one project, for all of them.
    Widen { name: String },
}

/// A phone that is allowed one project and may get them all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Widen {
    pub device_id: String,
    pub name: String,
}

impl Request {
    /// The title and the button.
    fn labels(&self) -> (&'static str, &'static str) {
        match self {
            Self::LetIn { .. } => (TITLE, ALLOW),
            Self::Widen { .. } => (WIDEN_TITLE, WIDEN),
        }
    }
}

fn prompt(request: &Request) -> String {
    match request {
        Request::LetIn { name, check_code } => {
            let (first, last) = check_code.split_at_checked(3).unwrap_or((check_code, ""));
            format!(
                "Does your phone show this number now?\n\n{first} {last}\n\nPhone: \u{201c}{name}\u{201d}\n\nIt gets: {ALL_PROJECTS}\n\nIf you did not ask for this, choose Cancel."
            )
        }
        Request::Widen { name } => format!(
            "Allow this phone all projects?\n\nPhone: \u{201c}{name}\u{201d}\n\nUntil now it is allowed one project. From now on it gets: {ALL_PROJECTS}\n\nIf you did not ask for this, choose Cancel."
        ),
    }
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
    let (title, action) = request.labels();
    match crate::provider_reset::native::confirm_in_front(title, action, &prompt(&request)) {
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
    let request = Request::LetIn {
        name: phone.name.clone(),
        check_code: phone.check_code.clone(),
    };
    open_window(&request, || desk.is_waiting(&phone.request_id))
}

/// The same for a phone that may get every project. Nobody waits at the phone.
/// Blocking.
pub fn ask_to_widen(phone: &Widen) -> Result<bool, String> {
    let request = Request::Widen {
        name: phone.name.clone(),
    };
    open_window(&request, || true)
}

fn open_window(request: &Request, is_waiting: impl Fn() -> bool) -> Result<bool, String> {
    let unavailable = |error: std::io::Error| format!("gwt could not open its window: {error}");
    let program = std::env::current_exe().map_err(unavailable)?;
    let mut window = gwt_core::process::hidden_command(program)
        .arg(WINDOW_ARG)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(unavailable)?;
    let request = serde_json::to_vec(request).map_err(|error| error.to_string())?;
    let written = window
        .stdin
        .take()
        .map(|mut input| input.write_all(&request));
    let ended = loop {
        match window.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if matches!(written, Some(Ok(()))) && is_waiting() => {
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
        let request = Request::LetIn {
            name: "iPhone".into(),
            check_code: "012345".into(),
        };
        let text = prompt(&request);
        assert!(text.contains("012 345") && text.contains("iPhone"));
        assert!(text.contains("Every project on this computer, also one you add later"));
        assert_eq!(request.labels().1, "Allow this phone");
    }

    /// mobile-remote-access AC-083.
    #[test]
    fn the_window_for_all_projects_says_what_changes() {
        let request = Request::Widen {
            name: "iPhone".into(),
        };
        let text = prompt(&request);
        assert!(text.contains("iPhone") && text.contains("Until now it is allowed one project"));
        assert!(text.contains("Every project on this computer, also one you add later"));
        assert_eq!(request.labels().1, "Allow all projects");
    }
}
