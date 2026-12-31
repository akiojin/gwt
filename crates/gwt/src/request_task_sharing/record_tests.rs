use gwt_core::test_support::ScopedGwtHome;

use super::super::team::{TeamHandOver, TeamWork};
use super::*;

fn at(text: &str) -> UtcTimestamp {
    text.parse().unwrap()
}

fn offer(from: Option<&str>, to: &str) -> TeamHandOver {
    TeamHandOver {
        issue: 7,
        title: "title of 7".into(),
        from: from.map(str::to_string),
        from_this_machine: from.is_none(),
        to: to.into(),
        to_this_person: Some(from.is_some()),
        branch: None,
        offered_at: "2026-12-25T01:00:00Z".into(),
        reserved_until: "2026-12-26T01:00:00Z".into(),
        declined: false,
    }
}

fn view(hand_overs: Vec<TeamHandOver>, work: Vec<TeamWork>) -> TeamView {
    TeamView {
        schema_version: 1,
        work,
        hand_overs,
        overlaps: Vec::new(),
        not_fresh: Vec::new(),
    }
}

fn working(person: &str, this_machine: bool) -> TeamWork {
    TeamWork {
        issue: 7,
        title: "title of 7".into(),
        person: Some(person.into()),
        machine: "desk".into(),
        this_machine,
        work: None,
        renewed_at: "2026-12-25T02:00:00Z".into(),
        claimed_until: "2026-12-25T02:30:00Z".into(),
    }
}

fn shown(root: &Path) -> Vec<(Act, Option<String>, Option<String>)> {
    let mut entries = read(root, &|_| None).unwrap();
    entries.reverse();
    entries
        .into_iter()
        .map(|entry| (entry.act, entry.by, entry.with))
        .collect()
}

fn some(text: &str) -> Option<String> {
    Some(text.into())
}

#[test]
fn an_offer_of_another_person_and_its_end_are_recorded_once() {
    let home = tempfile::tempdir().unwrap();
    let _home = ScopedGwtHome::set(home.path());
    let project = tempfile::tempdir().unwrap();
    let root = project.path();

    // Nothing is written for a project that hands nothing over.
    notice(root, &view(Vec::new(), vec![working("mio", false)]));
    let mut others = offer(Some("mio"), "sota");
    others.to_this_person = Some(false);
    notice(root, &view(vec![others], Vec::new()));
    assert!(!path(root).exists());

    let to_me = view(vec![offer(Some("mio"), "sota")], Vec::new());
    notice(root, &to_me);
    notice(root, &to_me);
    assert_eq!(shown(root), [(Act::Offered, some("mio"), some("sota"))]);

    let mine = view(Vec::new(), vec![working("Sota", true)]);
    notice(root, &mine);
    notice(root, &mine);
    assert_eq!(
        shown(root)[1..],
        [(Act::TakenUp, None, some("mio"))],
        "taking it up ends the offer"
    );
}

#[test]
fn an_offer_of_this_person_is_recorded_until_the_other_answered() {
    let home = tempfile::tempdir().unwrap();
    let _home = ScopedGwtHome::set(home.path());
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    add(
        root,
        &Entry {
            at: at("2026-12-25T01:00:00Z"),
            issue: Some(7),
            with: some("sota"),
            ..Entry::here(Act::Offered, Role::Pm)
        },
    );
    let waiting = view(vec![offer(None, "sota")], Vec::new());
    notice(root, &waiting);
    assert_eq!(shown(root), [(Act::Offered, None, some("sota"))]);

    let mut declined = waiting.clone();
    declined.hand_overs[0].declined = true;
    notice(root, &declined);
    notice(root, &declined);
    assert_eq!(
        shown(root)[1..],
        [(Act::Declined, some("sota"), some("sota"))]
    );
}

#[test]
fn a_broken_line_hides_neither_what_came_before_nor_after() {
    let home = tempfile::tempdir().unwrap();
    let _home = ScopedGwtHome::set(home.path());
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    add(root, &Entry::here(Act::QuestionsStopped, Role::Person));
    let mut file = fs::OpenOptions::new()
        .append(true)
        .open(path(root))
        .unwrap();
    file.write_all(b"{\"at\":\"2026-12").unwrap();
    add(root, &Entry::here(Act::QuestionsResumed, Role::Person));
    let entries = read(root, &|_| None).unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].act, Act::QuestionsResumed);
    assert_eq!(entries[0].role, Role::Person);
    assert!(entries[0].machine.is_some());
}

#[test]
fn an_answer_costs_what_the_pm_used_since_it_read_the_question() {
    let home = tempfile::tempdir().unwrap();
    let _home = ScopedGwtHome::set(home.path());
    let claude = tempfile::tempdir().unwrap();
    let _claude =
        gwt_core::test_support::ScopedEnvOverride::set("CLAUDE_CONFIG_DIR", claude.path());
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    let mut session = gwt_agent::Session::new(root, "work/pm", gwt_agent::AgentId::ClaudeCode);
    session.agent_session_id = Some("conversation".into());
    let sessions = gwt_core::paths::gwt_sessions_dir();
    fs::create_dir_all(&sessions).unwrap();
    session.save(&sessions).unwrap();

    let used = |at: UtcTimestamp, id: &str| {
        serde_json::json!({
            "type": "assistant",
            "timestamp": at.to_rfc3339(),
            "message": {"id": id, "usage": {
                "input_tokens": 100, "output_tokens": 20,
                "cache_read_input_tokens": 5000, "cache_creation_input_tokens": 30,
            }},
        })
        .to_string()
    };
    let transcript = claude.path().join("projects/p/conversation.jsonl");
    fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    let earlier = at("2026-12-25T01:00:00Z");
    fs::write(&transcript, used(earlier, "before") + "\n").unwrap();

    // Not known without a reading, and not while nothing was used since.
    keep_cost(root, &session.id, "question", "first");
    begin(root, &session.id);
    keep_cost(root, &session.id, "question", "first");
    keep_cost(root, "another-session", "question", "first");
    assert!(spent_by_question(root).unwrap().is_empty());

    let later = UtcTimestamp::now()
        .checked_add(time::Duration::seconds(5))
        .unwrap();
    let text = [used(earlier, "before"), used(later, "a"), used(later, "b")].join("\n");
    fs::write(&transcript, text).unwrap();
    keep_cost(root, &session.id, "question", "first");
    keep_cost(root, &session.id, "question", "second");
    assert_eq!(
        spent_by_question(root).unwrap()["question"],
        Spent {
            new: 600,
            cached: 20_000
        }
    );
    // The cost belongs to its post; it is no act of its own.
    assert!(read(root, &|_| None).unwrap().is_empty());
}

#[test]
fn questions_are_read_from_the_board_with_their_cost() {
    use gwt_core::coordination::{
        BoardDiscussionAct, BoardEntryDraft, BoardEntryKind, PersonQuestion,
    };

    let home = tempfile::tempdir().unwrap();
    let _home = ScopedGwtHome::set(home.path());
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    let post = |kind, parent: Option<&str>, act, to: Option<&str>| {
        let mut draft = BoardEntryDraft::new(AuthorKind::Agent, "Claude", kind, "text");
        draft.parent_id = parent.map(str::to_string);
        draft.related_owners = vec!["7".into()];
        draft.discussion = act;
        let mut entry = draft.finalize().unwrap();
        entry.person_question = Some(PersonQuestion {
            question_id: parent.unwrap_or(&entry.id).to_string(),
            to: to.map(str::to_string),
            introduces: None,
        });
        coordination::post_entry(root, entry.clone()).unwrap();
        entry.id
    };
    let question = post(
        BoardEntryKind::Question,
        None,
        Some(BoardDiscussionAct::AskQuestion),
        Some("sota"),
    );
    let answer = post(BoardEntryKind::Status, Some(&question), None, None);
    add(
        root,
        &Entry {
            question: Some(question.clone()),
            post: Some(answer.clone()),
            spent: Some(Spent { new: 9, cached: 1 }),
            ..Entry::here(Act::Answered, Role::Pm)
        },
    );
    post(
        BoardEntryKind::Status,
        Some(&question),
        Some(BoardDiscussionAct::CloseQuestion {
            question_id: question.clone(),
            ending: QuestionEnding::Resolved,
            evidence: vec![answer.clone()],
        }),
        None,
    );

    let mut entries = read(root, &|id| (id != answer).then(|| "mio".to_string())).unwrap();
    entries.sort_by_key(|entry| match entry.act {
        Act::Asked => 0,
        Act::Answered => 1,
        _ => 2,
    });
    let [asked, answered, closed] = entries.as_slice() else {
        panic!("{entries:?}");
    };
    assert_eq!(asked.by.as_deref(), Some("mio"));
    assert_eq!(asked.with.as_deref(), Some("sota"));
    assert_eq!(asked.issue, Some(7));
    assert_eq!((answered.act, &answered.by), (Act::Answered, &None));
    assert_eq!(answered.with.as_deref(), Some("mio"));
    assert_eq!(answered.spent, Some(Spent { new: 9, cached: 1 }));
    assert_eq!(closed.ending, Some(QuestionEnding::Resolved));
}
