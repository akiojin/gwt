use serde_json::{json, Value};

use super::*;

fn at(day: u32, minute: u32) -> String {
    format!("2026-12-{day:02}T01:{minute:02}:00Z")
}

fn time(day: u32) -> UtcTimestamp {
    UtcTimestamp::parse_rfc3339(&at(day, 0)).unwrap()
}

/// A question the Project Manager asked on the 20th, recommending "Yes".
fn item(change: Value) -> DecisionItem {
    let mut item = json!({
        "id": "d", "kind": "product", "target": "export", "question": "Export notes?",
        "materials": "They are long.", "options": ["Yes", "No"], "recommendation": "Yes",
        "waiters": [{"role": "pm"}], "status": "open", "created_at": at(20, 0),
    });
    for (key, value) in change.as_object().unwrap() {
        item[key] = value.clone();
    }
    serde_json::from_value(item).unwrap()
}

fn answered(text: &str, by: &str, day: u32, mut change: Value) -> DecisionItem {
    change["status"] = json!("answered");
    change["answer"] = json!({"text": text, "by": by, "answered_at": at(day, 30)});
    item(change)
}

/// AC-001: each thing the user decided otherwise counts once, and only in the
/// days looked at.
#[test]
fn what_the_user_decided_otherwise_is_counted() {
    let [keep, undo] = queue::PM_RATIFICATION_OPTIONS;
    let change = || {
        json!({"kind": "pm_decision", "target": "pm-operation:pr.close",
            "options": [keep, undo], "recommendation": keep})
    };
    let again = json!({"earlier": [{
        "withdrawal": {"gone": "expired", "subject": "Friday", "reason": "late",
            "withdrawn_at": at(20, 0)},
        "reopened_at": at(21, 0),
    }]});
    let items = [
        answered(undo, "user", 21, change()),
        answered(&format!("1. {keep}"), "user", 21, change()),
        answered(undo, "user", 2, change()),
        item(again),
        answered("2. No", "user", 21, json!({})),
        answered("Yes", "user", 21, json!({})),
        // The user's own words are neither the one nor the other.
        answered("Yes, but only the short ones", "user", 21, json!({})),
        // An agent asked and recommended this one.
        answered(
            "No",
            "user",
            21,
            json!({"waiters": [{"role": "session", "session_id": "a"}]}),
        ),
    ];
    assert_eq!(
        overruled(&items, time(17), time(24)),
        Overruled {
            undone: 1,
            kept: 1,
            taken_up_again: 1,
            other_than_recommended: 1,
            recommendations: 2,
        }
    );
}

#[test]
fn a_question_is_needless_only_where_the_user_said_so() {
    let items = [
        answered("Yes", "user", 21, json!({"needless_at": at(21, 40)})),
        answered("No", "user", 21, json!({})),
        // Waits, was asked long ago, is the Project Manager's to close, and
        // is a step gwt asks for.
        item(json!({})),
        answered("Yes", "user", 2, json!({"created_at": at(1, 0)})),
        item(json!({"kind": "technical"})),
        item(json!({"kind": "pm_decision", "target": "feedback:1"})),
    ];
    assert_eq!(
        questions(&items, time(17), time(24)),
        Questions {
            asked: 3,
            answered: 2,
            as_recommended: 1,
            needless: 1,
        }
    );
}

#[test]
fn only_what_waits_for_the_project_manager_is_its_wait() {
    let technical = |created: String| json!({"kind": "technical", "created_at": created});
    let items = [
        answered("Keep", "pm", 21, technical(at(21, 0))),
        answered("Keep", "pm", 21, technical(at(21, 20))),
        answered("Keep", "pm", 21, technical(at(21, 29))),
        answered("Keep", "cli", 21, technical(at(21, 0))),
        item(technical(at(23, 0))),
        answered("Yes", "user", 21, json!({"needs_record": true})),
        item(json!({})),
    ];
    assert_eq!(
        waits(&items, time(17), time(24)),
        Waits {
            answered: Times {
                count: 3,
                median_seconds: Some(600),
                longest_seconds: Some(1800),
            },
            waiting: 1,
            longest_waiting_seconds: Some(86_400),
            not_written_down: 1,
        }
    );
}

#[test]
fn a_reply_is_timed_from_the_first_words_that_waited_for_it() {
    let said = |role, at: String| PmConversationMessage {
        id: at.clone(),
        role,
        text: "words".into(),
        timestamp: Some(at),
        source_key: None,
        author: None,
    };
    use PmConversationRole::{Assistant, User};
    let messages = [
        said(User, at(2, 0)),
        said(Assistant, at(2, 50)),
        said(User, at(21, 0)),
        said(User, at(21, 1)),
        said(Assistant, at(21, 2)),
        said(Assistant, at(21, 9)),
        said(User, at(22, 0)),
        said(Assistant, at(22, 1)),
        // No reply yet.
        said(User, at(23, 0)),
    ];
    assert_eq!(
        replies(&messages, time(17), time(24)),
        Times {
            count: 2,
            median_seconds: Some(120),
            longest_seconds: Some(120),
        }
    );
}

/// AC-002, AC-004: nothing recorded is not zero seconds, what cannot be read
/// says so, and reading changes nothing.
#[test]
fn an_empty_project_has_no_times_and_a_damaged_record_is_named() {
    let temp = tempfile::tempdir().unwrap();
    let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();

    let empty = evaluate(&repo, time(24));
    assert_eq!(empty.since, time(17));
    assert_eq!(empty.unread, Vec::<String>::new());
    assert_eq!(empty.waits.unwrap().answered.median_seconds, None);
    assert_eq!(empty.replies, Some(Times::default()));

    let path = queue::queue_path(&repo);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "{").unwrap();
    let damaged = evaluate(&repo, time(24));
    assert_eq!((damaged.overruled, damaged.questions), (None, None));
    assert_eq!(damaged.unread.len(), 1);
    assert!(damaged.unread[0].starts_with("The questions could not be read"));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "{");
}
