use super::*;
use crate::execution_environments::{
    companies::{key_for_launch, keys, started_tool, tool_of, tool_of_session},
    load_for_work,
    model_servers::OwnWork,
    mutate, set_account_used, tool_name,
};

/// Save local models as the accounts screen would, and an account for each of
/// `tools`. Each is its id, its model, the work it takes and why it is stopped.
pub(crate) fn computer_with(
    home: &tempfile::TempDir,
    tools: &[&str],
    locals: &[(&str, &str, OwnWork, Option<&str>)],
) -> gwt_core::test_support::ScopedGwtHome {
    let scoped = gwt_core::test_support::ScopedGwtHome::set(home.path());
    let servers: Vec<_> = locals
        .iter()
        .map(|(id, model, own_work, stopped)| {
            let mut server = serde_json::json!({
                "id": id, "name": "desk", "address": "http://127.0.0.1:9",
                "model": model, "models": [model], "formats": ["anthropic_messages"],
            });
            // The first choice is not written, so files of before read as it.
            if *own_work != OwnWork::default() {
                server["own_work"] = serde_json::to_value(own_work).unwrap();
            }
            if let Some(why) = stopped {
                server["stopped"] = (*why).into();
                server["has_answered"] = true.into();
            }
            server
        })
        .collect();
    let file = model_servers::path();
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let saved = serde_json::json!({"schema_version": 1, "servers": servers});
    std::fs::write(file, saved.to_string()).unwrap();
    mutate(|store| {
        for tool in tools {
            store.register_account(tool);
        }
        Ok(())
    })
    .unwrap();
    scoped
}

pub(crate) const DESK: &str = "model-server-desk";

fn tools() -> Vec<String> {
    let store = load_for_work().unwrap().without_accounts_off();
    store
        .accounts
        .into_iter()
        .map(|account| account.tool)
        .collect()
}

/// tools-and-accounts FR-057.
#[test]
fn a_local_model_takes_easy_work_until_the_person_says_otherwise() {
    use crate::launch_wizard::model_ranks::{level_unavailable, model_for, RankedModel};
    use Proficiency::{Level1, Level2, Level3};
    let home = tempfile::tempdir().unwrap();
    let _home = computer_with(
        &home,
        &["claude"],
        &[(DESK, "qwen3-coder", OwnWork::Level1, None)],
    );
    let takes = || {
        [Level1, Level2, Level3]
            .map(|level| model_for(DESK, level) == RankedModel::Model("qwen3-coder".into()))
    };
    assert_eq!(tools(), ["claude", DESK]);
    assert_eq!(takes(), [true, false, false]);
    assert!(level_unavailable(DESK, Level2)
        .unwrap()
        .contains("Local model desk"));

    model_servers::choose_own_work(DESK, OwnWork::Level2).unwrap();
    assert_eq!(takes(), [true, true, false]);
    model_servers::choose_own_work(DESK, OwnWork::Level3).unwrap();
    assert_eq!(takes(), [true, true, true]);
    assert_eq!(keys(), [DESK]);

    // Kept for what the person starts, it is no tool of work, nor is one that
    // is turned off.
    model_servers::choose_own_work(DESK, OwnWork::Asked).unwrap();
    assert_eq!(takes(), [false; 3]);
    assert_eq!(tools(), ["claude"]);
    assert!(keys().is_empty());
    model_servers::choose_own_work(DESK, OwnWork::Level1).unwrap();
    set_account_used(DESK, false).unwrap();
    assert_eq!(tools(), ["claude"]);
}

/// Without a local model nothing is different.
#[test]
fn a_computer_without_a_local_model_has_the_tools_it_had() {
    let home = tempfile::tempdir().unwrap();
    let _home = computer_with(&home, &["claude", "codex"], &[]);
    assert_eq!(tools(), ["claude", "codex"]);
    assert_eq!(tool_of("claude", Some("sonnet")), "claude");
    assert!(!one_is_stopped(Proficiency::Level1, |_| true));
}

/// A server can name its models like the maker of the tool does, and two
/// servers can have the same model.
#[test]
fn a_launch_names_the_server_and_not_its_model() {
    let other = "model-server-shelf";
    let home = tempfile::tempdir().unwrap();
    let _home = computer_with(
        &home,
        &["codex"],
        &[
            (DESK, "sonnet", OwnWork::Level1, None),
            (other, "sonnet", OwnWork::Level1, None),
        ],
    );
    let store = load_for_work().unwrap();
    // It speaks what Claude Code needs, so Codex does not run on it.
    assert_eq!(started_tool(&store, DESK), "claude");
    assert_eq!(tool_of("claude", Some("sonnet")), "claude");
    for id in [DESK, other] {
        assert_eq!(tool_of("claude", Some(id)), id);
        let key = key_for_launch("claude", Some(id), None);
        assert_eq!(key.as_deref(), Some(id));
        assert_eq!(model_name(id), "sonnet");
    }
    assert_eq!(key_for_launch("claude", Some("sonnet"), None), None);
    set_account_used(other, false).unwrap();
    assert_eq!(key_for_launch("claude", Some(other), None), None);

    let mut session =
        gwt_agent::Session::new("/tmp/repo", "work/issue-1", gwt_agent::AgentId::ClaudeCode);
    assert!(!runs(&session));
    session.execution_account = Some(gwt_agent::ExecutionAccount::model_server(DESK));
    assert!(runs(&session));
    assert_eq!(tool_of_session(&session), DESK);
}

/// tools-and-accounts FR-058.
#[test]
fn a_stopped_local_model_takes_no_work_and_says_why() {
    use crate::launch_wizard::model_ranks::level_unavailable;
    let home = tempfile::tempdir().unwrap();
    let _home = computer_with(
        &home,
        &["claude"],
        &[(DESK, "qwen3-coder", OwnWork::Level1, None)],
    );
    struct NoKeys;
    impl crate::github_apps::keys::SecretStore for NoKeys {
        fn put(&self, _: &str, _: &str) -> Result<(), String> {
            unreachable!("nothing is saved")
        }
        fn get(&self, _: &str) -> Result<Option<String>, String> {
            unreachable!("it has no key")
        }
        fn delete(&self, _: &str) -> Result<(), String> {
            unreachable!("nothing is deleted")
        }
    }
    // The port 9 of this computer answers nobody.
    model_servers::look_at_local_models(&NoKeys);
    let why = level_unavailable(DESK, Proficiency::Level1).expect("stopped");
    assert!(why.contains("local model desk does not answer"), "{why}");
    assert!(why.contains(STARTS_AFTER), "{why}");
    // It never answered since it takes work, so it holds nothing back.
    assert!(!one_is_stopped(Proficiency::Level1, |_| true));
    let server = || model_servers::list().unwrap().remove(0);
    model_servers::note_answer(&server(), None);
    assert_eq!(level_unavailable(DESK, Proficiency::Level1), None);
    model_servers::look_at_local_models(&NoKeys);
    assert!(one_is_stopped(Proficiency::Level1, |_| true));
    assert!(!one_is_stopped(Proficiency::Level2, |_| true), "too hard");
    assert!(!one_is_stopped(Proficiency::Level1, |id| id != DESK));
    let refused = crate::scheduler::no_agent_ready_refusal(&why);
    assert!(refused.contains(&why));

    assert_eq!(tool_name(DESK), "Local model desk");
    assert_eq!(
        tool_name("model-server-gone"),
        "A local model that was deleted"
    );
}

/// tools-and-accounts FR-059.
#[test]
fn interrupted_work_goes_on_on_the_same_local_model() {
    use crate::work_results::{record_start, ChosenBy, ToolChoice, WorkStart};
    let home = tempfile::tempdir().unwrap();
    let _home = computer_with(
        &home,
        &["claude"],
        &[(DESK, "qwen3-coder", OwnWork::Level1, None)],
    );
    let project = home.path().join("repo");
    std::fs::create_dir_all(&project).unwrap();
    let mut session =
        gwt_agent::Session::new(&project, "work/issue-1", gwt_agent::AgentId::ClaudeCode);
    let mut prefs = crate::scheduler::SchedulerPrefs::default();
    let easy = crate::scheduler::IssueWorkSettingsChange {
        level: Some(Proficiency::Level1),
        ..Default::default()
    };
    for issue in [1, 2] {
        let by = crate::scheduler::WorkSettingsAuthor::Pm;
        prefs
            .set_issue_work_settings(issue, easy.clone(), by)
            .unwrap();
    }
    let start = |issue: u64, by: ChosenBy| {
        let start = WorkStart {
            tool: DESK,
            model: None,
            kind: None,
            level: None,
            sent_back: false,
            limited: Vec::new(),
            queued_at: None,
            chosen: Some(ToolChoice {
                by,
                reason: None,
                chances: Default::default(),
            }),
        };
        record_start(&project, issue, start).unwrap();
    };
    start(1, ChosenBy::Draw);
    start(2, ChosenBy::Hand);
    let goes_on = |session: &gwt_agent::Session, prefs: &crate::scheduler::SchedulerPrefs| {
        [1, 2].map(|issue| super::goes_on(session, &project, issue, prefs))
    };
    assert_eq!(goes_on(&session, &prefs), [false; 2], "it runs on a plan");
    session.execution_account = Some(gwt_agent::ExecutionAccount::model_server(DESK));
    assert_eq!(goes_on(&session, &prefs), [true; 2]);

    // Work gwt gave it does not wait for one that is stopped or takes none any
    // more. What the person gave it is told to no one else.
    model_servers::note_answer(&server(DESK).unwrap(), Some("stopped".into()));
    assert_eq!(goes_on(&session, &prefs), [false, true]);
    model_servers::note_answer(&server(DESK).unwrap(), None);
    model_servers::choose_own_work(DESK, OwnWork::Asked).unwrap();
    assert_eq!(goes_on(&session, &prefs), [false, true]);
    model_servers::choose_own_work(DESK, OwnWork::Level1).unwrap();
    set_account_used(DESK, false).unwrap();
    assert_eq!(goes_on(&session, &prefs), [false, true]);

    // Issue 3 has no record, as after an update.
    assert!(super::goes_on(&session, &project, 3, &prefs));

    // The same for a new conversation, whoever started the last one there.
    set_account_used(DESK, true).unwrap();
    let kept = |prefs: &crate::scheduler::SchedulerPrefs| {
        [1, 2].map(|issue| kept_on(&project, issue, prefs))
    };
    assert_eq!(kept(&prefs), [None, Some(DESK.to_string())]);
    start(2, ChosenBy::OnlyOne);
    assert_eq!(kept(&prefs), [None, Some(DESK.to_string())]);
    assert_eq!(kept_work(DESK, 2, &prefs), KeptWork::StartsThere);
    model_servers::note_answer(&server(DESK).unwrap(), Some("It is off.".into()));
    assert_eq!(
        kept_work(DESK, 2, &prefs),
        KeptWork::Waits(kept_wait_reason("It is off."))
    );
    model_servers::choose_own_work(DESK, OwnWork::Asked).unwrap();
    let KeptWork::IsThePersons(why) = kept_work(DESK, 2, &prefs) else {
        panic!("gwt gives it no work");
    };
    assert!(why.contains("the local model desk"), "{why}");

    // Until somebody names another tool for it.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let named = crate::scheduler::IssueWorkSettingsChange {
        tool: Some("claude".into()),
        ..Default::default()
    };
    let by = crate::scheduler::WorkSettingsAuthor::Person;
    prefs.set_issue_work_settings(2, named, by).unwrap();
    assert_eq!(kept(&prefs), [None, None]);
    assert_eq!(goes_on(&session, &prefs), [false, false]);
}

/// tools-and-accounts FR-057: work is not made easier for a local model.
#[test]
fn a_local_model_alone_takes_no_harder_work() {
    use crate::launch_wizard::model_ranks::first_level_offered;
    let home = tempfile::tempdir().unwrap();
    let _home = computer_with(
        &home,
        &["claude"],
        &[(DESK, "qwen3-coder", OwnWork::Level1, None)],
    );
    for level in [Proficiency::Level1, Proficiency::Level3] {
        assert_eq!(first_level_offered(&[DESK.into()], level), level);
    }
}
