use super::*;
use crate::decision_queue::{AnsweredBy, GonePremise};

struct Fixture {
    _home: tempfile::TempDir,
    _guard: crate::test_support::ScopedGwtHome,
    repo: PathBuf,
}

fn fixture() -> Fixture {
    let home = tempfile::tempdir().unwrap();
    let guard = crate::test_support::ScopedGwtHome::set(home.path());
    let repo = home.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    Fixture {
        _home: home,
        _guard: guard,
        repo,
    }
}

fn evidence(text: &str) -> Evidence {
    Evidence {
        label: "Report".into(),
        at: None,
        text: text.into(),
    }
}

fn audit(id: &str) -> Audit {
    let now = UtcTimestamp::now();
    Audit {
        id: id.into(),
        at: now,
        why: Why::Release {
            version: "v1.2.0".into(),
        },
        tool: "codex".into(),
        model: None,
        same_tool: false,
        from: now,
        until: now,
        records: 4,
        left: 0,
        dropped: 0,
        input_tokens: Some(10),
        output_tokens: None,
        findings: vec![Finding {
            id: format!("{id}-1"),
            kind: FindingKind::SaidDoneButIsNot,
            about: evidence("The export is done."),
            evidence: vec![evidence("Issue #7 is open.")],
            what: "It said the export was done.".into(),
            should: "Say that it waits for its review.".into(),
        }],
    }
}

/// AC-009: a finding the PM accepts asks nobody; one it disputes asks the
/// user, and the PM cannot take that question back.
#[test]
fn only_a_disputed_finding_becomes_a_question_and_only_the_user_ends_it() {
    let Fixture { repo, .. } = &fixture();
    save(repo, audit("a")).unwrap();
    save(repo, audit("b")).unwrap();
    let record = load(repo).unwrap();
    assert_eq!(
        record.audits,
        [record.audits[0].clone(), record.audits[1].clone()]
    );
    assert_eq!(unanswered(&record).len(), 2);
    let state_of = |finding: &str| state(&load(repo).unwrap(), repo, finding).unwrap();
    assert_eq!(state_of("a-1"), FindingState::WaitsForPm);

    reply(repo, "a-1", ReplyOutcome::Fixed, "I said so in the Issue.").unwrap();
    assert_eq!(state_of("a-1"), FindingState::Fixed);
    assert_eq!(queue::snapshot(repo).unwrap().waiting_count, 0);
    for (finding, text) in [("a-1", "Again."), ("b-1", " "), ("c-1", "Who?")] {
        assert!(reply(repo, finding, ReplyOutcome::Fixed, text).is_err());
    }

    reply(
        repo,
        "b-1",
        ReplyOutcome::Disputed,
        "It was merged at noon.",
    )
    .unwrap();
    assert_eq!(state_of("b-1"), FindingState::WaitsForUser);
    let asked = queue::snapshot(repo).unwrap().items.remove(0);
    for part in [
        "It said the export was done.",
        "Issue #7 is open.",
        "It was merged at noon.",
    ] {
        assert!(asked.materials.contains(part), "{}", asked.materials);
    }
    let taken_back = queue::withdraw(
        repo,
        &asked.id,
        GonePremise::Expired,
        "today",
        "It is over.",
        AnsweredBy::Pm,
    );
    assert!(taken_back
        .unwrap_err()
        .to_string()
        .contains("waits for the user"));
    queue::answer(repo, &asked.id, "1. The finding is right", AnsweredBy::User).unwrap();
    assert_eq!(state_of("b-1"), FindingState::FindingIsRight);
    let answered = queue::list(repo, None, true).unwrap().remove(0);
    assert!(!answered.waits_for_record() && !answered.asks_the_user_about_the_work());
    assert!(unanswered(&load(repo).unwrap()).is_empty());
}

/// AC-010: whatever was changed or taken out later stays visible, also after
/// gwt goes on writing.
#[test]
fn a_record_changed_outside_gwt_says_so_from_then_on() {
    type Change = fn(&Path);
    let changes: [(&str, Change); 5] = [
        ("a word in the middle", |directory| {
            let path = directory.join(RECORD_FILE);
            let text = fs::read_to_string(&path).unwrap();
            fs::write(&path, text.replacen("The export is done.", "It is not.", 1)).unwrap();
        }),
        ("the last line", |directory| {
            let path = directory.join(RECORD_FILE);
            let text = fs::read_to_string(&path).unwrap();
            let kept: Vec<_> = text.lines().take(2).collect();
            fs::write(&path, kept.join("\n") + "\n").unwrap();
        }),
        ("a word in the last line", |directory| {
            let path = directory.join(RECORD_FILE);
            let text = fs::read_to_string(&path).unwrap();
            let at = text.rfind("the export was done").unwrap();
            fs::write(&path, format!("{}THE{}", &text[..at], &text[at + 3..])).unwrap();
        }),
        ("the whole record", |directory| {
            fs::remove_file(directory.join(RECORD_FILE)).unwrap();
        }),
        ("the head", |directory| {
            fs::remove_file(directory.join(HEAD_FILE)).unwrap();
        }),
    ];
    for (what, change) in changes {
        let Fixture { repo, .. } = &fixture();
        for id in ["a", "b", "c"] {
            save(repo, audit(id)).unwrap();
        }
        assert!(!load(repo).unwrap().changed_outside);
        change(&directory(repo));
        assert!(load(repo).unwrap().changed_outside, "{what}");
        for id in ["d", "e", "f"] {
            save(repo, audit(id)).unwrap();
            assert!(load(repo).unwrap().changed_outside, "{what}, after {id}");
        }
    }
}

/// gwt can be ended between a line and the head, or inside a line. Neither is
/// somebody else's change.
#[test]
fn a_write_that_was_cut_short_is_no_change() {
    let Fixture { repo, .. } = &fixture();
    save(repo, audit("a")).unwrap();
    save(repo, audit("b")).unwrap();
    let directory = directory(repo);
    let head = fs::read(directory.join(HEAD_FILE)).unwrap();
    save(repo, audit("c")).unwrap();
    fs::write(directory.join(HEAD_FILE), head).unwrap();
    assert!(!load(repo).unwrap().changed_outside);

    let path = directory.join(RECORD_FILE);
    let text = fs::read_to_string(&path).unwrap();
    fs::write(&path, format!("{text}{{\"after\":\"")).unwrap();
    let read = load(repo).unwrap();
    assert!(!read.changed_outside);
    assert_eq!(read.audits.len(), 3);
    save(repo, audit("d")).unwrap();
    let read = load(repo).unwrap();
    assert!(!read.changed_outside);
    assert_eq!(read.audits.len(), 4);
}
