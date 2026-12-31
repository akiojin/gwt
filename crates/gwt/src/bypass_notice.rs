//! Claude Code warns before it first runs without asking about each command,
//! and nobody watches the terminal of what gwt starts by itself. gwt asks that
//! once for each account, on its own screen, and passes a yes on with each
//! start (agent-management FR-261). Claude Code's own settings are never
//! written: the accounts share that file, so one yes would count for all.
//!
//! Until then the account is one that waits for a yes, like one that is billed
//! by use: see [`Store::tool_waits_for_a_yes`].

use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
    time::SystemTime,
};

use gwt_agent::{AgentId, LaunchConfig, LaunchRuntimeTarget};
use serde::{Deserialize, Serialize};

use crate::{
    account_homes,
    execution_environments::{self, Account, Store, WAITS_FOR_A_YES},
};

const CLAUDE: &str = "claude";
const OPEN: &str = "Claude Code has a question for you on gwt's Home";

/// What the person said for one account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BypassAnswered {
    /// Otherwise Claude Code shows the notice in its own terminal.
    accepted: bool,
    /// Who was signed in then, as a fingerprint. For anybody else gwt asks
    /// again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    answered_at: Option<String>,
}

/// What the page of an account says about its notice.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct BypassStateView {
    /// Accepted in Claude Code's own settings, which gwt never changes.
    pub in_claude_code: bool,
    /// What the person answered in gwt. Unset while it is still to be asked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accepted: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answered_at: Option<String>,
}

/// The account gwt asks about now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BypassQuestion {
    pub account_id: String,
    /// What the person calls it.
    pub account: String,
    /// Who is signed in to it, as a fingerprint that comes back with the
    /// answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
}

/// What the person answered. Only gwt's screen sends it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BypassAnswer {
    pub account_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    pub accept: bool,
}

/// Whether `detail` says that a start waits for the answer.
pub fn waits_for_the_answer(detail: &str) -> bool {
    detail.contains(OPEN)
}

/// Why nothing starts by itself on `tool`, where that is this question.
pub(crate) fn reason(tool: &str) -> Option<String> {
    if tool != CLAUDE {
        return None;
    }
    let store = execution_environments::load().ok()?.without_accounts_off();
    let waits = !store.accounts_with_an_open_notice().is_empty();
    waits.then(|| {
        format!("{OPEN}, {WAITS_FOR_A_YES}. It starts by itself once you have answered there")
    })
}

/// Whether gwt still has to ask about `account`. What the files do not show as
/// signed in starts nothing anyway.
pub(crate) fn is_open_for(store: &Store, account: &Account) -> bool {
    account.tool == CLAUDE
        && !home_of(account).is_some_and(|home| is_accepted(&home))
        && said(store, account).is_none()
        && !account_homes::files_show_no_sign_in(account)
}

fn home_of(account: &Account) -> Option<PathBuf> {
    let own = account.credential_home.as_deref().map(PathBuf::from);
    own.or_else(|| account_homes::usual_home(CLAUDE))
}

/// Whether the person accepted it in Claude Code itself.
fn is_accepted(home: &Path) -> bool {
    std::fs::read(home.join("settings.json"))
        .ok()
        .and_then(|text| serde_json::from_slice::<serde_json::Value>(&text).ok())
        .is_some_and(|settings| settings[gwt_agent::model_connection::BYPASS_ACCEPTED] == true)
}

/// The answer that holds for who is signed in to `account` now.
fn said(store: &Store, account: &Account) -> Option<bool> {
    answered(store, account).map(|answered| answered.accepted)
}

fn answered<'a>(store: &'a Store, account: &Account) -> Option<&'a BypassAnswered> {
    let answered = store.bypass_answers.get(&account.id)?;
    (answered.owner == owner_of(account)).then_some(answered)
}

/// Unset where there is nothing to ask: another tool, or nobody signed in.
pub fn state_of(store: &Store, account: &Account) -> Option<BypassStateView> {
    if account.tool != CLAUDE {
        return None;
    }
    let answered = answered(store, account);
    let state = BypassStateView {
        in_claude_code: home_of(account).is_some_and(|home| is_accepted(&home)),
        accepted: answered.map(|answered| answered.accepted),
        answered_at: answered.and_then(|answered| answered.answered_at.clone()),
    };
    (answered.is_some() || !account_homes::files_show_no_sign_in(account)).then_some(state)
}

/// This is asked for every task that waits, and Claude Code keeps the name of
/// the account in a file that can be large: one version is read once.
fn owner_of(account: &Account) -> Option<String> {
    type Version = (SystemTime, u64);
    static READ: Mutex<Option<HashMap<PathBuf, (Version, String)>>> = Mutex::new(None);
    if account.uses_api_key() {
        return None;
    }
    let home = home_of(account)?;
    let file = match account.credential_home {
        Some(_) => home.join(".claude.json"),
        None => home.with_extension("json"),
    };
    let meta = file.metadata().ok()?;
    let version = (meta.modified().ok()?, meta.len());
    let mut read = READ.lock().unwrap_or_else(PoisonError::into_inner);
    let read = read.get_or_insert_with(HashMap::new);
    if let Some((_, owner)) = read.get(&file).filter(|(known, _)| *known == version) {
        return Some(owner.clone());
    }
    // Claude Code may be writing the file just now: only a name is kept.
    let owner = account_homes::sign_in_owner(account)?;
    read.insert(file, (version, owner.clone()));
    Some(owner)
}

/// Before Claude Code starts on the Host with `account_id`: pass a yes on, for
/// this start only. `home` is the folder of the settings it reads. Where
/// nothing is passed on, Claude Code asks in its terminal.
pub(crate) fn pass_the_answer_on(
    config: &mut LaunchConfig,
    account_id: &str,
    home: &Path,
) -> io::Result<()> {
    let shows_it = |config: &LaunchConfig| {
        config.agent_id == AgentId::ClaudeCode
            && config.runtime_target == LaunchRuntimeTarget::Host
            && (config
                .args
                .iter()
                .any(|arg| arg == "--dangerously-skip-permissions")
                || config
                    .args
                    .windows(2)
                    .any(|pair| pair[0] == "--permission-mode" && pair[1] == "bypassPermissions"))
    };
    if !shows_it(config) || is_accepted(home) {
        return Ok(());
    }
    let store = execution_environments::load()?;
    let accepted = store
        .account(account_id)
        .and_then(|account| said(&store, account));
    if accepted == Some(true) {
        gwt_agent::model_connection::accept_bypass_notice(config)?;
    }
    Ok(())
}

/// What to ask now, one account at a time, in the order gwt uses them.
pub fn question() -> Option<BypassQuestion> {
    let store = execution_environments::load().ok()?.without_accounts_off();
    let open = store.accounts_with_an_open_notice();
    let account = store
        .accounts_in_order(CLAUDE)
        .into_iter()
        .find(|account| open.contains(&account.id))?;
    let home = account.credential_home.as_deref().map(Path::new);
    let email = account_homes::account_email(CLAUDE, home).filter(|_| !account.uses_api_key());
    Some(BypassQuestion {
        account_id: account.id.clone(),
        owner: owner_of(account),
        account: match email {
            Some(email) if email != account.name => format!("{} ({email})", account.name),
            _ => account.name.clone(),
        },
    })
}

/// Keep the answer to a question that is open. An earlier answer stays, also
/// when another window still showed the question.
pub fn answer(answer: &BypassAnswer) -> io::Result<()> {
    execution_environments::mutate(|store| {
        let account = store
            .account(&answer.account_id)
            .filter(|account| account.tool == CLAUDE)
            .ok_or_else(|| io::Error::other("This account is no longer registered."))?;
        if said(store, account).is_none() {
            let owner = owner_of(account);
            if owner != answer.owner {
                return Err(io::Error::other(
                    "Somebody else is signed in to this account now, so gwt asks again.",
                ));
            }
            let answered = BypassAnswered {
                accepted: answer.accept,
                owner,
                answered_at: Some(gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds()),
            };
            store
                .bypass_answers
                .insert(answer.account_id.clone(), answered);
        }
        Ok(())
    })
    .map(|_| ())
}

/// The person takes the answer back: gwt asks again before it starts something
/// on this account by itself. What runs goes on.
pub fn take_back(account_id: &str) -> io::Result<()> {
    execution_environments::mutate(|store| {
        store.bypass_answers.remove(account_id);
        Ok(())
    })
    .map(|_| ())
}

/// The person accepted the notice in Claude Code itself, in the settings that
/// every account of a fixture shares.
#[cfg(test)]
pub(crate) fn accept_in_claude_code(user_home: &Path) {
    let usual = user_home.join(".claude");
    std::fs::create_dir_all(&usual).unwrap();
    let settings = serde_json::json!({(gwt_agent::model_connection::BYPASS_ACCEPTED): true});
    std::fs::write(usual.join("settings.json"), settings.to_string()).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;
    use gwt_agent::AgentLaunchBuilder;

    fn start() -> LaunchConfig {
        AgentLaunchBuilder::new(AgentId::ClaudeCode)
            .skip_permissions(true)
            .build()
    }

    /// Whether a start on this account tells Claude Code that the person
    /// accepted its notice.
    fn told(mut config: LaunchConfig, account_id: &str, home: &Path) -> bool {
        pass_the_answer_on(&mut config, account_id, home).unwrap();
        let Some(at) = config.args.iter().position(|arg| arg == "--settings") else {
            return false;
        };
        let text = std::fs::read_to_string(&config.args[at + 1]).unwrap();
        let settings: serde_json::Value = serde_json::from_str(&text).unwrap();
        settings["skipDangerousModePermissionPrompt"] == true
    }

    fn sign_in(state: &Path, email: &str) {
        let account =
            serde_json::json!({"oauthAccount": {"accountUuid": email, "emailAddress": email}});
        std::fs::write(state, account.to_string()).unwrap();
    }

    struct Accounts {
        usual: PathBuf,
        second: PathBuf,
        _home: gwt_core::test_support::ScopedGwtHome,
    }

    /// The person's own account and one they added, both signed in.
    fn two_accounts(home: &Path) -> Accounts {
        let _home = gwt_core::test_support::ScopedGwtHome::set(home);
        let usual = home.join(".claude");
        std::fs::create_dir_all(&usual).unwrap();
        std::fs::write(usual.join("settings.json"), r#"{"model":"opus"}"#).unwrap();
        let (_, second) = execution_environments::mutate(|store| {
            store.was_signed_in("claude");
            store.add_pool_account("claude")
        })
        .unwrap();
        let second = PathBuf::from(second.credential_home.unwrap());
        sign_in(&home.join(".claude.json"), "one@example.com");
        sign_in(&second.join(".claude.json"), "two@example.com");
        Accounts {
            usual,
            second,
            _home,
        }
    }

    fn say(account_id: &str, accept: bool) -> io::Result<()> {
        let store = execution_environments::load().unwrap();
        answer(&BypassAnswer {
            account_id: account_id.into(),
            owner: store.account(account_id).and_then(owner_of),
            accept,
        })
    }

    /// Whether gwt starts Claude Code by itself, and on which accounts.
    fn starts_on() -> Vec<String> {
        let store = execution_environments::load().unwrap();
        let accounts = store.accounts_without_extra_charge("claude");
        assert_eq!(store.tool_waits_for_a_yes("claude"), accounts.is_empty());
        accounts.into_iter().map(str::to_owned).collect()
    }

    /// agent-management FR-261: a yes goes with the starts of its own account
    /// only, although both accounts share one settings file, which stays as it
    /// is.
    #[test]
    fn a_yes_counts_for_one_account_and_changes_no_settings() {
        let home = tempfile::tempdir().unwrap();
        let accounts = two_accounts(home.path());
        let settings = || {
            [&accounts.usual, &accounts.second]
                .map(|home| std::fs::read_to_string(home.join("settings.json")).unwrap())
        };
        let before = settings();
        let asked = question().unwrap();
        assert_eq!(asked.account_id, "claude");
        assert!(asked.account.contains("one@example.com"), "{asked:?}");
        assert!(starts_on().is_empty());
        let reason = execution_environments::waits_for_a_yes_reason("claude");
        assert!(waits_for_the_answer(&reason), "{reason}");
        assert!(reason.contains(WAITS_FOR_A_YES), "it is tried again later");
        assert!(!told(start(), "claude", &accounts.usual));

        say("claude", true).unwrap();
        assert!(told(start(), "claude", &accounts.usual));
        assert!(!told(start(), "claude-2", &accounts.second));
        assert_eq!(starts_on(), ["claude"]);
        let asked = question().unwrap();
        assert_eq!(asked.account_id, "claude-2");
        assert!(asked.account.contains("two@example.com"), "{asked:?}");

        // With a no it goes on, and Claude Code asks itself.
        say("claude-2", false).unwrap();
        assert!(!told(start(), "claude-2", &accounts.second));
        assert_eq!(starts_on(), ["claude", "claude-2"]);
        assert_eq!(question(), None);
        assert_eq!(settings(), before);

        // Somebody else signs in at the same place: it is no longer the
        // account that was asked about.
        let state = home.path().join(".claude.json");
        sign_in(&state, "three@example.net");
        assert!(!told(start(), "claude", &accounts.usual));
        assert_eq!(starts_on(), ["claude-2"]);
        let asked = question().unwrap();
        assert!(asked.account.contains("three@example.net"));
        sign_in(&state, "number-four@example.net");
        let late = BypassAnswer {
            account_id: asked.account_id,
            owner: asked.owner,
            accept: true,
        };
        assert!(answer(&late).is_err(), "it was about somebody else");
        assert!(!told(start(), "claude", &accounts.usual));
    }

    /// An account that is signed out is no way around the question.
    #[test]
    fn a_signed_out_account_does_not_hide_what_waits() {
        let home = tempfile::tempdir().unwrap();
        let accounts = two_accounts(home.path());
        std::fs::write(accounts.second.join(".claude.json"), "{}").unwrap();
        assert!(starts_on().is_empty());
        assert_eq!(question().unwrap().account_id, "claude");
        // The one that is off is not what the reason speaks of.
        say("claude", true).unwrap();
        assert_eq!(starts_on(), ["claude", "claude-2"]);
        sign_in(&accounts.second.join(".claude.json"), "two@example.com");
        execution_environments::set_account_used("claude-2", false).unwrap();
        assert_eq!((reason("claude"), question()), (None, None));
    }

    #[test]
    fn a_yes_goes_only_with_starts_that_show_the_notice() {
        let home = tempfile::tempdir().unwrap();
        let accounts = two_accounts(home.path());
        say("claude", true).unwrap();
        let mut contained = start();
        contained.runtime_target = LaunchRuntimeTarget::Docker;
        assert!(!told(contained, "claude", &accounts.usual));
        let asking = AgentLaunchBuilder::new(AgentId::ClaudeCode).build();
        assert!(!told(asking, "claude", &accounts.usual));
        assert!(!told(start(), "claude-9", &accounts.usual));
    }

    /// Nothing waits for a question that gwt does not show.
    #[test]
    fn what_needs_no_question_waits_for_none() {
        let home = tempfile::tempdir().unwrap();
        let accounts = two_accounts(home.path());
        let store = execution_environments::load().unwrap();
        assert!(!store
            .with_tool_chosen_by_hand("claude")
            .tool_waits_for_a_yes("claude"));
        assert!(!store.tool_waits_for_paid_use("claude"));

        // Turned off, it is not asked about.
        say("claude-2", true).unwrap();
        execution_environments::set_account_used("claude", false).unwrap();
        assert_eq!(question(), None);
        execution_environments::set_account_used("claude", true).unwrap();
        assert_eq!(question().unwrap().account_id, "claude");
        // Signed out, it starts nothing, and the tool says so.
        std::fs::write(home.path().join(".claude.json"), "{}").unwrap();
        assert_eq!(question(), None);
        sign_in(&home.path().join(".claude.json"), "one@example.com");
        assert!(question().is_some());
        // Accepted in Claude Code itself.
        std::fs::write(
            accounts.usual.join("settings.json"),
            r#"{"skipDangerousModePermissionPrompt": true}"#,
        )
        .unwrap();
        assert_eq!(question(), None);
        assert!(!told(start(), "claude", &accounts.usual));
        assert_eq!(starts_on(), ["claude", "claude-2"]);
    }

    #[test]
    fn the_first_answer_stays_and_goes_with_its_account() {
        let home = tempfile::tempdir().unwrap();
        let accounts = two_accounts(home.path());
        assert!(say("claude-9", true).is_err());
        say("claude-2", false).unwrap();
        say("claude-2", true).unwrap();
        assert!(!told(start(), "claude-2", &accounts.second));
        let answers = || execution_environments::load().unwrap().bypass_answers.len();
        assert_eq!(answers(), 1);
        execution_environments::mutate(|store| {
            store.delete_account("claude-2");
            Ok(())
        })
        .unwrap();
        assert_eq!(answers(), 0);
    }

    /// agent-management FR-262: taken back, the question is open again for this
    /// account alone, and no start passes the old answer on.
    #[test]
    fn an_answer_that_is_taken_back_is_asked_again() {
        let home = tempfile::tempdir().unwrap();
        let accounts = two_accounts(home.path());
        let shown = |id: &str| {
            let store = execution_environments::load().unwrap();
            let state = state_of(&store, store.account(id).unwrap()).unwrap();
            (state.accepted, state.answered_at.is_some())
        };
        assert_eq!(shown("claude"), (None, false));
        say("claude", true).unwrap();
        say("claude-2", true).unwrap();
        assert_eq!(question(), None);
        assert_eq!(shown("claude-2"), (Some(true), true));

        take_back("claude-2").unwrap();
        take_back("claude-9").unwrap();
        assert_eq!(shown("claude-2"), (None, false));
        assert_eq!(starts_on(), ["claude"]);
        assert_eq!(question().unwrap().account_id, "claude-2");
        assert!(!told(start(), "claude-2", &accounts.second));
        assert!(told(start(), "claude", &accounts.usual));
        say("claude-2", false).unwrap();
        assert_eq!(shown("claude-2"), (Some(false), true));

        // Accepted in Claude Code itself: that is said, and stays.
        accept_in_claude_code(home.path());
        take_back("claude").unwrap();
        let store = execution_environments::load().unwrap();
        let state = state_of(&store, store.account("claude").unwrap()).unwrap();
        assert_eq!((state.in_claude_code, state.accepted), (true, None));
        assert_eq!(question(), None);
    }
}
