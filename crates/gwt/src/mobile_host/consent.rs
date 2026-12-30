//! The window in which the person at this PC lets a phone in (Issue #6476,
//! FR-018, FR-029).
//!
//! gwt's screen only asks for this window. It belongs to a process of its own
//! that gwt starts, because a native window needs that process's main thread
//! and must not hold up gwt's event loop.

use super::{
    handshake::{PairingDesk, WaitingPhone},
    person::Offer,
};
use serde::{Deserialize, Serialize};
use std::{
    io::{Read as _, Write as _},
    process::Stdio,
    sync::{Mutex, TryLockError},
    time::Duration,
};

/// `gwt <this>` shows the window for the phone described on its input.
pub const WINDOW_ARG: &str = "__phone-window";
const TITLE: &str = "gwt: allow a phone";
const ALLOW: &str = "Allow this phone";
const PASSKEY_TITLE: &str = "gwt: allow answers from a phone";
const ALLOW_PASSKEY: &str = "Allow";
const ALLOWED: &str = "allowed";
const DECLINED: &str = "declined";
const MAX_REQUEST_BYTES: u64 = 4 * 1024;
const LOOK_EVERY: Duration = Duration::from_millis(250);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    name: String,
    check_code: String,
    /// A phone that is allowed already offers a passkey to answer with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    passkey: Option<PasskeyRequest>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PasskeyRequest {
    /// The phone has one already, which this takes the place of.
    replaces: bool,
}

fn prompt(request: &Request) -> String {
    let (first, last) = request
        .check_code
        .split_at_checked(3)
        .unwrap_or((&request.check_code, ""));
    if let Some(PasskeyRequest { replaces }) = &request.passkey {
        let place = if *replaces {
            " This takes the place of the one that the phone uses now."
        } else {
            ""
        };
        return format!(
            "Does your phone show this number now?\n\n{first} {last}\n\nPhone: \u{201c}{}\u{201d}\n\nThis phone will answer questions that let the PM act or publish, each time after Face ID or what it has in its place.{place} If you did not ask for this, choose Cancel.",
            request.name
        );
    }
    format!(
        "Does your phone show this number now?\n\n{first} {last}\n\nPhone: \u{201c}{}\u{201d}\n\nThe phone will see one project\u{2019}s terminals, tasks and talk with the PM. It can type into the terminals, write to the PM and answer questions. If you did not ask for this, choose Cancel.",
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
    let (title, allow) = match request.passkey {
        Some(_) => (PASSKEY_TITLE, ALLOW_PASSKEY),
        None => (TITLE, ALLOW),
    };
    match crate::provider_reset::native::confirm_in_front(title, allow, &prompt(&request)) {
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

/// Ask about the phone that waits to be paired. Blocking.
pub fn ask(phone: &WaitingPhone, desk: &PairingDesk) -> Result<bool, String> {
    let request = Request {
        name: phone.name.clone(),
        check_code: phone.check_code.clone(),
        passkey: None,
    };
    show(&request, || desk.is_waiting(&phone.request_id))
}

/// Ask about the passkey that an allowed phone offers. Blocking.
pub fn ask_about_passkey(offer: &Offer, waits: impl Fn() -> bool) -> Result<bool, String> {
    let request = Request {
        name: offer.name.clone(),
        check_code: offer.check_code.clone(),
        passkey: Some(PasskeyRequest {
            replaces: offer.replaces,
        }),
    };
    show(&request, waits)
}

/// The person answers one window at a time, so that none is taken for another.
static OPEN: Mutex<()> = Mutex::new(());

/// Show the window and wait for the person. The window closes when the phone
/// is no longer waiting.
fn show(request: &Request, waits: impl Fn() -> bool) -> Result<bool, String> {
    let _only = match OPEN.try_lock() {
        Ok(only) => only,
        Err(TryLockError::Poisoned(only)) => only.into_inner(),
        Err(TryLockError::WouldBlock) => {
            return Err("Another window of gwt asks about a phone. Answer that one first.".into());
        }
    };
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
            Ok(None) if matches!(written, Some(Ok(()))) && waits() => {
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
            passkey: None,
        });
        assert!(text.contains("012 345") && text.contains("iPhone"));

        let text = |replaces| {
            prompt(&Request {
                name: "iPhone".into(),
                check_code: "012345".into(),
                passkey: Some(PasskeyRequest { replaces }),
            })
        };
        assert!(text(false).contains("012 345") && text(false).contains("publish"));
        assert!(!text(false).contains("takes the place"));
        assert!(text(true).contains("takes the place"));
    }
}
