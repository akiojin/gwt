use super::{
    conversation::{self, begin_turn, end_turn},
    delivery,
    record::{self, Author, OutcomeKind, Sent},
    *,
};
use crate::persistence::{PersistedSessionState, PersistedSessionTabState};
use crate::pm_conversation::{
    HomeConversationPage, PmConversationAvailability, PmConversationMessage, PmConversationRole,
    PmConversationSnapshot,
};
use gwt_core::test_support::ScopedGwtHome;

const PM: &str = "session-overall";

struct Fixture {
    home: tempfile::TempDir,
    _scope: ScopedGwtHome,
}

impl Fixture {
    /// Open projects are plain directories; their key is their path.
    fn open(names: &[&str]) -> Self {
        let home = tempfile::tempdir().unwrap();
        let scope = ScopedGwtHome::set(home.path());
        let fixture = Self {
            home,
            _scope: scope,
        };
        fixture.set_open(names);
        fixture
    }

    /// The same, with the overall PM in use.
    fn on(names: &[&str]) -> Self {
        let fixture = Self::open(names);
        prepare_home().unwrap();
        set_enabled(true).unwrap();
        fixture
    }

    fn set_open(&self, names: &[&str]) {
        let mut tabs: Vec<_> = names
            .iter()
            .map(|name| {
                std::fs::create_dir_all(self.root(name)).unwrap();
                tab(name, self.root(name))
            })
            .collect();
        tabs.push(tab("Overall PM", gwt_core::paths::gwt_home().join(HOME)));
        crate::persistence::save_session_state(
            &gwt_core::paths::gwt_session_state_path(),
            &PersistedSessionState {
                tabs,
                legacy_active_tab_id: None,
                recent_projects: Vec::new(),
            },
        )
        .unwrap();
    }

    fn root(&self, name: &str) -> PathBuf {
        self.home.path().join("work").join(name)
    }

    fn key(&self, name: &str) -> String {
        project_key(&self.root(name))
    }

    fn pm(&self, name: &str) -> Role {
        Role::Project(self.key(name))
    }

    fn to(&self, name: &str) -> Sent {
        Sent {
            project: self.key(name),
            part: None,
            theme: None,
        }
    }

    /// The owner says something on Home and the overall PM starts on it.
    fn said(&self, text: &str) -> String {
        let message = conversation::say(text, None).unwrap();
        deliver();
        begin_turn(&Role::Overall, PM, text).unwrap();
        message.id
    }
}

#[test]
fn project_conversation_evidence_respects_current_delivery_and_preserves_quotes() {
    let fixture = Fixture::on(&["apples", "pears"]);
    let apples = fixture.key("apples");
    let pears = fixture.key("pears");
    let owner_text = "公開は火曜日にしてください。\n午前中でお願いします。";
    let reply_text = "火曜日の午前に公開します。";
    let owner = fixture.said(owner_text);

    let mut other_part = fixture.to("pears");
    other_part.part = Some("the other project's notes".into());
    conversation::forward(vec![owner.clone()], vec![fixture.to("apples"), other_part], |_| true)
        .unwrap();
    deliver();
    begin_turn(&fixture.pm("apples"), "pm-apples", owner_text).unwrap();
    answer(&fixture.pm("apples"), "pm-apples", reply_text);

    let withdrawn = conversation::say("withdrawn original", None).unwrap().id;
    let moved = conversation::say("moved original", None).unwrap().id;
    let unrelated = conversation::say("other project original", None).unwrap().id;
    conversation::forward(vec![withdrawn.clone(), moved.clone()], vec![fixture.to("apples")], |_| true)
        .unwrap();
    conversation::forward(vec![unrelated.clone()], vec![fixture.to("pears")], |_| true)
        .unwrap();

    for (id, text) in [
        (withdrawn.as_str(), "withdrawn reply"),
        (moved.as_str(), "moved reply"),
        (unrelated.as_str(), "reply referring to another project"),
    ] {
        conversation::report_outcome(&apples, vec![id.to_owned()], text).unwrap();
    }
    let token = "github_pat_synthetic_fixture_token_12345";
    conversation::report_outcome(&apples, vec![owner.clone()], &format!("Stored token {token}"))
        .unwrap();
    conversation::report_outcome(&pears, vec![unrelated], "other project's reply").unwrap();
    conversation::cancel(&withdrawn).unwrap();
    conversation::move_message(&moved, vec![pears]).unwrap();

    let saved = record::conversation().unwrap();
    let saved_reply = &saved.outcomes[0];
    let latest = conversation::read_project_page(&apples, None, 1).unwrap();
    assert_eq!(latest.answers.len(), 1);
    assert!(latest.answers[0].text.contains("***redacted***"));
    assert!(!latest.answers[0].text.contains(token));
    let older = conversation::read_project_page(&apples, latest.before.as_deref(), 4).unwrap();
    assert!(older.before.is_none());
    assert_eq!(older.answers.as_slice(), std::slice::from_ref(saved_reply));
    assert_eq!(older.answers[0].text, reply_text);
    assert_eq!(older.answers[0].at, saved_reply.at);
    assert_eq!(older.messages.len(), 1);
    let quote = &older.messages[0];
    assert_eq!(quote.id, owner);
    assert_eq!(quote.text, owner_text);
    assert_eq!(quote.author, Author::Owner);
    assert_eq!(quote.at, saved.message(&owner).unwrap().at);
    assert_eq!(quote.sent_to, [fixture.to("apples")]);
}

fn tab(name: &str, root: PathBuf) -> PersistedSessionTabState {
    PersistedSessionTabState {
        id: format!("tab-{name}"),
        title: name.into(),
        project_root: root,
        kind: ProjectKind::Git,
        migration_pending: false,
    }
}

/// The session of a PM in these tests.
fn session_of(key: &str) -> String {
    if key == home() {
        PM.into()
    } else {
        "pm-a".into()
    }
}

/// Every pane takes what waits for it; returns who got what.
fn deliver() -> Vec<(String, String)> {
    delivery::waiting()
        .unwrap()
        .into_iter()
        .map(|waiting| {
            let handed = delivery::claim(&waiting.id, &session_of(&waiting.to))
                .unwrap()
                .unwrap();
            delivery::written(&handed.id).unwrap();
            (handed.to.clone(), handed.prompt().unwrap())
        })
        .collect()
}

/// End a turn during which nothing else reached the PM.
fn answer(role: &Role, session: &str, text: &str) {
    end_turn(role, session, text, |_, _| false).unwrap();
}

fn message(id: &str) -> record::Message {
    record::conversation().unwrap().message(id).unwrap().clone()
}

fn home() -> String {
    load().unwrap().home_key.unwrap()
}

#[test]
fn an_unused_switch_changes_nothing() {
    let fixture = Fixture::open(&["a"]);
    assert!(!enabled());
    assert_eq!(role(&fixture.root("a")).unwrap(), None);
    assert!(!session_is_overall_pm("anyone").unwrap());
    assert!(!is_home_worktree(&fixture.root("a")));
    assert!(!directory().exists());
}

#[test]
fn the_overall_pm_gets_a_repository_that_may_run_without_a_window() {
    let fixture = Fixture::open(&["a"]);
    let place = prepare_home().unwrap();
    assert!(is_home(&place));
    assert!(!is_home(&fixture.root("a")));
    assert_eq!(
        prepare_home().unwrap(),
        place,
        "preparing twice is harmless"
    );
    assert!(git(&place, &["rev-parse", "--verify", "--quiet", "HEAD"]).is_ok());
    assert!(crate::project_execution_policy::admission(&place, &["pm".into()]).is_ok());
    assert!(!enabled(), "preparing does not turn it on");

    // The PM works in a checkout of its own store, which has no origin.
    let checkout = pm_registry::pm_worktree_path_for_repo_path(&place);
    set_enabled(true).unwrap();
    assert_eq!(role(&checkout).unwrap(), Some(Role::Overall));
    assert_eq!(role(&fixture.root("a")).unwrap(), Some(fixture.pm("a")));
    let names: Vec<_> = open_projects()
        .unwrap()
        .into_iter()
        .map(|project| project.name)
        .collect();
    assert_eq!(names, ["a"], "its place is no project");
}

/// AC-022 (FR-031): what the projects' PMs keep, and what the overall PM keeps
/// itself, is the same to the byte after it was turned on and off again.
#[test]
fn turning_it_on_and_off_again_changes_only_the_switch() {
    use crate::pm_planning;
    use gwt_core::{decision_queue, pm_report};

    fn files_below(dir: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
        let mut files = std::collections::BTreeMap::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                files.extend(files_below(&path));
            } else {
                let bytes = std::fs::read(&path).unwrap();
                files.insert(path, bytes);
            }
        }
        files
    }

    let fixture = Fixture::on(&["a"]);
    conversation::say("Hello", None).unwrap();
    let root = fixture.root("a");
    let ledger = pm_registry::pm_prefs_path_for_repo_path(&root);
    pm_registry::try_register_pm(
        &ledger,
        pm_registry::PmRegistration {
            session_id: "pm-a".into(),
            agent_id: "claude".into(),
            worktree_path: root.display().to_string(),
            created_at: None,
            consecutive_crashes: 0,
            next_not_before: None,
        },
        |_| false,
    )
    .unwrap();
    decision_queue::register(
        &root,
        &decision_queue::Registration {
            issue: Some(1),
            kind: Some("product".into()),
            target: Some("storage".into()),
            question: Some("Which storage?".into()),
            materials: Some("Both work.".into()),
            options: vec!["Keep".into(), "Change".into()],
            recommendation: Some("Keep".into()),
            against: Some("None found".into()),
            unknowns: Some("None".into()),
            session_id: Some("pm-a".into()),
            ..Default::default()
        },
    )
    .unwrap();
    pm_report::post_report(
        &root,
        pm_report::PmReportKind::Progress,
        "Half of it is done.",
        None,
    )
    .unwrap();
    let plan = pm_planning::planning_state_path_for_repo(&root);
    pm_planning::mutate_planning_state(&plan, 0, |_| Ok(())).unwrap();
    for kept in [
        ledger,
        decision_queue::queue_path(&root),
        pm_report::reports_path(&root),
        plan,
    ] {
        assert!(kept.is_file(), "{}", kept.display());
    }

    let kept = || {
        let mut files = files_below(fixture.home.path());
        files.remove(&state_path());
        files.remove(&state_path().with_extension("lock"));
        files
    };
    set_enabled(false).unwrap();
    let (files, state) = (kept(), load().unwrap());
    for on in [true, false] {
        set_enabled(on).unwrap();
        assert!(kept() == files, "another file changed: on = {on}");
        let now = load().unwrap();
        assert_eq!(now.enabled, on);
        let but_for_the_switch = OverallPmState {
            enabled: state.enabled,
            revision: state.revision,
            changed_at: state.changed_at.clone(),
            ..now
        };
        assert_eq!(but_for_the_switch, state);
    }
}

#[test]
fn an_unreadable_switch_is_an_error_and_never_on() {
    let _fixture = Fixture::on(&["a"]);
    std::fs::write(state_path(), "{").unwrap();
    assert!(load().is_err());
    assert!(!enabled());
}

#[test]
fn a_project_gets_the_owners_exact_words_and_its_answer_comes_back() {
    let fixture = Fixture::on(&["a", "b"]);
    let text = "Fix the login\nand tell me why it broke";
    let said = conversation::say(text, None).unwrap();
    assert_eq!(deliver(), [(home(), format!("{text}\r"))]);
    let context = begin_turn(&Role::Overall, PM, text).unwrap().unwrap();
    assert!(context.contains(&said.id));

    conversation::forward(Vec::new(), vec![fixture.to("a")], |_| false).unwrap();
    assert_eq!(message(&said.id).sent_to[0].project, fixture.key("a"));
    // The terminal changes line endings; the words are the same.
    assert_eq!(deliver(), [(fixture.key("a"), format!("{text}\r"))]);
    let context = begin_turn(&fixture.pm("a"), "pm-a", &text.replace('\n', "\r\n"))
        .unwrap()
        .unwrap();
    assert!(context.contains("passed on to you unchanged"));

    answer(&Role::Overall, PM, "I asked a.");
    answer(&fixture.pm("a"), "pm-a", "A cookie expired. Fixed.");
    let woken = deliver();
    assert_eq!(woken.len(), 1);
    assert_eq!(woken[0].0, home());
    assert!(crate::pm_conversation::internal_prompt(&woken[0].1));

    let context = begin_turn(&Role::Overall, PM, &woken[0].1)
        .unwrap()
        .unwrap();
    assert!(context.contains("A cookie expired. Fixed."));
    answer(&Role::Overall, PM, "The login works again.");
    let conversation = record::conversation().unwrap();
    let last = conversation.messages.last().unwrap();
    assert_eq!(last.author, Author::Pm);
    assert_eq!(last.sources, [conversation.outcomes[0].id.clone()]);
    assert_eq!(conversation.outcomes[0].answers, [said.id]);
    // What was worked through is not told again.
    assert_eq!(begin_turn(&Role::Overall, PM, &woken[0].1).unwrap(), None);
}

#[test]
fn home_ties_the_chat_to_the_channels() {
    let fixture = Fixture::on(&["a"]);
    let attached = ("File: '/kept/7f-plan.pdf'".into(), vec!["plan.pdf".into()]);
    let said = conversation::say("Follow the plan", Some(attached)).unwrap();
    deliver();
    begin_turn(&Role::Overall, PM, &said.delivered()).unwrap();
    conversation::forward(Vec::new(), vec![fixture.to("a")], |_| false).unwrap();
    deliver();
    begin_turn(&fixture.pm("a"), "pm-a", &said.delivered()).unwrap();
    answer(&Role::Overall, PM, "I asked a.");
    answer(&fixture.pm("a"), "pm-a", "The plan is done.");
    let woken = deliver();
    begin_turn(&Role::Overall, PM, &woken[0].1).unwrap();
    answer(&Role::Overall, PM, "a followed the plan.");

    let shown = |id: &str, text: String, timestamp: &str| PmConversationMessage {
        id: id.into(),
        role: if id.starts_with('u') {
            PmConversationRole::User
        } else {
            PmConversationRole::Assistant
        },
        text,
        timestamp: Some(timestamp.into()),
        source_key: None,
        author: None,
    };
    let mut page = HomeConversationPage {
        latest: PmConversationSnapshot {
            conversation_id: None,
            availability: PmConversationAvailability::Ready,
            messages: vec![
                shown("u2", said.delivered(), "2999-01-01T00:00:00.000Z"),
                shown(
                    "a2",
                    "The plan is done.\n".into(),
                    "2999-01-01T00:00:01.000Z",
                ),
                shown("u3", said.delivered(), "2999-01-01T00:00:02.000Z"),
            ],
            detail: None,
        },
        // The owner used the same words in the channel before.
        older_messages: vec![shown("u1", said.delivered(), "2001-01-01T00:00:00.000Z")],
        has_older: false,
        work: Vec::new(),
        asking: None,
    };
    let project = home::Project {
        key: fixture.key("a"),
        name: "a".into(),
        root: fixture.root("a"),
        pm_running: true,
    };
    let mut view = home::read(&[project], home::PmState::Running, false, None);
    view.tie_to_channel(&fixture.key("a"), &mut page);

    let passed_on: Vec<_> = page
        .messages_mut()
        .filter(|message| message.author.is_some())
        .map(|message| message.id.clone())
        .collect();
    assert_eq!(passed_on, ["u2"], "it was passed on once");
    assert_eq!(view.messages[0].text, "Follow the plan");
    assert_eq!(view.messages[0].attachments[0].name, "plan.pdf");
    let summary = view.messages.last().unwrap().source.as_ref().unwrap();
    assert_eq!(summary.message_id.as_deref(), Some("a2"));
}

/// Issue #9174: what the overall PM asks waits on Home like a project's
/// question, and its answer is not told to it a second time as news.
#[test]
fn home_shows_the_question_the_overall_pm_asked_itself() {
    use gwt_core::decision_queue::{self as queue, Registration};
    let fixture = Fixture::on(&["a"]);
    let view = || home::read(&[], home::PmState::Running, false, None);
    assert_eq!(view().waiting_total, 0);
    // Its new conversation is told here as well (AC-047).
    let prefs = crate::pm_registry::pm_prefs_path_for_repo_path(&home_root());
    crate::pm_registry::record_new_conversation(&prefs, Some("Gone.".into())).unwrap();
    assert_eq!(view().new_conversations[0].reason.as_deref(), Some("Gone."));
    queue::register(
        &home_root(),
        &Registration {
            kind: Some("product".into()),
            target: Some("order".into()),
            question: Some("Which project first?".into()),
            materials: Some("Both are ready.".into()),
            options: vec!["a".into(), "b".into()],
            recommendation: Some("a".into()),
            against: Some("None found".into()),
            unknowns: Some("None".into()),
            session_id: Some(PM.into()),
            from_pm: true,
            ..Default::default()
        },
    )
    .unwrap();
    let shown = view();
    assert_eq!(shown.waiting_total, 1);
    let card = shown.messages[0].decision.as_ref().unwrap();
    assert_eq!(card.project_key, home());
    assert_eq!(card.decision.options, ["a", "b"]);
    // It comes with its queue, so that it is answered like a project's.
    let own = shown.own.as_ref().unwrap();
    assert_eq!((&own.project_key, own.waiting_count), (&home(), 1));
    assert_eq!(own.decisions[0].id, card.decision.id);

    // Taken back, it waits no more and stays in the chat with why.
    let id = card.decision.id.clone();
    let (gone, by) = (queue::GonePremise::Expired, queue::AnsweredBy::Pm);
    queue::withdraw(&home_root(), &id, gone, "Dec 24", "Too late.", by).unwrap();
    let shown = view();
    assert_eq!((shown.waiting_total, shown.messages.len()), (0, 1));
    let own = shown.own.as_ref().unwrap();
    assert_eq!((own.waiting_count, own.withdrawn.len()), (0, 1));
    let ended = &shown.messages[0].decision.as_ref().unwrap().decision;
    assert_eq!(ended.withdrawal.as_ref().unwrap().reason, "Too late.");

    conversation::note_decision(&home(), "Which project first?", "a").unwrap();
    assert!(record::conversation().unwrap().outcomes.is_empty());
    conversation::note_decision(&fixture.key("a"), "Ship today?", "Yes").unwrap();
    assert_eq!(record::conversation().unwrap().outcomes.len(), 1);
}

#[test]
fn an_answer_the_overall_pm_never_worked_through_is_told_again() {
    let fixture = Fixture::on(&["a"]);
    conversation::report_outcome(&fixture.key("a"), Vec::new(), "Released.").unwrap();
    let notice = deliver().remove(0).1;
    for _ in 0..2 {
        // The session stopped before it answered.
        let context = begin_turn(&Role::Overall, PM, &notice).unwrap().unwrap();
        assert!(context.contains("Released."));
    }
}

#[test]
fn a_message_about_two_projects_shows_each_its_part() {
    let fixture = Fixture::on(&["a", "b"]);
    fixture.said("Update the docs in a and the logo in b");
    let mut to_a = fixture.to("a");
    to_a.part = Some("the docs".into());
    conversation::forward(Vec::new(), vec![to_a, fixture.to("b")], |_| false).unwrap();
    // Naming a project again does not send the message twice.
    conversation::forward(Vec::new(), vec![fixture.to("a")], |_| false).unwrap();
    let sent = deliver();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].1, sent[1].1);
    let context = begin_turn(&fixture.pm("a"), "pm-a", &sent[0].1)
        .unwrap()
        .unwrap();
    assert!(context.contains("not the owner's words): the docs"));
    assert!(context.contains("It also went to: b."));
}

#[test]
fn an_owner_who_moves_a_message_is_not_overruled() {
    let fixture = Fixture::on(&["a", "b"]);
    let id = fixture.said("Make it faster");
    conversation::forward(Vec::new(), vec![fixture.to("a")], |_| false).unwrap();
    deliver();
    conversation::move_message(&id, vec![fixture.key("b")]).unwrap();
    assert_eq!(message(&id).sent_to, [fixture.to("b")]);
    let sent = deliver();
    assert_eq!(sent[0], (fixture.key("b"), "Make it faster\r".into()));
    assert_eq!(sent[1].0, fixture.key("a"));
    assert!(sent[1].1.contains("The owner took back message"));
    let refused = conversation::forward(vec![id], vec![fixture.to("a")], |_| false).unwrap_err();
    assert_eq!(refused.kind(), io::ErrorKind::PermissionDenied);
}

#[test]
fn a_message_taken_back_in_time_never_arrives() {
    let _fixture = Fixture::on(&["a"]);
    let said = conversation::say("Delete it", None).unwrap();
    conversation::cancel(&said.id).unwrap();
    assert!(deliver().is_empty());
    let kept = message(&said.id);
    assert!(kept.cancelled);
    assert_eq!(kept.text, "Delete it", "the original stays");
}

#[test]
fn the_owner_can_be_asked_which_project_it_is() {
    let fixture = Fixture::on(&["a", "b"]);
    let id = fixture.said("Fix the button");
    let keys = vec![fixture.key("a"), fixture.key("b")];
    conversation::offer(Vec::new(), keys.clone()).unwrap();
    assert_eq!(message(&id).candidates, keys);
    conversation::move_message(&id, vec![fixture.key("b")]).unwrap();
    assert!(message(&id).candidates.is_empty());
}

#[test]
fn what_the_owner_settles_with_a_project_is_told_without_waking() {
    let fixture = Fixture::on(&["a"]);
    begin_turn(&fixture.pm("a"), "pm-a", "Use the blue one").unwrap();
    answer(&fixture.pm("a"), "pm-a", "Blue it is.");
    assert!(deliver().is_empty());
    conversation::note_decision(&fixture.key("a"), "Ship today?", "Yes").unwrap();
    let kinds: Vec<_> = record::conversation()
        .unwrap()
        .outcomes
        .iter()
        .map(|outcome| outcome.kind)
        .collect();
    assert_eq!(kinds, [OutcomeKind::Direct, OutcomeKind::Decision]);
    let context = begin_turn(&Role::Overall, PM, "How is a?")
        .unwrap()
        .unwrap();
    assert!(context.contains("Use the blue one"));
    assert!(context.contains("Ship today?"));
}

#[test]
fn a_round_with_nothing_to_say_is_not_an_answer() {
    let fixture = Fixture::on(&["a"]);
    let id = fixture.said("Check the build");
    conversation::forward(Vec::new(), vec![fixture.to("a")], |_| false).unwrap();
    let prompt = deliver().remove(0).1;
    begin_turn(&fixture.pm("a"), "pm-a", &prompt).unwrap();
    answer(
        &fixture.pm("a"),
        "pm-a",
        gwt_skills::pm_guidance::REPORTS_ONLY_RESPONSE,
    );
    assert!(deliver().is_empty());
    // The message is still that PM's to answer.
    answer(&fixture.pm("a"), "pm-a", "It is green.");
    assert_eq!(record::conversation().unwrap().outcomes[0].answers, [id]);
}

#[test]
fn a_prompt_taken_up_in_the_middle_of_a_turn_is_answered_too() {
    let fixture = Fixture::on(&["a"]);
    begin_turn(&fixture.pm("a"), "pm-a", "Start").unwrap();
    let id = fixture.said("And hurry");
    conversation::forward(Vec::new(), vec![fixture.to("a")], |_| false).unwrap();
    deliver();
    // The provider reported no new prompt for it, but its conversation has it.
    end_turn(&fixture.pm("a"), "pm-a", "Done, quickly.", |text, _| {
        text == "And hurry"
    })
    .unwrap();
    assert_eq!(record::conversation().unwrap().outcomes[0].answers, [id]);
}

/// FR-030: its prompt hook could not note down which message the turn answers,
/// so the PM took the words for nothing of its own.
#[test]
fn a_message_the_turn_was_not_told_of_gets_a_turn_of_its_own() {
    let _fixture = Fixture::on(&["a"]);
    let id = conversation::say("How is everything?", None).unwrap().id;
    deliver();
    let nothing = |took_up: bool| {
        let answer = gwt_skills::pm_guidance::REPORTS_ONLY_RESPONSE;
        end_turn(&Role::Overall, PM, answer, |_, _| took_up).unwrap();
        deliver()
    };
    let woken = nothing(true);
    assert_eq!(woken.len(), 1, "{woken:?}");
    assert_eq!(woken[0].0, home());
    assert!(woken[0].1.contains("has no answer yet"));
    let told = begin_turn(&Role::Overall, PM, &woken[0].1)
        .unwrap()
        .unwrap();
    assert!(told.contains(&id), "{told}");
    // It is asked once. What it leaves open then stays with its next turn.
    assert!(nothing(true).is_empty());
    answer(&Role::Overall, PM, "All is well.");
    let conversation = record::conversation().unwrap();
    assert_eq!(conversation.messages.last().unwrap().answers, [id]);
}

/// The next question comes before the PM was woken for the first one, and its
/// answer is for both.
#[test]
fn nobody_is_woken_for_a_message_that_was_answered_meanwhile() {
    let _fixture = Fixture::on(&["a"]);
    let first = conversation::say("How is everything?", None).unwrap().id;
    deliver();
    let nothing = gwt_skills::pm_guidance::REPORTS_ONLY_RESPONSE;
    end_turn(&Role::Overall, PM, nothing, |_, _| true).unwrap();
    assert_eq!(delivery::waiting().unwrap().len(), 1);

    let second = conversation::say("Are you there?", None).unwrap().id;
    let next = delivery::waiting().unwrap().remove(0);
    assert!(next.is_from_owner(), "the owner's words go first");
    delivery::claim(&next.id, PM).unwrap().unwrap();
    begin_turn(&Role::Overall, PM, "Are you there?").unwrap();
    answer(&Role::Overall, PM, "All is well, and I am here.");
    let conversation = record::conversation().unwrap();
    assert_eq!(
        conversation.messages.last().unwrap().answers,
        [first, second]
    );
    assert!(delivery::waiting().unwrap().is_empty());
}

/// FR-029: a request and its answer wake their reader. Two PMs that go on
/// answering each other do not, and nothing they wrote is lost.
#[test]
fn a_reply_to_a_reply_wakes_nobody() {
    use gwt_core::pm_peer::{self, PeerKind, PeerMessage, PeerProject, PeerSend};
    let fixture = Fixture::on(&["a", "b"]);
    let project = |name: &str| PeerProject {
        project: fixture.root(name).display().to_string(),
        project_dir: gwt_core::paths::gwt_projects_dir().join(fixture.key(name)),
    };
    let tell = |from: &str, to: &str, kind, reply_to: Option<&PeerMessage>| {
        let message = pm_peer::send(
            PeerSend {
                from: project(from),
                to: project(to),
                kind,
                text: "About the shared part.".into(),
                reply_to: reply_to.map(|message| message.id.clone()),
                timeout_seconds: 600,
                unavailable: None,
            },
            gwt_core::timestamp::UtcTimestamp::now(),
        )
        .unwrap();
        conversation::peer_message_arrived(&message).unwrap();
        let woken: Vec<_> = deliver().into_iter().map(|(who, _)| who).collect();
        (message, woken)
    };

    let (request, woken) = tell("a", "b", PeerKind::Request, None);
    assert_eq!(woken, [fixture.key("b")]);
    let (mut last, woken) = tell("b", "a", PeerKind::Reply, Some(&request));
    assert_eq!(woken, [fixture.key("a")], "the answer reaches who asked");
    for turn in 0..6 {
        let (from, to) = if turn % 2 == 0 {
            ("a", "b")
        } else {
            ("b", "a")
        };
        let (next, woken) = tell(from, to, PeerKind::Reply, Some(&last));
        assert!(woken.is_empty(), "{woken:?}");
        let waits = pm_peer::pending(&project(to).project_dir).unwrap();
        assert_eq!(
            waits,
            std::slice::from_ref(&next),
            "it is in the next turn's context"
        );
        last = next;
    }

    // What is new is heard as before: a request, news, and the owner.
    let (_, woken) = tell("a", "b", PeerKind::Request, None);
    assert_eq!(woken, [fixture.key("b")]);
    let (_, woken) = tell("b", "a", PeerKind::Notice, None);
    assert_eq!(woken, [fixture.key("a")]);
    conversation::say("How is everything?", None).unwrap();
    assert_eq!(deliver()[0].0, home());
}

/// The fifth of five requests wakes its reader once an answer made room for it,
/// also when the answers took longer than its sender wanted to wait. What lies
/// there for days wakes nobody.
#[test]
fn an_answer_makes_room_for_the_request_that_did_not_fit() {
    use gwt_core::pm_peer::{self, PeerKind, PeerMessage, PeerProject, PeerSend};
    let fixture = Fixture::on(&["a", "b"]);
    let project = |name: &str| PeerProject {
        project: fixture.root(name).display().to_string(),
        project_dir: gwt_core::paths::gwt_projects_dir().join(fixture.key(name)),
    };
    let tell = |from: &str, to: &str, answers: Option<&PeerMessage>, minutes_ago: i64| {
        let message = pm_peer::send(
            PeerSend {
                from: project(from),
                to: project(to),
                kind: answers.map_or(PeerKind::Request, |_| PeerKind::Reply),
                text: "About the shared part.".into(),
                reply_to: answers.map(|message| message.id.clone()),
                timeout_seconds: 600,
                unavailable: None,
            },
            UtcTimestamp::now() - time::Duration::minutes(minutes_ago),
        )
        .unwrap();
        conversation::peer_message_arrived(&message).unwrap();
        message
    };
    let woken = |name: &str| {
        let key = fixture.key(name);
        deliver().iter().filter(|(who, _)| *who == key).count()
    };
    for (minutes_ago, turns) in [(0, 1), (20, 1), (3 * 24 * 60, 0)] {
        let asked: Vec<_> = (0..5).map(|_| tell("a", "b", None, minutes_ago)).collect();
        assert_eq!(woken("b"), 1, "one turn for all five");
        for request in &asked[1..] {
            tell("b", "a", Some(request), 0);
        }
        assert_eq!(woken("b"), turns, "asked {minutes_ago} minutes ago");
        tell("b", "a", Some(&asked[0]), 0);
        assert_eq!(woken("b"), 0, "nothing is left");
    }
}

/// An answer whose request can't be looked up at that moment is still heard.
#[test]
fn an_answer_wakes_its_reader_when_the_messages_cannot_be_read() {
    use gwt_core::pm_peer::{PeerKind, PeerMessage, PeerProject};
    let fixture = Fixture::on(&["a", "b"]);
    let project = |name: &str| PeerProject {
        project: fixture.root(name).display().to_string(),
        project_dir: gwt_core::paths::gwt_projects_dir().join(fixture.key(name)),
    };
    let now = gwt_core::timestamp::UtcTimestamp::now();
    let answer = PeerMessage {
        id: "answer".into(),
        from: project("b"),
        to: project("a"),
        kind: PeerKind::Reply,
        text: "Done.".into(),
        reply_to: Some("request".into()),
        created_at: now,
        expires_at: now,
        answered_by: None,
        unavailable: None,
    };
    std::fs::write(
        gwt_core::paths::gwt_home().join("pm-peer-messages.json"),
        "{",
    )
    .unwrap();
    conversation::peer_message_arrived(&answer).unwrap();
    assert_eq!(deliver()[0].0, fixture.key("a"));
}

/// FR-027: a PM that works on and on is told once in a turn who waits for it.
#[test]
fn a_busy_pm_is_told_once_in_a_turn_that_something_waits() {
    let fixture = Fixture::on(&["a"]);
    let pm = fixture.pm("a");
    let after = |minutes: i64| UtcTimestamp::now() + time::Duration::minutes(minutes);
    let told = |minutes| conversation::keeps_waiting(&pm, after(minutes)).unwrap();
    begin_turn(&pm, "pm-a", "Start").unwrap();
    assert_eq!(told(9), None, "nothing waits");

    fixture.said("And hurry");
    conversation::forward(Vec::new(), vec![fixture.to("a")], |_| false).unwrap();
    assert_eq!(told(1), None, "it has only just come");
    let text = told(9).unwrap();
    assert!(text.contains("1 waiting for you, the owner's words among them"));
    assert!(text.contains("in the background"));
    assert_eq!(told(10), None);
    assert_eq!(
        conversation::keeps_waiting(&Role::Overall, after(9)).unwrap(),
        None,
        "it waits for the other PM"
    );

    begin_turn(&pm, "pm-a", "Go on").unwrap();
    assert!(told(9).is_some(), "it still waits in the next turn");
    deliver();
    begin_turn(&pm, "pm-a", "And hurry").unwrap();
    assert_eq!(told(9), None);
}

#[test]
fn the_owners_words_go_first_and_a_notice_waits_once() {
    let fixture = Fixture::on(&["a"]);
    conversation::report_outcome(&fixture.key("a"), Vec::new(), "One").unwrap();
    conversation::report_outcome(&fixture.key("a"), Vec::new(), "Two").unwrap();
    conversation::say("Hello", None).unwrap();
    assert!(delivery::owner_waits_for(&home()));
    let sent = deliver();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].1, "Hello\r");
    assert!(!delivery::owner_waits_for(&home()));
}

#[test]
fn a_new_session_learns_what_is_open_and_what_was_said_last() {
    let fixture = Fixture::on(&["a", "b"]);
    let open = fixture.said("Plan the release");
    conversation::forward(Vec::new(), vec![fixture.to("a")], |_| false).unwrap();
    conversation::summarize(&fixture.key("a"), Some(7), "Waits for the review").unwrap();
    let overall = conversation::resume_context(&Role::Overall, PM).unwrap();
    assert!(overall.contains(&format!("Not answered yet: owner message {open}")));
    assert!(overall.contains("theme #7"));
    assert!(overall.contains("Plan the release"));

    let project = conversation::resume_context(&fixture.pm("a"), "pm-a").unwrap();
    assert!(project.contains(&open));
    let other = conversation::resume_context(&fixture.pm("b"), "pm-b").unwrap();
    assert!(!other.contains(&open), "one PM never gets another's talk");
}

#[test]
fn what_does_not_fit_is_counted_and_not_cut() {
    let fixture = Fixture::on(&["a"]);
    let long = "x".repeat(4000);
    for _ in 0..3 {
        begin_turn(&fixture.pm("a"), "pm-a", "Go on").unwrap();
        answer(&fixture.pm("a"), "pm-a", &long);
    }
    let context = conversation::resume_context(&fixture.pm("a"), "pm-a").unwrap();
    assert_eq!(context.matches(&long).count(), 1);
    assert!(context.contains("2 more did not fit here"));
    let context = begin_turn(&Role::Overall, PM, "Status?").unwrap().unwrap();
    assert_eq!(context.matches(&long).count(), 1);
    assert!(context.contains("2 more did not fit here"));
    // The rest comes by itself, the oldest first, and nothing comes twice.
    answer(&Role::Overall, PM, "One.");
    for left in ["1 more did not fit here", "Owner"] {
        let prompt = deliver().remove(0).1;
        let context = begin_turn(&Role::Overall, PM, &prompt).unwrap().unwrap();
        assert_eq!(context.matches(&long).count(), 1);
        assert_eq!(context.contains("did not fit"), left != "Owner");
        answer(
            &Role::Overall,
            PM,
            gwt_skills::pm_guidance::REPORTS_ONLY_RESPONSE,
        );
    }
    assert!(deliver().is_empty());
}

#[test]
fn a_summary_is_old_once_something_came_after_it() {
    let fixture = Fixture::on(&["a"]);
    let stale = || {
        let conversation = record::conversation().unwrap();
        let summary = conversation.summaries.values().next().unwrap();
        conversation.is_stale(summary)
    };
    let summarize = || conversation::summarize(&fixture.key("a"), None, "Quiet").unwrap();
    summarize();
    assert!(!stale());
    conversation::report_outcome(&fixture.key("a"), Vec::new(), "Broken").unwrap();
    assert!(stale());

    // Written while answering, it already has what the answer says.
    begin_turn(&fixture.pm("a"), "pm-a", "Fix it").unwrap();
    summarize();
    answer(&fixture.pm("a"), "pm-a", "Fixed.");
    assert!(!stale());
}

#[test]
fn a_damaged_line_costs_only_itself() {
    let _fixture = Fixture::on(&["a"]);
    conversation::say("First", None).unwrap();
    let path = directory().join("conversation.jsonl");
    let mut bytes = std::fs::read(&path).unwrap();
    bytes.extend_from_slice(b"{\"kind\":\"message\",\"id\":");
    std::fs::write(&path, bytes).unwrap();
    conversation::say("Second", None).unwrap();
    let page = conversation::read_page(None, 1).unwrap();
    assert_eq!(page.unreadable, 1);
    assert_eq!(page.messages[0].text, "Second");
    let earlier = conversation::read_page(page.before.as_deref(), 1).unwrap();
    assert_eq!(earlier.messages[0].text, "First");
    assert_eq!(earlier.before, None);
}

#[test]
fn a_prompt_only_a_hook_reported_is_passed_on_with_proof() {
    let fixture = Fixture::on(&["a"]);
    begin_turn(&Role::Overall, PM, "Publish it").unwrap();
    let to = || vec![fixture.to("a")];
    let refused = conversation::forward(Vec::new(), to(), |_| false).unwrap_err();
    assert_eq!(refused.kind(), io::ErrorKind::PermissionDenied);
    assert!(deliver().is_empty());
    conversation::forward(Vec::new(), to(), |text| text == "Publish it").unwrap();
    assert_eq!(deliver().len(), 1);
}

/// mobile-remote-access FR-008: a phone does nothing any more once its access
/// was ended, also not with words that still wait for a PM.
#[test]
fn words_of_a_phone_whose_access_ended_reach_no_pm() {
    let _fixture = Fixture::on(&["a"]);
    let phone = |id: &str, allowed: bool| delivery::FromPhone {
        device_id: id.into(),
        still_allowed: Box::new(move || allowed),
    };
    let ended = delivery::hold("a", "From the lost phone", Some(&phone("lost", true))).unwrap();
    delivery::hold("a", "From my phone", Some(&phone("mine", true))).unwrap();
    delivery::hold("a", "From the computer", None).unwrap();
    delivery::end_phone("lost").unwrap();
    // One that was on its way when the access ended is not kept either.
    let late = delivery::hold("a", "Too late", Some(&phone("lost", false))).unwrap_err();
    assert_eq!(late.kind(), io::ErrorKind::PermissionDenied);

    let texts = |held: Vec<delivery::Held>| -> Vec<(String, bool)> {
        held.into_iter()
            .map(|held| (held.text, held.access_ended))
            .collect()
    };
    assert_eq!(
        texts(delivery::held().unwrap().remove("a").unwrap()),
        [
            ("From the lost phone".to_owned(), true),
            ("From my phone".to_owned(), false),
            ("From the computer".to_owned(), false),
        ],
        "the person still sees them"
    );
    let due = delivery::due_in_channels(UtcTimestamp::now()).unwrap();
    let prompts: Vec<_> = due
        .waiting
        .iter()
        .map(|delivery| delivery.prompt().unwrap())
        .collect();
    assert_eq!(prompts, ["From my phone\r", "From the computer\r"]);
    assert_eq!(delivery::claim(&ended.id, "pm-a").unwrap(), None);
    conversation::cancel_held(&ended.id).unwrap();
    assert_eq!(delivery::held().unwrap()["a"].len(), 2);
}

#[test]
fn each_message_is_answered_once_and_by_its_own_turn() {
    let fixture = Fixture::on(&["a"]);
    let send = |text: &str| {
        let id = conversation::say(text, None).unwrap().id;
        conversation::forward(vec![id.clone()], vec![fixture.to("a")], |_| false).unwrap();
        id
    };
    let to_a = || {
        let mut waiting = delivery::waiting().unwrap().into_iter();
        let next = waiting.find(|entry| entry.to == fixture.key("a"));
        let handed = delivery::claim(&next.unwrap().id, "pm-a").unwrap().unwrap();
        handed.prompt().unwrap()
    };
    // The same words twice, and words that are part of others.
    let ids = [
        send("Go on"),
        send("Go on"),
        send("Fix login and logout"),
        send("Fix login"),
    ];
    let mut prompt = to_a();
    for (index, id) in ids.iter().enumerate() {
        begin_turn(&fixture.pm("a"), "pm-a", &prompt).unwrap();
        // The next one is typed in while the PM works; the provider keeps it.
        if index + 1 < ids.len() {
            prompt = to_a();
        }
        answer(&fixture.pm("a"), "pm-a", &format!("Answer {index}"));
        let conversation = record::conversation().unwrap();
        let outcome = conversation.outcomes.last().unwrap();
        assert_eq!(outcome.answers, std::slice::from_ref(id), "{index}");
        assert_eq!(outcome.text, format!("Answer {index}"));
    }
}

#[test]
fn prompts_a_provider_joined_are_told_apart() {
    let fixture = Fixture::on(&["a"]);
    let ids = ["Go on", "Go on"].map(|text| {
        let id = conversation::say(text, None).unwrap().id;
        conversation::forward(vec![id.clone()], vec![fixture.to("a")], |_| false).unwrap();
        id
    });
    deliver();
    begin_turn(&fixture.pm("a"), "pm-a", "Go on\nAnd hurry\nGo on").unwrap();
    answer(&fixture.pm("a"), "pm-a", "Done.");
    let outcome = record::conversation().unwrap().outcomes[0].clone();
    assert_eq!(outcome.answers, ids);
    assert_eq!(outcome.asked.as_deref(), Some("And hurry"));
}

#[test]
fn a_message_moved_away_and_back_is_not_taken_back() {
    let fixture = Fixture::on(&["a", "b"]);
    let id = fixture.said("Make it faster");
    conversation::forward(Vec::new(), vec![fixture.to("a")], |_| false).unwrap();
    let prompt = deliver().remove(0).1;
    begin_turn(&fixture.pm("a"), "pm-a", &prompt).unwrap();
    conversation::move_message(&id, vec![fixture.key("b")]).unwrap();
    conversation::move_message(&id, vec![fixture.key("a")]).unwrap();
    assert!(deliver().is_empty(), "a has it, and b never got it");
}

#[test]
fn a_message_taken_back_while_it_is_handed_out_is_not_typed_in() {
    let _fixture = Fixture::on(&["a"]);
    let said = conversation::say("Delete it", None).unwrap();
    let seen = delivery::waiting().unwrap().remove(0);
    conversation::cancel(&said.id).unwrap();
    assert_eq!(delivery::claim(&seen.id, PM).unwrap(), None);

    // Handed out first, the PM is told.
    let said = conversation::say("Delete it", None).unwrap();
    let seen = delivery::waiting().unwrap().remove(0);
    assert!(delivery::claim(&seen.id, PM).unwrap().is_some());
    assert_eq!(delivery::claim(&seen.id, PM).unwrap(), None, "only once");
    conversation::cancel(&said.id).unwrap();
    assert!(deliver()[0].1.contains("took back message"));
}

#[test]
fn a_queue_that_lost_a_message_gets_it_back_from_the_record() {
    let _fixture = Fixture::on(&["a"]);
    conversation::say("Hello", None).unwrap();
    std::fs::remove_file(directory().join("deliveries.json")).unwrap();
    let due = delivery::due(UtcTimestamp::now()).unwrap();
    assert_eq!(due.waiting[0].prompt().unwrap(), "Hello\r");
}

#[test]
fn what_a_pm_never_began_on_is_handed_out_again() {
    let _fixture = Fixture::on(&["a"]);
    conversation::say("Hello", None).unwrap();
    deliver();
    let now = UtcTimestamp::now();
    let later = UtcTimestamp::from_unix_seconds(now.timestamp() + 600).unwrap();
    assert!(delivery::due(now).unwrap().unseen.is_empty());
    let unseen = delivery::due(later).unwrap().unseen;
    delivery::release(&unseen[0].id, true).unwrap();
    assert_eq!(deliver().len(), 1);
    // A PM that reports nothing does not get the same words forever.
    assert!(delivery::due(later).unwrap().unseen.is_empty());

    // A new session has nothing of what the old one was handed.
    conversation::resume_context(&Role::Overall, "another").unwrap();
    assert_eq!(delivery::waiting().unwrap().len(), 1);
}

#[test]
fn the_theme_of_an_answer_can_be_recorded_after_it() {
    let fixture = Fixture::on(&["a"]);
    let id = fixture.said("Plan the release");
    conversation::forward(Vec::new(), vec![fixture.to("a")], |_| false).unwrap();
    let prompt = deliver().remove(0).1;
    begin_turn(&fixture.pm("a"), "pm-a", &prompt).unwrap();
    answer(&fixture.pm("a"), "pm-a", "Planned.");
    conversation::note_theme(&fixture.key("a"), 7, "Plan the release").unwrap();
    assert_eq!(message(&id).sent_to[0].theme, Some(7));
}

#[test]
fn a_theme_shows_beside_the_message_that_asked_for_it() {
    let fixture = Fixture::on(&["a"]);
    let theme = |id: &str| message(id).sent_to[0].theme;
    let send = |text: &str| {
        let id = fixture.said(text);
        conversation::forward(Vec::new(), vec![fixture.to("a")], |_| false).unwrap();
        (id, deliver().remove(0).1)
    };
    let note = |theme: u64, original: &str| {
        conversation::note_theme(&fixture.key("a"), theme, original).unwrap()
    };
    let (first, first_prompt) = send("Plan the release");
    begin_turn(&fixture.pm("a"), "pm-a", &first_prompt).unwrap();
    let (second, second_prompt) = send("Add a search");
    begin_turn(&fixture.pm("a"), "pm-a", &second_prompt).unwrap();

    // Two in one turn.
    note(7, "Plan the release");
    assert_eq!((theme(&first), theme(&second)), (Some(7), None));
    note(8, "Add a search");
    assert_eq!((theme(&first), theme(&second)), (Some(7), Some(8)));

    // One that waited for its theme until a later turn.
    answer(&fixture.pm("a"), "pm-a", "Both are planned.");
    let (third, third_prompt) = send("Pick a color");
    begin_turn(&fixture.pm("a"), "pm-a", &third_prompt).unwrap();
    note(9, "Plan the release");
    assert_eq!((theme(&first), theme(&third)), (Some(9), None));

    // Words typed to the PM itself stand beside no message of Home.
    note(10, "Rename it");
    assert_eq!(theme(&third), None);
    // A provider can join several into one.
    note(11, "Pick a color\nand hurry");
    assert_eq!((theme(&second), theme(&third)), (Some(8), Some(11)));
}

#[test]
fn a_projects_pm_is_told_the_rules_once_per_session() {
    let fixture = Fixture::on(&["a"]);
    let told = |session: &str| {
        begin_turn(&fixture.pm("a"), session, "Hi")
            .unwrap()
            .unwrap()
            .contains("# The overall PM")
    };
    assert!(told("pm-a"), "it was running when the switch was turned on");
    assert!(!told("pm-a"));
    let resumed = conversation::resume_context(&fixture.pm("a"), "next").unwrap();
    assert!(resumed.contains("# The overall PM"));
    assert!(!told("next"));
}
