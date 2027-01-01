use gwt_core::test_support::ScopedGwtHome;
use gwt_github::FakeIssueClient;

use super::*;

fn ask(root: &Path, request: Request, client: Result<FakeIssueClient, String>) -> Reply {
    let repository = Some(("octo".to_string(), "app".to_string()));
    answer_with(root, repository, &request, |_| client)
}

#[test]
fn the_switches_are_saved_and_github_is_asked_only_for_the_whole_state() {
    let home = tempfile::tempdir().unwrap();
    let _home = ScopedGwtHome::set(home.path());
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    let untouched = || Err("GitHub must not be asked".to_string());

    let first = ask(root, Request::Status, Ok(FakeIssueClient::new()));
    assert_eq!(first.repository.as_deref(), Some("octo/app"));
    assert_eq!(first.error, None);
    assert!(first.team.unwrap().work.is_empty());
    assert!(!first.share_progress && !first.questions_stopped && !first.board_shared);

    let shared = ask(root, Request::ShareProgress { enabled: true }, untouched());
    assert!(shared.share_progress);
    assert_eq!((shared.team, shared.error), (None, None));

    let mark = ask(root, Request::Sharing, untouched());
    assert_eq!((mark.share_progress, mark.board_shared), (true, false));
    assert_eq!(mark.repository.as_deref(), Some("octo/app"));
    assert_eq!((mark.team, mark.error), (None, None));

    let stopped = ask(root, Request::StopQuestions { stopped: true }, untouched());
    assert!(stopped.questions_stopped && stopped.share_progress);
    // Another start of gwt reads the same.
    assert!(questions::is_stopped(root));
    let again = ask(root, Request::StopQuestions { stopped: true }, untouched());
    assert!(again.questions_stopped);
    let on = ask(root, Request::StopQuestions { stopped: false }, untouched());
    assert!(!on.questions_stopped);
    assert_eq!(on.error, None);
    let mut acts: Vec<_> = on
        .record
        .iter()
        .map(|entry| (entry.act, entry.role))
        .collect();
    acts.reverse();
    let by_person = |act| (act, record::Role::Person);
    assert_eq!(
        acts,
        [
            Act::ProgressShown,
            Act::QuestionsStopped,
            Act::QuestionsResumed
        ]
        .map(by_person)
    );
}

#[test]
fn what_is_known_here_is_shown_while_github_cannot_be_asked() {
    let home = tempfile::tempdir().unwrap();
    let _home = ScopedGwtHome::set(home.path());
    let project = tempfile::tempdir().unwrap();
    let reply = ask(project.path(), Request::Status, Err("signed out".into()));
    assert!(reply.error.unwrap().contains("signed out"));
    assert_eq!(reply.team, None);
    assert_eq!(reply.reply_limit, PERSON_QUESTION_REPLIES);

    let local = answer_with(project.path(), None, &Request::Status, |_| {
        Err::<FakeIssueClient, _>("there is no repository to ask about".into())
    });
    assert_eq!((local.repository, local.error), (None, None));
}

/// FR-034: what a person presses is written like what their PM writes, shows
/// at once and stands in the record as theirs.
#[test]
fn a_person_offers_work_from_the_screen_and_hears_why_not() {
    let home = tempfile::tempdir().unwrap();
    let _home = ScopedGwtHome::set(home.path());
    let project = tempfile::tempdir().unwrap();
    let client = || {
        let client = FakeIssueClient::new();
        client.sign_in("mio");
        client.seed(gwt_github::IssueSnapshot {
            number: IssueNumber(7),
            author_login: None,
            title: "Relay".into(),
            body: String::new(),
            labels: Vec::new(),
            state: gwt_github::IssueState::Open,
            updated_at: gwt_github::UpdatedAt::new("t1"),
            comments: Vec::new(),
        });
        client
    };
    let request: Request = serde_json::from_value(serde_json::json!({
        "action": "change", "issue": 7,
        "change": {"kind": "hand_over", "to": "sota"},
    }))
    .unwrap();
    let offered = ask(project.path(), request, Ok(client()));
    assert_eq!(offered.error, None);
    let team = offered.team.unwrap();
    let [offer] = team.hand_overs.as_slice() else {
        panic!("{team:?}");
    };
    assert_eq!((offer.issue, offer.to.as_str()), (7, "sota"));
    assert!(offer.from_this_machine);
    let written = &offered.record[0];
    assert_eq!(
        (written.act, written.role, written.issue),
        (Act::Offered, record::Role::Person, Some(7))
    );

    let decline = Request::Change {
        issue: 7,
        change: TeamAction::Decline {},
    };
    let refused = ask(project.path(), decline, Ok(client()));
    let error = refused.error.unwrap();
    assert!(error.contains("#7") && error.contains("nothing is offered to you"));
    assert!(refused.team.is_some(), "the list stays on screen");
    assert_eq!(refused.record.len(), 1);
}

/// FR-036: one press stops every project, and none of them starts again by it.
#[test]
fn one_switch_stops_the_questions_of_every_project() {
    let home = tempfile::tempdir().unwrap();
    let _home = ScopedGwtHome::set(home.path());
    let projects = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    let [here, other] = projects.each_ref().map(|project| project.path());
    let press = |stopped| {
        let request = Request::StopAllQuestions { stopped };
        ask(here, request, Err("GitHub must not be asked".into()))
    };
    questions::set_stopped(other, true).unwrap();

    let all = press(true);
    assert_eq!(all.error, None);
    assert!(all.all_questions_stopped && !all.questions_stopped);
    assert!(questions::is_stopped(here) && questions::is_stopped(other));
    // A project that lets its own go on stays stopped by the one for all.
    let one = Request::StopQuestions { stopped: false };
    ask(other, one, Err(String::new()));
    assert!(questions::is_stopped(other));
    questions::set_stopped(other, true).unwrap();

    let on = press(false);
    assert!(!on.all_questions_stopped);
    assert!(!questions::is_stopped(here));
    assert!(questions::is_stopped(other), "its own stop stays");
    press(false);
    let acts: Vec<_> = record_acts(&ask(
        here,
        Request::StopQuestions { stopped: false },
        Err(String::new()),
    ));
    assert_eq!(acts, [Act::AllQuestionsResumed, Act::AllQuestionsStopped]);
}

/// FR-039: one person is stopped and let in again, and the record says who
/// did it and about whom.
#[test]
fn one_person_is_stopped_from_the_screen() {
    let home = tempfile::tempdir().unwrap();
    let _home = ScopedGwtHome::set(home.path());
    let project = tempfile::tempdir().unwrap();
    let press = |stopped| {
        let request = serde_json::from_value(serde_json::json!({
            "action": "stop_person", "account": "sota", "stopped": stopped,
        }))
        .unwrap();
        ask(
            project.path(),
            request,
            Err("GitHub must not be asked".into()),
        )
    };
    let stopped = press(true);
    assert_eq!(stopped.error, None);
    assert_eq!(
        serde_json::to_value(&stopped.people).unwrap(),
        serde_json::json!([{"account": "sota", "talk": "stopped"}])
    );
    let again = press(false);
    assert_eq!(
        again.people[0].talk,
        crate::request_task_sharing::people::Talk::Agreed
    );
    assert_eq!(record_acts(&again), [Act::PersonAgreed, Act::PersonStopped]);
    let written = &again.record[0];
    assert_eq!(
        (written.with.as_deref(), written.role),
        (Some("sota"), record::Role::Person)
    );
}

fn record_acts(reply: &Reply) -> Vec<Act> {
    reply.record.iter().map(|entry| entry.act).collect()
}

#[test]
fn the_person_lets_the_pms_talk_directly_and_ends_it_here() {
    use gwt_core::coordination::Introduction;

    let home = tempfile::tempdir().unwrap();
    let _home = ScopedGwtHome::set(home.path());
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    let press = |request| ask(root, request, Err("GitHub must not be asked".to_string()));
    let talk = |enabled| Request::TalkDirectly {
        account: "mio".into(),
        enabled,
    };
    questions::set_person(root, "mio", true).unwrap();
    assert!(press(Request::StopQuestions { stopped: false })
        .direct
        .people
        .is_empty());

    let wanted = press(talk(true));
    assert_eq!(wanted.error, None);
    let mio = &wanted.direct.people[0];
    assert!(mio.wanted && !mio.told && mio.computers.is_empty());

    let key = || {
        crate::direct_talk::seal::ComputerKey::generate()
            .unwrap()
            .0
            .id()
    };
    let offers = |computer: ComputerId| {
        let introduction = Introduction {
            version: Introduction::VERSION,
            repository: "R_7".into(),
            account: "mio".into(),
            computer: computer.into(),
            name: agreement::KINDS[1].into(),
            gone: false,
        };
        let now = UtcTimestamp::now();
        agreement::introduced(root, "R_7", "mio", &introduction, "DC_1", now).unwrap();
    };
    let (first, second) = (key(), key());
    offers(first);
    offers(second);
    let agree = Request::AgreeToComputer {
        account: "mio".into(),
        computer: second,
    };
    let both = press(agree);
    let mio = &both.direct.people[0];
    assert_eq!((mio.computers.len(), mio.offered.len()), (2, 0));
    assert_eq!(mio.computers[0].name, "a Windows PC");
    assert_eq!(mio.computers[0].number.len(), 23);

    let ended = press(talk(false));
    let mio = &ended.direct.people[0];
    assert!(!mio.wanted);
    assert_eq!((mio.computers.len(), mio.offered.len()), (0, 2));
    assert_eq!(
        record_acts(&ended),
        [Act::DirectStopped, Act::DirectAgreed, Act::DirectAgreed]
    );

    let nobody = press(Request::TalkDirectly {
        account: "not a name".into(),
        enabled: true,
    });
    assert!(nobody.error.unwrap().contains("not a GitHub account"));
}
