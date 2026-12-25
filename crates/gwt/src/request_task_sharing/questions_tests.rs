use std::collections::HashMap;

use super::*;

/// One machine's Board and the accounts behind the posts that came to it.
struct Machine {
    dir: tempfile::TempDir,
    me: &'static str,
    accounts: HashMap<String, String>,
}

impl Machine {
    fn of(me: &'static str) -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            me,
            accounts: HashMap::new(),
        }
    }

    fn act(&self, action: &QuestionAction) -> Result<BoardEntry, String> {
        let entry = write(
            self.dir.path(),
            Writer {
                name: "Claude".into(),
                ..Writer::default()
            },
            action,
            &|id| self.accounts.get(id).cloned(),
            Some(self.me),
        )?;
        coordination::post_entry(self.dir.path(), entry.clone()).unwrap();
        Ok(entry)
    }

    fn receive(&mut self, entry: &BoardEntry, account: &str) {
        self.accounts.insert(entry.id.clone(), account.into());
        coordination::import_remote_entries(self.dir.path(), vec![entry.clone()]).unwrap();
    }

    fn open(&self) -> Vec<QuestionView> {
        open_questions(
            self.dir.path(),
            &|id| self.accounts.get(id).cloned(),
            || Some(self.me.into()),
        )
        .unwrap()
    }
}

fn ask(to: &str) -> QuestionAction {
    QuestionAction::Ask {
        to: to.into(),
        text: "Which port does the relay use?".into(),
        issue: Some(7),
    }
}

fn answer(question: &str, text: &str) -> QuestionAction {
    QuestionAction::Answer {
        question: question.into(),
        text: text.into(),
    }
}

fn close(question: &str, ending: QuestionEnding) -> QuestionAction {
    QuestionAction::Close {
        question: question.into(),
        ending,
        text: "Taken into the design".into(),
    }
}

#[test]
fn a_question_goes_to_one_person_and_comes_back_answered() {
    let (mut mio, mut sota, mut rei) =
        (Machine::of("mio"), Machine::of("sota"), Machine::of("rei"));
    let question = mio.act(&ask("@Sota")).unwrap();
    sota.receive(&question, "mio");
    rei.receive(&question, "mio");

    assert!(rei.open().is_empty(), "it is not Rei's to handle");
    let there = &sota.open()[0];
    assert_eq!((there.issue, there.from.as_deref()), (Some(7), Some("mio")));
    assert_eq!(there.to_this_person, Some(true));
    assert!(there.waits_for_this_side);
    assert!(!mio.open()[0].waits_for_this_side);

    let said = sota.act(&answer(&question.id, "8080")).unwrap();
    assert!(!sota.open()[0].waits_for_this_side);
    mio.receive(&said, "sota");
    let here = &mio.open()[0];
    assert!(here.waits_for_this_side);
    assert_eq!(here.replies[0].text, "8080");
    assert_eq!(here.replies[0].from.as_deref(), Some("sota"));

    // Only the side that asked knows whether the answer was enough.
    let refused = sota.act(&close(&question.id, QuestionEnding::Resolved));
    assert!(refused.unwrap_err().contains("side that asked"));
    let end = mio
        .act(&close(&question.id, QuestionEnding::Resolved))
        .unwrap();
    sota.receive(&end, "mio");
    assert!(mio.open().is_empty() && sota.open().is_empty());
    assert!(sota
        .act(&answer(&question.id, "late"))
        .unwrap_err()
        .contains("closed"));
}

#[test]
fn agents_stop_after_six_posts_until_a_person_writes() {
    let (mio, mut sota) = (Machine::of("mio"), Machine::of("sota"));
    let question = mio.act(&ask("sota")).unwrap();
    sota.receive(&question, "mio");
    for _ in 0..PERSON_QUESTION_REPLIES {
        sota.act(&answer(&question.id, "and then?")).unwrap();
    }
    assert_eq!(sota.open()[0].agent_replies_left, 0);
    let refused = sota.act(&answer(&question.id, "once more")).unwrap_err();
    assert!(refused.contains("without a person"), "{refused}");

    let mut comment = BoardEntry::new(
        AuthorKind::User,
        "mio",
        BoardEntryKind::Decision,
        "Go on, please.",
        None,
        Some(question.id.clone()),
        vec![],
        vec![],
    );
    comment.id = "github-discussion-comment:1".into();
    sota.receive(&comment, "mio");
    let shown = &sota.open()[0];
    assert_eq!(shown.agent_replies_left, PERSON_QUESTION_REPLIES);
    assert!(shown.replies.last().unwrap().by_person);
    sota.act(&answer(&question.id, "8080")).unwrap();
}

#[test]
fn what_cannot_be_asked_or_closed_is_refused_with_its_reason() {
    let (mio, mut rei) = (Machine::of("mio"), Machine::of("rei"));
    assert!(mio.act(&ask("so ta")).unwrap_err().contains("account"));
    assert!(mio.act(&ask("Mio")).unwrap_err().contains("this person"));
    let question = mio.act(&ask("sota")).unwrap();
    rei.receive(&question, "mio");
    assert!(rei
        .act(&answer(&question.id, "8080"))
        .unwrap_err()
        .contains("sota"));
    let refused = mio.act(&close(&question.id, QuestionEnding::Resolved));
    assert!(refused.unwrap_err().contains("nobody answered"));
    // The Board's own way of closing would leave it open for Sota.
    let mut draft = BoardEntryDraft::new(AuthorKind::Agent, "x", BoardEntryKind::Status, "x");
    let act = BoardDiscussionAct::CloseQuestion {
        question_id: question.id.clone(),
        ending: QuestionEnding::Withdrawn,
        evidence: vec![],
    };
    let refused = crate::board_discussion_view::attach(mio.dir.path(), &mut draft, act);
    assert!(refused.unwrap_err().contains("pm.team_question.change"));
    mio.act(&close(&question.id, QuestionEnding::Withdrawn))
        .unwrap();
    assert!(mio.open().is_empty());
}
