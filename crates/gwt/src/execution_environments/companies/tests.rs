use super::*;
use crate::execution_environments::{load, load_for_work, model_servers, mutate, set_account_used};

/// Save keys of other companies as the accounts screen would, and an account
/// for each of `tools`. Each key is its id, its company and whether the person
/// turned it on since gwt starts work with it by itself.
pub(crate) fn computer_with(
    home: &tempfile::TempDir,
    tools: &[&str],
    keys: &[(&str, &str, bool)],
) -> gwt_core::test_support::ScopedGwtHome {
    let scoped = gwt_core::test_support::ScopedGwtHome::set(home.path());
    let servers: Vec<_> = keys
        .iter()
        .map(|(id, company, on)| {
            let mut server = serde_json::json!({
                "id": id, "name": format!("{company} …1234"), "company": company,
                "key_end": "1234", "model": "glm-5.4", "models": ["glm-5.4", "glm-5.3"],
            });
            if *on {
                server["takes_work"] = true.into();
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

const KEY: (&str, &str, bool) = ("model-server-key", "zai", true);

fn session_on(account: Option<&str>) -> Session {
    let mut session = Session::new("/tmp/repo", "work/issue-1", gwt_agent::AgentId::ClaudeCode);
    session.execution_account = account.map(gwt_agent::ExecutionAccount::model_server);
    session
}

/// tools-and-accounts FR-042 and FR-043.
#[test]
fn a_key_counts_as_a_tool_of_its_own_once_it_may_take_work() {
    let home = tempfile::tempdir().unwrap();
    let old = ("model-server-old", "deepseek", false);
    let _home = computer_with(&home, &["claude"], &[KEY, old]);
    let tools = || -> Vec<String> {
        let store = load_for_work().unwrap();
        let store = store.without_accounts_off();
        store
            .accounts
            .into_iter()
            .map(|account| account.tool)
            .collect()
    };
    assert_eq!(tools(), ["claude", "company-zai"]);
    let saved = load().unwrap();
    assert_eq!(saved.accounts.len(), 1, "nothing of a key is saved here");

    // A key from an earlier gwt starts nothing until the person turns it on.
    set_account_used("model-server-old", true).unwrap();
    assert_eq!(tools(), ["claude", "company-zai", "company-deepseek"]);
    set_account_used("model-server-key", false).unwrap();
    assert_eq!(tools(), ["claude", "company-deepseek"]);
}

/// tools-and-accounts FR-046.
#[test]
fn the_model_decides_that_work_goes_to_another_company() {
    let home = tempfile::tempdir().unwrap();
    let _home = computer_with(&home, &["claude"], &[KEY]);
    // The newer of the two models of the key that the table has.
    let level_1 = model_for(OtherCompany::ZAi, Proficiency::Level1);
    assert_eq!(level_1.as_deref(), Some("glm-5.4"));
    assert_eq!(model_for(OtherCompany::ZAi, Proficiency::Level2), None);
    assert_eq!(model_for(OtherCompany::DeepSeek, Proficiency::Level1), None);

    assert_eq!(tool_of("claude", Some("glm-5.3")), "company-zai");
    assert_eq!(tool_of("claude", Some("sonnet")), "claude");
    assert_eq!(tool_of("claude", None), "claude");
    assert_eq!(tool_of("grok", Some("glm-5.3")), "grok");
    let key = |model| key_for_launch("claude", Some(model), None);
    assert_eq!(key("glm-5.3").as_deref(), Some("model-server-key"));
    assert_eq!(key("opus"), None);

    assert_eq!(tool_of_session(&session_on(None)), "claude");
    let on_key = session_on(Some("model-server-key"));
    assert_eq!(tool_of_session(&on_key), "company-zai");
    let on_a_local_model = session_on(Some("model-server-desk"));
    assert_eq!(tool_of_session(&on_a_local_model), "claude");
}

#[test]
fn work_done_with_a_key_stays_the_work_of_its_company() {
    let home = tempfile::tempdir().unwrap();
    let _home = computer_with(&home, &["claude"], &[("model-server-key", "zai", false)]);
    let worked = |agent, model| tool_that_worked(agent, Some(model));
    for _ in ["the key is off", "the key is deleted"] {
        assert_eq!(tool_of("claude", Some("glm-5.3")), "claude");
        assert_eq!(worked("claude", "glm-5.3"), "company-zai");
        assert_eq!(worked("codex", "kimi-k3.1-pro"), "company-moonshot");
        assert_eq!(worked("claude", "opus"), "claude");
        assert_eq!(worked("grok", "grok-4.7"), "grok");
        let _ = std::fs::remove_file(model_servers::path());
    }
}

#[test]
fn a_key_runs_on_a_tool_this_computer_has() {
    let home = tempfile::tempdir().unwrap();
    let _home = computer_with(&home, &["codex"], &[KEY]);
    let store = load_for_work().unwrap();
    assert_eq!(started_tool(&store, "company-zai"), "codex");
    assert_eq!(started_tool(&store, "grok"), "grok");
    let notice = switch_notice("codex", "company-zai");
    assert!(notice.contains("from codex to Z.ai GLM"), "{notice}");
    assert!(notice.contains("a new conversation"), "{notice}");
}
