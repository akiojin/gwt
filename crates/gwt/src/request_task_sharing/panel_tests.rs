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
