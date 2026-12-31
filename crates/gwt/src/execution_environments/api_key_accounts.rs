//! Accounts of a tool that pay by use with an API key of its maker (the
//! tools-and-accounts specification, FR-023).
//!
//! The person chooses "API key" when adding the account, and that is the
//! consent to pay: from then on the account stands in the order like any
//! other. An API key gwt merely finds on the computer never becomes one.

use std::{io, path::Path};

use gwt_ai::{check_api_key, EndpointProblem, KeyService};

use super::{adopt_default_accounts, load, mutate, tool_command, Account};
use crate::{
    account_homes,
    github_apps::keys::{self, SecretStore},
};

/// The service whose API keys `tool` takes.
pub fn service_for(tool: &str) -> Option<KeyService> {
    match tool_command(tool)?.as_str() {
        "claude" => Some(KeyService::Anthropic),
        "codex" => Some(KeyService::OpenAi),
        _ => None,
    }
}

/// Why no API key can be added for `tool` on this computer, if so.
pub fn refusal(tool: &str) -> Option<String> {
    if service_for(tool).is_none() {
        return Some("This tool does not take an API key in gwt.".into());
    }
    store_refusal()
}

/// Why this computer cannot keep any API key, if so.
pub fn store_refusal() -> Option<String> {
    keys::unavailable().map(|_| {
        "This computer has no credential store that gwt can use, so an API key cannot be saved here."
            .into()
    })
}

/// Adds an account that uses `key`, after the service took the key.
pub fn add(keys: &dyn SecretStore, tool: &str, key: &str) -> io::Result<Account> {
    add_checked(keys, tool, key, check_api_key)
}

fn add_checked(
    keys: &dyn SecretStore,
    tool: &str,
    key: &str,
    check: impl FnOnce(KeyService, &str) -> Result<(), EndpointProblem>,
) -> io::Result<Account> {
    let (tool, service) = tool_command(tool)
        .zip(service_for(tool))
        .ok_or_else(|| io::Error::other("This tool does not take an API key in gwt."))?;
    let key = key.trim();
    check(service, key).map_err(io::Error::other)?;
    let end: String = key[key.len().saturating_sub(4)..].to_owned();
    for account in load()?.accounts {
        if account.tool == tool
            && account.api_key_end.as_deref() == Some(end.as_str())
            && key_of(keys, &account.id).is_ok_and(|saved| saved.as_deref() == Some(key))
        {
            return Err(io::Error::other(format!(
                "This key is already added as {}.",
                account.name
            )));
        }
    }
    // A sign-in the tool already has comes first in the order.
    adopt_default_accounts(&[&tool])?;
    let mut created = None;
    let result = mutate(|store| {
        let added = store.add_pool_account(&tool)?;
        created = Some(added.id.clone());
        let home = added.credential_home.as_deref().unwrap_or_default();
        account_homes::note_api_key(Path::new(home))?;
        keys.put(&stored_as(&added.id), key)
            .map_err(io::Error::other)?;
        let account = store
            .accounts
            .iter_mut()
            .find(|account| account.id == added.id)
            .expect("just added account");
        account.name = default_name(&tool, &end);
        account.api_key_end = Some(end.clone());
        let account = account.clone();
        store.use_last(&account.id);
        store.let_running_work_take(&account.id);
        Ok(account)
    });
    if let (Err(_), Some(id)) = (&result, &created) {
        let _ = remove_key(keys, id);
        let _ = account_homes::remove(&tool, id);
    }
    result.map(|(_, account)| account)
}

/// What gwt calls the account of a key until the person renames it.
pub(super) fn default_name(tool: &str, end: &str) -> String {
    service_for(tool).map_or_else(
        || format!("…{end}"),
        |service| format!("{} …{end}", service.name()),
    )
}

/// The key of an account, for the start of a session.
pub fn key_of(keys: &dyn SecretStore, account_id: &str) -> Result<Option<String>, String> {
    keys.get(&stored_as(account_id))
}

/// Forgets the key of a deleted account.
pub(crate) fn remove_key(keys: &dyn SecretStore, account_id: &str) -> Result<(), String> {
    keys.delete(&stored_as(account_id))
}

/// Model servers keep their keys in the same place, under other names.
fn stored_as(account_id: &str) -> String {
    format!("account-{account_id}")
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, collections::HashMap};

    use super::*;

    const KEY: &str = "sk-ant-fixture-000000001234";

    #[derive(Default)]
    pub(super) struct Keys {
        saved: RefCell<HashMap<String, String>>,
        broken: bool,
    }

    impl SecretStore for Keys {
        fn put(&self, name: &str, secret: &str) -> Result<(), String> {
            if self.broken {
                return Err("The credential store is locked.".into());
            }
            self.saved.borrow_mut().insert(name.into(), secret.into());
            Ok(())
        }
        fn get(&self, name: &str) -> Result<Option<String>, String> {
            Ok(self.saved.borrow().get(name).cloned())
        }
        fn delete(&self, name: &str) -> Result<(), String> {
            self.saved.borrow_mut().remove(name);
            Ok(())
        }
    }

    fn taken(_: KeyService, _: &str) -> Result<(), EndpointProblem> {
        Ok(())
    }

    #[test]
    fn an_added_key_is_an_account_whose_key_is_only_in_the_credential_store() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        crate::bypass_notice::accept_in_claude_code(home.path());
        let keys = Keys::default();
        let account = add_checked(&keys, "claude", &format!(" {KEY}\n"), taken).unwrap();
        assert_eq!(account.name, "Anthropic …1234");
        assert!(!account.has_given_name(), "gwt made this name");
        assert_eq!(key_of(&keys, &account.id).unwrap().as_deref(), Some(KEY));
        assert!(account_homes::pool_sign_in(&account).is_some());
        assert!(account_homes::pool_login_refusal(&account).is_some());
        let store = load().unwrap();
        assert!(store.has_signed_in_managed_account("claude"));
        assert_eq!(
            store.accounts_without_extra_charge("claude"),
            [account.id.as_str()],
            "adding it was the consent"
        );
        let mut folders = vec![home.path().to_owned()];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap() {
                let entry = entry.unwrap();
                if entry.file_type().unwrap().is_dir() {
                    folders.push(entry.path());
                } else if let Ok(text) = std::fs::read(entry.path()) {
                    assert!(!String::from_utf8_lossy(&text).contains(KEY));
                }
            }
        }
        let again = add_checked(&keys, "claude", KEY, taken).unwrap_err();
        assert!(again.to_string().contains("Anthropic …1234"));
    }

    /// The list, the Project Manager, new work and a limit have one order
    /// (tools-and-accounts AC-023).
    fn all_agree(expected: &[String]) {
        let store = load().unwrap();
        assert_eq!(store.account_order(&[]), expected, "the list");
        let places = crate::pm_registry::project_manager_places(
            &store,
            "codex",
            &std::collections::BTreeMap::new(),
        );
        let places: Vec<_> = places.into_iter().filter_map(|it| it.account).collect();
        assert_eq!(places, expected, "the Project Manager");
        let now = gwt_core::timestamp::UtcTimestamp::now();
        let first =
            crate::usage_reading::account_to_start(&[], &store, "codex", "any", |_| 20.0, now);
        assert_eq!(first.id, expected[0], "the first start");
        // New work starts there too, and then with the next one each time.
        let mut last = None;
        for turn in expected.iter().chain(expected) {
            let next = work_starts_with(&store, &[], last.as_deref());
            assert_eq!(&next, turn, "new work");
            last = Some(next);
        }
        let pool = store.accounts_in_order("codex").into_iter();
        let pool: Vec<_> = pool.map(|account| account.id.clone()).collect();
        assert_eq!(pool, expected, "what a limit goes on to");
    }

    fn work_starts_with(
        store: &crate::execution_environments::Store,
        rows: &[gwt_core::usage::ProviderUsage],
        last: Option<&str>,
    ) -> String {
        let now = gwt_core::timestamp::UtcTimestamp::now();
        crate::usage_reading::account_for_work(rows, store, "codex", "any", |_| 20.0, last, now)
            .id
            .to_owned()
    }

    /// tools-and-accounts AC-023 and AC-059: a key that was on before gwt drew
    /// gets new work only while no plan has room, also at the second start.
    #[test]
    fn a_key_from_before_the_update_takes_no_turn_while_a_plan_has_room() {
        use gwt_core::usage::{ProviderUsage, UsageProvider, UsageState, UsageWindow, WindowKind};
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let keys = Keys::default();
        let key = add_checked(&keys, "codex", KEY, taken).unwrap().id;
        let (_, plan) = mutate(|store| store.add_pool_account("codex")).unwrap();
        let folder = std::path::PathBuf::from(plan.credential_home.unwrap());
        let auth = r#"{"tokens":{"refresh_token":"fixture"}}"#;
        std::fs::write(folder.join("auth.json"), auth).unwrap();
        mutate(|store| {
            store.running_work_may_take.clear();
            Ok(())
        })
        .unwrap();
        let used = |percent: f32| {
            let reset = gwt_core::timestamp::UtcTimestamp::parse_rfc3339("2099-01-01T00:00:00Z");
            [ProviderUsage {
                pool_account_id: Some(plan.id.clone()),
                windows: vec![UsageWindow::new(WindowKind::Weekly, percent, reset)],
                ..ProviderUsage::degraded(UsageProvider::Codex, UsageState::Ok)
            }]
        };
        let store = load().unwrap();
        for last in [None, Some(plan.id.as_str()), Some(key.as_str())] {
            assert_eq!(work_starts_with(&store, &used(10.0), last), plan.id);
            assert_eq!(work_starts_with(&store, &used(90.0), last), key);
        }
        for on in [false, true] {
            crate::execution_environments::set_account_used(&key, on).unwrap();
        }
        let store = load().unwrap();
        let after_the_plan = work_starts_with(&store, &used(10.0), Some(&plan.id));
        assert_eq!(after_the_plan, key, "it takes its turn");
    }

    #[test]
    fn a_plan_added_later_comes_before_the_keys_until_the_person_orders_them() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let keys = Keys::default();
        let key = add_checked(&keys, "codex", KEY, taken).unwrap().id;
        let add_plan = || {
            let (_, plan) = mutate(|store| store.add_pool_account("codex")).unwrap();
            let home = std::path::PathBuf::from(plan.credential_home.unwrap());
            let auth = r#"{"tokens":{"refresh_token":"fixture"}}"#;
            std::fs::write(home.join("auth.json"), auth).unwrap();
            plan.id
        };
        let plan = add_plan();
        let other = add_checked(&keys, "codex", "sk-fixture-0000000005678", taken);
        let all = [plan.clone(), key.clone(), other.unwrap().id];
        all_agree(&all);

        // Once the person ordered them, a new one comes last whatever it is.
        let mut moved = all.to_vec();
        moved.rotate_left(1);
        crate::execution_environments::set_account_order(&moved).unwrap();
        moved.push(add_plan());
        all_agree(&moved);
    }

    /// The sign-in of the tool itself can be a key too, and the person can turn
    /// it on after a plan is there.
    #[test]
    fn a_key_the_tool_is_signed_in_with_comes_after_the_plan_once_it_is_on() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let sign_in = |folder: &std::path::Path, auth: &str| {
            std::fs::create_dir_all(folder).unwrap();
            std::fs::write(folder.join("auth.json"), auth).unwrap();
        };
        let key = r#"{"auth_mode":"apikey","OPENAI_API_KEY":"fixture"}"#;
        sign_in(&home.path().join(".codex"), key);
        let (_, plan) = mutate(|store| {
            store.register_account("codex");
            store.add_pool_account("codex")
        })
        .unwrap();
        let plan_home = plan.credential_home.unwrap();
        let tokens = r#"{"tokens":{"refresh_token":"fixture"}}"#;
        sign_in(std::path::Path::new(&plan_home), tokens);
        crate::execution_environments::set_account_used("codex", true).unwrap();
        all_agree(&[plan.id, "codex".to_owned()]);
    }

    #[test]
    fn an_account_added_later_comes_last_in_the_order_across_tools_too() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let keys = Keys::default();
        let (_, first) = mutate(|store| store.add_pool_account("claude")).unwrap();
        mutate(|store| Ok(store.set_account_order(std::slice::from_ref(&first.id), &[])?)).unwrap();
        let key = add_checked(&keys, "claude", KEY, taken).unwrap().id;
        assert!(!crate::execution_environments::load()
            .unwrap()
            .account(&key)
            .unwrap()
            .has_given_name());
        let (store, plan) = mutate(|store| store.add_pool_account("codex")).unwrap();
        assert_eq!(
            store.account_order(&[]),
            [first.id, key.clone(), plan.id],
            "a key has its place like any other account"
        );
        let mut moved = store.account_order(&[]);
        moved.rotate_left(1);
        let (store, _) = mutate(|store| {
            store.set_account_order(&moved, &[])?;
            store.add_pool_account("codex")
        })
        .unwrap();
        assert_eq!(store.account_order(&[])[0], key, "the person put it first");
    }

    #[test]
    fn a_key_that_is_refused_or_cannot_be_saved_leaves_nothing_behind() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let keys = Keys::default();
        let refused = add_checked(&keys, "claude", KEY, |_, _| {
            Err(EndpointProblem::KeyRefused)
        })
        .unwrap_err();
        assert_eq!(refused.to_string(), EndpointProblem::KeyRefused.to_string());
        let broken = Keys {
            broken: true,
            ..Keys::default()
        };
        assert!(add_checked(&broken, "claude", KEY, taken).is_err());
        assert!(add_checked(&keys, "grok", KEY, taken).is_err());
        assert!(load().unwrap().accounts.is_empty());
        assert!(!account_homes::managed_home_exists("claude", "claude-2").unwrap());
        assert!(keys.saved.borrow().is_empty());
    }
}
