//! Removing the saved sign-in of an account that was deleted from gwt.
//!
//! The account's home stays, because its conversations live there. Only what
//! signs the provider's tool in is removed, and only from a home that gwt
//! made: the default account is the person's own sign-in outside gwt.
//!
//! A process that is still running needs the sign-in, so deleting an account
//! only marks its home. The mark is honored once no session uses the account,
//! and it survives a restart.

use std::{fs, io, path::Path, time::Duration};

use gwt_agent::{resolve_agent_id, AgentId};
use serde_json::Value;

use super::{
    account_cli, account_cli_in, credential_paths, managed_home, read_json, remove_copilot_token,
    user_home, CLAUDE_AUTH_OVERRIDES, CODEX_AUTH_OVERRIDES,
};
use crate::{
    execution_environments::{api_key_accounts, Account},
    github_apps::keys::OsSecretStore,
    session_inventory::MachineSessionInventory,
};

/// In the home of an account whose API key is in the credential store.
const API_KEY_MARK: &str = ".gwt-api-key";
const MARK: &str = ".gwt-remove-sign-in";
/// Signing out asks the maker over the network to end the sign-in.
const LOG_OUT_TIMEOUT: Duration = Duration::from_secs(30);
const TOOLS: [&str; 4] = ["claude", "codex", "grok", "gh"];

/// Ask for the saved sign-in of a deleted account to be removed. A home that is
/// not one gwt made is left alone, so it does not stop the deletion either.
pub fn request_sign_in_removal(account: &Account) -> io::Result<()> {
    let Some(home) = account.credential_home.as_deref() else {
        return Ok(());
    };
    match managed_home(&user_home()?, &account.tool, &account.id, false) {
        Ok(Some((_, path))) if path == Path::new(home) => fs::write(path.join(MARK), b""),
        Err(error) if error.kind() != io::ErrorKind::InvalidInput => Err(error),
        _ => Ok(()),
    }
}

/// Note in the account's home that the credential store has a key for it, so
/// that the key can go after the account did.
pub fn note_api_key(home: &Path) -> io::Result<()> {
    fs::write(home.join(API_KEY_MARK), b"")
}

/// Remove every requested sign-in that no session uses any more.
pub fn remove_requested_sign_ins(sessions_dir: &Path) -> io::Result<()> {
    let user_home = user_home()?;
    let requested = requested(&user_home);
    if requested.is_empty() {
        return Ok(());
    }
    let store = crate::execution_environments::load()?;
    let sessions = crate::session_inventory::observe_machine_sessions(sessions_dir);
    for (tool, id) in requested {
        if store.account(&id).is_some()
            || in_use(&sessions, &id, |session| {
                gwt_agent::session_ledger::load_session_candidate(sessions_dir, session)
                    .map(|session| session.execution_account.map(|account| account.account_id))
            })
        {
            continue;
        }
        if let Err(error) = remove_sign_in(&user_home, tool, &id, log_out_of_claude) {
            tracing::warn!(account = %id, %error, "Could not remove a deleted account's sign-in; retrying later");
        }
    }
    Ok(())
}

fn requested(user_home: &Path) -> Vec<(&'static str, String)> {
    let mut found = Vec::new();
    for tool in TOOLS {
        let Some(agent) = resolve_agent_id(tool) else {
            continue;
        };
        let Ok(homes) = fs::read_dir(user_home.join(".gwt/accounts").join(agent.command())) else {
            continue;
        };
        for home in homes.flatten() {
            if home.path().join(MARK).is_file() {
                if let Ok(id) = home.file_name().into_string() {
                    found.push((tool, id));
                }
            }
        }
    }
    found
}

/// Whether a running session may still need the account. `account_of` is `None`
/// when the session's record cannot be read, and then the answer is yes: a
/// sign-in kept a little longer does no harm, one taken away stops the work.
fn in_use(
    sessions: &MachineSessionInventory,
    account_id: &str,
    account_of: impl Fn(&str) -> Option<Option<String>>,
) -> bool {
    let live = sessions
        .sessions
        .iter()
        .map(|row| Some(row.session.session_id.as_str()));
    let uncertain = sessions
        .uncertainties
        .iter()
        .map(|row| row.session_id.as_deref());
    live.chain(uncertain).any(|session| {
        session
            .and_then(&account_of)
            .is_none_or(|account| account.as_deref() == Some(account_id))
    })
}

fn remove_sign_in(
    user_home: &Path,
    tool: &str,
    id: &str,
    log_out_of_claude: impl Fn(&Path, &Path),
) -> io::Result<()> {
    let Some((agent, home)) = managed_home(user_home, tool, id, false)? else {
        return Ok(());
    };
    if home.join(API_KEY_MARK).is_file() {
        api_key_accounts::remove_key(&OsSecretStore::MODEL_KEYS, id).map_err(io::Error::other)?;
        remove_file(&home.join(API_KEY_MARK))?;
    }
    match agent {
        AgentId::ClaudeCode => {
            // Claude Code signs itself out, and tells its maker so. What it
            // leaves, or all of it where it could not run, goes after that.
            let owner = keep_claude_owner(&home)?;
            log_out_of_claude(&home, user_home);
            put_claude_owner_back(&home, owner)?;
            remove_claude_keychain_items(&home)?;
            remove_file(&home.join(".credentials.json"))?;
            remove_claude_api_keys(&home)?;
        }
        AgentId::Copilot => remove_copilot_token(id),
        _ => {
            if agent == AgentId::Codex {
                // Codex can keep its sign-in in the operating system's
                // credential store instead of the file; only it knows the item.
                account_cli(
                    &agent,
                    Some(&home),
                    user_home,
                    "Remove a deleted account's sign-in",
                    &["logout"],
                    CODEX_AUTH_OVERRIDES,
                );
            }
            for name in credential_paths(&agent) {
                remove_file(&home.join(name))?;
            }
        }
    }
    remove_file(&home.join(MARK))
}

/// `claude auth logout` for this home alone. A Console sign-in without a key is
/// one for the whole computer, outside every home: it is the person's, so this
/// one is pointed at a place of its own, where there is none.
fn log_out_of_claude(home: &Path, user_home: &Path) {
    if ![".credentials.json", ".claude.json"]
        .iter()
        .any(|name| home.join(name).is_file())
    {
        return;
    }
    account_cli_in(
        &[("ANTHROPIC_CONFIG_DIR", &home.join(".gwt-no-console"))],
        user_home,
        LOG_OUT_TIMEOUT,
        &AgentId::ClaudeCode,
        Some(home),
        user_home,
        "Remove a deleted account's sign-in",
        &["auth", "logout"],
        &[CLAUDE_AUTH_OVERRIDES, &["ANTHROPIC_PROFILE"]].concat(),
    );
}

/// Signing out also takes the account out of Claude Code's profile, which says
/// whose conversations these are. The mark keeps it until the end, so a gwt
/// that stops halfway still has it.
fn keep_claude_owner(home: &Path) -> io::Result<Option<Value>> {
    let owner = read_json(&home.join(".claude.json"))
        .and_then(|profile| profile.get("oauthAccount").cloned())
        .filter(Value::is_object);
    let Some(owner) = owner else {
        return Ok(read_json(&home.join(MARK)).filter(Value::is_object));
    };
    let body = serde_json::to_vec(&owner).map_err(io::Error::other)?;
    let mark = home.join(MARK);
    crate::scheduler::durable_atomic_write(&mark, &body)?;
    fs::set_permissions(
        &mark,
        fs::metadata(home.join(".claude.json"))?.permissions(),
    )?;
    Ok(Some(owner))
}

fn put_claude_owner_back(home: &Path, owner: Option<Value>) -> io::Result<()> {
    let path = home.join(".claude.json");
    let (Some(owner), Some(mut profile)) = (owner, read_json(&path)) else {
        return Ok(());
    };
    match profile.as_object_mut() {
        Some(profile) if !profile.get("oauthAccount").is_some_and(Value::is_object) => {
            profile.insert("oauthAccount".into(), owner);
        }
        _ => return Ok(()),
    }
    write_claude_profile(&path, &profile)
}

fn write_claude_profile(path: &Path, profile: &Value) -> io::Result<()> {
    let permissions = fs::metadata(path)?.permissions();
    let body = serde_json::to_vec_pretty(profile).map_err(io::Error::other)?;
    crate::scheduler::durable_atomic_write(path, &body)?;
    fs::set_permissions(path, permissions)
}

fn remove_file(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Claude Code's profile, and the backups it makes of it, also hold the API key
/// of a Console sign-in. The rest of the profile says whose conversations these
/// are, so only the key goes.
fn remove_claude_api_keys(home: &Path) -> io::Result<()> {
    for directory in [home.to_path_buf(), home.join("backups")] {
        let entries = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        for entry in entries {
            let entry = entry?;
            if !entry.file_type()?.is_file()
                || !entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".claude.json")
            {
                continue;
            }
            let path = entry.path();
            let Ok(mut profile) = serde_json::from_slice::<Value>(&fs::read(&path)?) else {
                continue;
            };
            if profile
                .as_object_mut()
                .is_some_and(|profile| profile.remove("primaryApiKey").is_some())
            {
                write_claude_profile(&path, &profile)?;
            }
        }
    }
    Ok(())
}

/// On macOS Claude Code keeps its sign-in in Keychain items named after the
/// home (Issue #7841).
#[cfg(target_os = "macos")]
fn remove_claude_keychain_items(home: &Path) -> io::Result<()> {
    const NOT_FOUND: i32 = 44;
    if cfg!(test) || gwt_config::home::gwt_home_override().is_some() {
        return Ok(());
    }
    let sign_in = gwt_core::usage::claude::claude_keychain_service(Some(home));
    let api_key = sign_in.replacen("-credentials", "", 1);
    for service in [sign_in, api_key] {
        let output = gwt_core::process::hidden_command("security")
            .args(["delete-generic-password", "-s", &service])
            .output()?;
        if !output.status.success() && output.status.code() != Some(NOT_FOUND) {
            return Err(io::Error::other(
                "macOS Keychain did not remove the sign-in.",
            ));
        }
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn remove_claude_keychain_items(_home: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution_environments::{mutate, Store};
    use crate::session_inventory::SessionObservationUncertainty;

    fn uncertain(session: Option<&str>) -> MachineSessionInventory {
        MachineSessionInventory {
            uncertainties: vec![SessionObservationUncertainty {
                runtime_path: Default::default(),
                session_id: session.map(str::to_owned),
                reason: "fixture".into(),
            }],
            ..Default::default()
        }
    }

    #[test]
    fn a_session_that_may_use_the_account_keeps_its_sign_in() {
        let uses = |account: &str| {
            let account = account.to_owned();
            move |_: &str| Some(Some(account.clone()))
        };
        assert!(!in_use(&Default::default(), "claude-2", uses("claude-2")));
        assert!(in_use(&uncertain(Some("s")), "claude-2", uses("claude-2")));
        assert!(!in_use(&uncertain(Some("s")), "claude-2", uses("claude-3")));
        assert!(!in_use(&uncertain(Some("s")), "claude-2", |_| Some(None)));
        // Neither an unreadable record nor an unnamed process proves absence.
        assert!(in_use(&uncertain(Some("s")), "claude-2", |_| None));
        assert!(in_use(&uncertain(None), "claude-2", uses("claude-3")));
    }

    #[test]
    fn only_the_sign_in_of_a_deleted_account_is_removed() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let sessions = home.path().join("sessions");
        fs::create_dir_all(&sessions).unwrap();
        // The sign-in outside gwt, shared by the default account.
        let own = home.path().join(".codex/auth.json");
        fs::create_dir_all(own.parent().unwrap()).unwrap();
        fs::write(&own, "{}").unwrap();

        let (_, accounts) = mutate(|store: &mut Store| {
            ["claude", "codex", "grok", "claude"]
                .into_iter()
                .map(|tool| store.add_pool_account(tool))
                .collect::<io::Result<Vec<_>>>()
        })
        .unwrap();
        let path = |index: usize, name: &str| {
            Path::new(accounts[index].credential_home.as_deref().unwrap()).join(name)
        };
        for (index, name) in [
            (0, ".credentials.json"),
            (1, "auth.json"),
            (2, "auth.json"),
            (3, ".credentials.json"),
        ] {
            fs::write(path(index, name), "{}").unwrap();
        }
        fs::create_dir_all(path(0, "backups")).unwrap();
        for name in [".claude.json", "backups/.claude.json.backup.1"] {
            fs::write(
                path(0, name),
                r#"{"primaryApiKey":"fixture","oauthAccount":{"accountUuid":"owner"}}"#,
            )
            .unwrap();
        }
        let conversation = path(0, "projects/one.jsonl");
        fs::write(&conversation, "{}").unwrap();

        for account in &accounts[..3] {
            request_sign_in_removal(account).unwrap();
        }
        // Still registered: a mark alone takes nothing away.
        remove_requested_sign_ins(&sessions).unwrap();
        assert!(path(0, ".credentials.json").exists());

        mutate(|store| {
            for account in &accounts[..3] {
                store.delete_account(&account.id);
            }
            Ok(())
        })
        .unwrap();
        remove_requested_sign_ins(&sessions).unwrap();

        assert!(!path(0, ".credentials.json").exists());
        assert!(!path(1, "auth.json").exists());
        assert!(!path(2, "auth.json").exists());
        for name in [".claude.json", "backups/.claude.json.backup.1"] {
            let profile = fs::read_to_string(path(0, name)).unwrap();
            assert!(!profile.contains("primaryApiKey"), "{name}");
            assert!(profile.contains("accountUuid"), "{name}");
        }
        assert!(conversation.exists());
        assert!(path(3, ".credentials.json").exists());
        assert!(own.exists());
        assert!(requested(home.path()).is_empty());
    }

    /// What `claude auth logout` was seen to do in the home it is given.
    fn as_claude_logs_out(home: &Path, _: &Path) {
        let _ = fs::remove_file(home.join(".credentials.json"));
        let path = home.join(".claude.json");
        let mut profile = read_json(&path).unwrap();
        profile.as_object_mut().unwrap().remove("oauthAccount");
        fs::write(path, profile.to_string()).unwrap();
    }

    #[test]
    fn claude_code_signs_the_deleted_account_out_and_its_conversations_keep_their_owner() {
        let user = tempfile::tempdir().unwrap();
        let made = |id: &str| {
            let (_, home) = managed_home(user.path(), "claude", id, true)
                .unwrap()
                .unwrap();
            fs::write(home.join(".credentials.json"), id).unwrap();
            let profile = serde_json::json!({
                "oauthAccount": {"accountUuid": id}, "primaryApiKey": "fixture", "theme": "dark",
            });
            fs::write(home.join(".claude.json"), profile.to_string()).unwrap();
            home
        };
        let (gone, other) = (made("claude-2"), made("claude-3"));
        let usual = user.path().join(".claude/.credentials.json");
        fs::create_dir_all(usual.parent().unwrap()).unwrap();
        fs::write(&usual, "the person's own").unwrap();
        let kept = || {
            let read = |path: &Path| fs::read_to_string(path).unwrap();
            [
                read(&usual),
                read(&other.join(".credentials.json")),
                read(&other.join(".claude.json")),
            ]
        };
        let before = kept();
        let owner = |home: &Path| read_json(&home.join(".claude.json")).unwrap();
        fs::write(gone.join(MARK), b"").unwrap();

        // gwt stops right after Claude Code signed out.
        let stops = std::panic::AssertUnwindSafe(|| {
            remove_sign_in(user.path(), "claude", "claude-2", |home, user| {
                assert_eq!(home, gone);
                as_claude_logs_out(home, user);
                panic!("stopped");
            })
        });
        assert!(std::panic::catch_unwind(stops).is_err());
        assert!(owner(&gone).get("oauthAccount").is_none());
        assert!(gone.join(MARK).is_file());

        remove_sign_in(user.path(), "claude", "claude-2", as_claude_logs_out).unwrap();
        let left = serde_json::json!({
            "oauthAccount": {"accountUuid": "claude-2"}, "theme": "dark",
        });
        assert_eq!(owner(&gone), left);
        assert!(!gone.join(".credentials.json").exists());
        assert!(!gone.join(MARK).exists());
        assert_eq!(kept(), before);

        // Claude Code could not run: nothing of the sign-in stays all the same.
        fs::write(other.join(MARK), b"").unwrap();
        remove_sign_in(user.path(), "claude", "claude-3", |_, _| ()).unwrap();
        assert!(!other.join(".credentials.json").exists());
        assert_eq!(owner(&other)["oauthAccount"]["accountUuid"], "claude-3");
        assert_eq!(fs::read_to_string(&usual).unwrap(), before[0]);
    }

    #[test]
    fn the_default_account_keeps_the_sign_in_outside_gwt() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let credentials = home.path().join(".claude/.credentials.json");
        fs::create_dir_all(credentials.parent().unwrap()).unwrap();
        fs::write(&credentials, "{}").unwrap();
        let (_, account) = mutate(|store| {
            store.register_account("claude");
            Ok(store.account("claude").cloned().unwrap())
        })
        .unwrap();
        mutate(|store| {
            store.delete_account("claude");
            Ok(())
        })
        .unwrap();
        request_sign_in_removal(&account).unwrap();
        remove_requested_sign_ins(&home.path().join("sessions")).unwrap();
        assert!(credentials.exists());
    }
}
