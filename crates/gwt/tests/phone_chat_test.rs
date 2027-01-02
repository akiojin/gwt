//! What this computer sends a phone of the talk with a PM. The phone's own tests
//! draw the same file (`web-mobile/__tests__/from-the-computer.json`), so neither
//! side can change a name or a shape without the other: a page that is tested on
//! what somebody wrote by hand draws well what the computer never sends.
//!
//! `GWT_WRITE_PHONE_CHAT=1` writes the file anew.

use std::path::Path;

use gwt::{
    mobile_project::MobileProjectView,
    pm_conversation::{
        HomeConversationPage, PmConversationAvailability, PmConversationMessage,
        PmConversationRole, PmConversationSnapshot,
    },
    pm_words::{SentState, SentWords},
    HomeProjectConversationView,
};
use gwt_core::repo_hash::ProjectKey;

const PROJECT: &str = "0123456789abcdef";
/// Everything an answer of a PM is made of.
const ANSWER: &str = "It is **ready** to look at: [the page](https://example.com/settings).\n\n- the first part\n- the second part\n\n1. Open it\n2. Try `Save`\n\n| Task | State | What is left |\n| --- | --- | --- |\n| #2 | merged | nothing |\n| #3 | in review | a word about the long explanation in the last column |\n\n```sh\nnpm test -- --watch=false --reporter=a-name-that-is-longer-than-a-phone-is-wide\n```";
const LONG: &str = "Line 1 of a long text.\nLine 2 of a long text.\n\nLine 4, after an empty one.";

fn said(id: &str, role: PmConversationRole, text: &str, minute: u32) -> PmConversationMessage {
    PmConversationMessage {
        id: id.into(),
        role,
        text: text.into(),
        timestamp: Some(format!("2026-12-26T09:{minute:02}:00Z")),
        source_key: None,
        author: None,
    }
}

fn sent(id: &str, text: &str, state: SentState, why: Option<&str>) -> SentWords {
    SentWords {
        id: id.into(),
        text: text.into(),
        at: "2026-12-26T09:10:00Z".into(),
        state,
        why: why.map(str::to_owned),
    }
}

fn view(
    messages: Vec<PmConversationMessage>,
    sent: Vec<SentWords>,
    working: bool,
) -> MobileProjectView {
    let mut view = HomeProjectConversationView::from_queue(
        PROJECT.into(),
        "example".into(),
        true,
        Ok(Default::default()),
    );
    view.run = "this-run".into();
    view.pm_window_id = Some("w1".into());
    view.pm_working = working;
    view.sent = sent;
    view.names = [("m4".to_owned(), "n2".to_owned())].into();
    view.conversation = Some(HomeConversationPage {
        latest: PmConversationSnapshot {
            conversation_id: Some("c1".into()),
            availability: PmConversationAvailability::Ready,
            messages,
            detail: None,
        },
        older_messages: Vec::new(),
        has_older: false,
        work: Vec::new(),
        asking: None,
    });
    MobileProjectView::new(&ProjectKey::parse(PROJECT).unwrap(), &view, &[]).unwrap()
}

/// mobile-remote-access, pm-conversation-home FR-072: a text on its way, one that
/// did not go, and the same talk once the PM has read and answered it.
#[test]
fn the_phone_draws_what_this_computer_sends() {
    use PmConversationRole::{Assistant, User};
    let before = vec![
        said("m1", User, LONG, 1),
        said("m2", Assistant, "All is well.", 2),
    ];
    let mut after = before.clone();
    after.extend([
        said("m4", User, "Go on", 11),
        said("m5", Assistant, ANSWER, 12),
    ]);
    let waiting = vec![
        sent("n1", "Look around", SentState::Arrived, None),
        sent(
            "n2",
            "Go on",
            SentState::Refused,
            Some("The PM is not running."),
        ),
        sent("n3", "And this", SentState::Sending, None),
    ];
    let sends = serde_json::json!({
        "on the way": view(before, waiting, true),
        "answered": view(after, Vec::new(), false),
    });
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("web-mobile/__tests__/from-the-computer.json");
    if std::env::var_os("GWT_WRITE_PHONE_CHAT").is_some() {
        std::fs::write(&path, serde_json::to_string_pretty(&sends).unwrap() + "\n").unwrap();
    }
    let kept: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(kept, sends, "the phone's tests draw something else");
}
