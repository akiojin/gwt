//! Which fixed texts the Project Manager's conversation holds already
//! (common-pm-per-terminal FR-036).
//!
//! Everything a hook says stays in the conversation and is read again with
//! every request. The same rules on every round fill it, and Codex keeps them
//! beside the person's own words when it compacts. So a fixed text is given in
//! full once, and then only named.

use std::{collections::BTreeMap, io, path::PathBuf};

use serde::{Deserialize, Serialize};

/// Not every tool says that it shortened a conversation, so a text is given in
/// full again after it was only named this often.
const NAMED_AT_MOST: u32 = 9;

pub(super) const RESIDENT_LOOP: &str = "resident-loop";
pub(super) const REMINDER: &str = "reminder";
const RUNNING_GWT: &str = "running-gwt";

#[derive(Debug, Default, Serialize, Deserialize)]
struct Told {
    #[serde(default)]
    texts: BTreeMap<String, Given>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Given {
    digest: String,
    named: u32,
}

fn path(session: &str) -> io::Result<PathBuf> {
    gwt_agent::validate_session_id_path_component(session).map_err(io::Error::other)?;
    Ok(gwt_core::paths::gwt_sessions_dir()
        .join("handovers")
        .join(format!("{session}.told.json")))
}

/// What cannot be read counts as not told.
fn read(session: &str) -> Told {
    path(session)
        .and_then(std::fs::read)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Whether the conversation of `session` holds exactly this text, so that
/// naming it is enough.
pub(super) fn holds(session: Option<&str>, name: &str, text: &str) -> bool {
    session.is_some_and(|session| {
        read(session)
            .texts
            .get(name)
            .is_some_and(|given| given.named < NAMED_AT_MOST && given.digest == digest(text))
    })
}

/// Keep that `text` was just given, in full or by name.
pub(super) fn gave(session: Option<&str>, name: &str, text: &str, in_full: bool) {
    let Some(session) = session else { return };
    let mut told = read(session);
    let named = match told.texts.get(name) {
        Some(given) if !in_full => given.named.saturating_add(1),
        _ => 0,
    };
    told.texts.insert(
        name.to_owned(),
        Given {
            digest: digest(text),
            named,
        },
    );
    let written = path(session).and_then(|path| {
        std::fs::create_dir_all(path.parent().expect("the handover folder"))?;
        gwt_core::atomic_file::write_atomic(&path, &serde_json::to_vec(&told)?)
    });
    if let Err(error) = written {
        // The next round gives it in full again.
        tracing::warn!(%error, "a text given to the PM was not recorded");
    }
}

/// Which gwt runs now, once per conversation and again after an update. The
/// conversation goes on through the update, and what it says of the older
/// version reads like the present (common-pm-per-terminal FR-037).
pub(super) fn running_gwt(session: Option<&str>, version: &str) -> Option<String> {
    let text = format!(
        "gwt {version} is running now. An earlier version in this conversation is out of date, \
         and so is what was read before the update: agents and screens start again with it. Read \
         again before you answer about them."
    );
    if holds(session, RUNNING_GWT, &text) {
        return None;
    }
    gave(session, RUNNING_GWT, &text, true);
    Some(text)
}

/// A conversation that starts, is opened again or was shortened may hold none.
pub(super) fn forget(session: Option<&str>) {
    let Some(path) = session.and_then(|session| path(session).ok()) else {
        return;
    };
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            tracing::warn!(%error, "what the PM was told could not be cleared");
        }
        _ => {}
    }
}

fn digest(text: &str) -> String {
    gwt_core::pm_authorization::digest(text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_is_named_until_it_changes_the_conversation_restarts_or_ten_rounds_passed() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let pm = Some("pm-session");
        assert!(!holds(pm, REMINDER, "rules"));
        gave(pm, REMINDER, "rules", true);
        assert!(holds(pm, REMINDER, "rules"));
        assert!(!holds(pm, REMINDER, "other rules"));
        assert!(!holds(pm, RESIDENT_LOOP, "rules"));
        assert!(!holds(Some("another"), REMINDER, "rules"));
        assert!(!holds(None, REMINDER, "rules"));
        for _ in 0..NAMED_AT_MOST {
            assert!(holds(pm, REMINDER, "rules"));
            gave(pm, REMINDER, "rules", false);
        }
        assert!(!holds(pm, REMINDER, "rules"));
        gave(pm, REMINDER, "rules", true);
        assert!(holds(pm, REMINDER, "rules"));
        forget(pm);
        assert!(!holds(pm, REMINDER, "rules"));
    }

    #[test]
    fn the_running_gwt_is_told_once_and_again_after_an_update() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let pm = Some("pm-session");
        let told = running_gwt(pm, "9.188.0-rc.18").unwrap();
        assert!(told.contains("gwt 9.188.0-rc.18 is running now"));
        assert_eq!(running_gwt(pm, "9.188.0-rc.18"), None);
        let told = running_gwt(pm, "9.188.0-rc.27").unwrap();
        assert!(told.contains("gwt 9.188.0-rc.27 is running now"));
        assert_eq!(running_gwt(pm, "9.188.0-rc.27"), None);
        forget(pm);
        assert!(running_gwt(pm, "9.188.0-rc.27").is_some());
    }
}
