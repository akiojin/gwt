//! Account credential homes and positive sign-in evidence (Issue #7840).
//!
//! macOS research for the first account-pool slice:
//!
//! - R1: Claude Code 2.1.331 `auth status --json` reported a signed-in default
//!   and a signed-out empty `CLAUDE_CONFIG_DIR`. Explicitly setting
//!   `CLAUDE_CONFIG_DIR=~/.claude` also changes the config lookup on this build,
//!   so the default probe leaves it unset. The CLI can use its Keychain entry
//!   even without `.credentials.json`.
//! - R2: Codex 0.171.0 app-server resumed a synthetic conversation with a
//!   separate `CODEX_HOME` and a shared `sessions/` link. SQLite stayed local to
//!   that home.
//! - R3: Codex's config write preserved the `config.toml` link. gwt's atomic
//!   writes need the approved link target for both the config lock and write.
//! - R4: gh 2.103.3 found the same credential with the default and an empty
//!   `GH_CONFIG_DIR`. Copilot CLI prefers its own saved sign-in to gh fallback.
//!   The default probe asks the Copilot CLI itself for its authenticated login.
//!   An isolated account uses its own item in the OS credential store and the CLI's highest
//!   precedence token environment variable. Grok Build 1.0.92 uses `auth.json`
//!   in its home and supports `grok login --device-auth`. In a temporary
//!   `GROK_HOME`, `grok inspect --json` found that home's `config.toml`.
//! - R5: registration previously took the union of installed tools and project
//!   launch tools. That excluded a signed-in Grok absent from both inventories.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs, io,
    path::{Component, Path, PathBuf},
    process::Stdio,
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

use gwt_agent::{antigravity_account, resolve_agent_id, AgentId};
use gwt_core::process_console::{
    self, spawn_logged_blocking_with_deadline, ProcessKind, SpawnOptions,
};
use serde_json::Value;

use crate::github_apps::keys::{OsSecretStore, SecretStore};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

pub const COPILOT_TOKEN_ENV: &str = "COPILOT_GITHUB_TOKEN";
/// Account name is gwt's pool account ID. This namespace is separate from
/// the provider's own credentials and is also used by the enrollment slice.
pub const COPILOT_KEYCHAIN_SERVICE: &str = "gwt.accounts.copilot";
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
/// A tool asks its maker before it says what is left of its plan. Every row of
/// the usage waits for this one, and so does the notice that a limit is over.
const USAGE_WAIT: Duration = Duration::from_secs(15);
/// How long that tool may go on once nobody waits for it. It can be renewing
/// its sign-in, and one stopped in the middle would have to be signed in again.
const USAGE_TIMEOUT: Duration = Duration::from_secs(90);
const COPILOT_ADOPTION_OVERRIDES: &[&str] = &[
    COPILOT_TOKEN_ENV,
    "COPILOT_GH_HOST",
    "COPILOT_HOME",
    "COPILOT_API_URL",
    "COPILOT_PROVIDER_API_KEY",
    "COPILOT_PROVIDER_API_KEY_COMMAND",
    "COPILOT_PROVIDER_BASE_URL",
    "COPILOT_PROVIDERS_CONFIG",
    "GH_CONFIG_DIR",
    "GH_ENTERPRISE_TOKEN",
    "GH_HOST",
    "GH_TOKEN",
    "GITHUB_ENTERPRISE_TOKEN",
    "GITHUB_COPILOT_API_TOKEN",
    "GITHUB_TOKEN",
    "XDG_CONFIG_HOME",
];
const CLAUDE_AUTH_OVERRIDES: &[&str] = &[
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_BASE_URL",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_VERTEX",
    "CLAUDE_CODE_USE_FOUNDRY",
];
const CODEX_AUTH_OVERRIDES: &[&str] = &[
    "OPENAI_API_KEY",
    "CODEX_API_KEY",
    "OPENAI_BASE_URL",
    "CODEX_API_BASE_URL",
    "CHATGPT_BASE_URL",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignIn {
    pub identity: Option<String>,
}

/// Fixed provider invocation, with the account home isolated from the rest of
/// the parent process's authentication settings.
pub struct AccountLogin {
    pub program: String,
    pub args: Vec<String>,
    pub env: HashMap<String, String>,
    pub remove_env: Vec<String>,
}

pub(crate) fn pool_login_tool_refusal(tool: &str) -> Option<&'static str> {
    match resolve_agent_id(tool) {
        Some(
            AgentId::ClaudeCode | AgentId::Codex | AgentId::GrokBuild | AgentId::Antigravity,
        ) => None,
        Some(AgentId::Copilot) if crate::github_apps::keys::unavailable().is_none() => None,
        Some(AgentId::Copilot) => Some(
            "This computer has no credential store that gwt can use, so a Copilot account cannot be added here.",
        ),
        _ => Some("This provider allows only one account."),
    }
}

pub fn pool_login_refusal(
    account: &crate::execution_environments::Account,
) -> Option<&'static str> {
    if account.uses_api_key() {
        return Some("This account uses an API key.");
    }
    pool_login_tool_refusal(&account.tool).or_else(|| {
        (account.tool == "gh" && account.credential_home.is_none())
            .then_some("Manage the default account in Copilot CLI.")
    })
}

pub fn login_command(account: &crate::execution_environments::Account) -> io::Result<AccountLogin> {
    if let Some(reason) = pool_login_refusal(account) {
        return Err(io::Error::new(io::ErrorKind::Unsupported, reason));
    }
    let agent = resolve_agent_id(&account.tool).expect("supported pool tool");
    let (args, credential_overrides): (&[&str], &[&str]) = match agent {
        AgentId::ClaudeCode => (&["auth", "login"], CLAUDE_AUTH_OVERRIDES),
        AgentId::Codex => (&["login"], CODEX_AUTH_OVERRIDES),
        AgentId::GrokBuild => (
            &["login", "--device-auth"],
            &["GROK_API_KEY", "XAI_API_KEY", "XAI_BASE_URL"],
        ),
        // It asks for a code from the browser, so that the browser can be on
        // another device than gwt.
        AgentId::Antigravity => (&["login", "--no-browser"], &[]),
        AgentId::Copilot => {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Enter a fine-grained token in Accounts to sign in to Copilot.",
            ));
        }
        _ => unreachable!("supported pool tool"),
    };
    let user_home = user_home()?;
    let user_home = user_home.to_str().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "User home path is not valid Unicode",
        )
    })?;
    let mut env = HashMap::from([
        ("HOME".into(), user_home.to_owned()),
        ("USERPROFILE".into(), user_home.to_owned()),
    ]);
    let mut remove_env: Vec<_> = credential_overrides
        .iter()
        .map(|key| (*key).into())
        .collect();
    if let Some(home) = &account.credential_home {
        let path = Path::new(home);
        if !is_managed_home(&account.tool, &account.id, path) || !isolated_credentials(&agent, path)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "The managed account's credential path is unavailable.",
            ));
        }
        let home_key = home_env_key(&account.tool).expect("a tool with account homes");
        env.insert(home_key.into(), home.clone());
    } else {
        remove_env.extend(home_env_key(&account.tool).map(str::to_owned));
    }
    Ok(AccountLogin {
        program: agent.command().into(),
        args: args.iter().map(|arg| (*arg).into()).collect(),
        env,
        remove_env,
    })
}

/// Sign `tool` in the way it does on its own, without an account home of
/// gwt's.
pub fn own_login_command(tool: &str) -> io::Result<AccountLogin> {
    login_command(&crate::execution_environments::Account {
        id: tool.to_owned(),
        name: tool.to_owned(),
        tool: tool.to_owned(),
        credential_home: None,
        added_at: None,
        origin: None,
        sign_in_identity: None,
        api_key_end: None,
    })
}

/// Whether the sign-in of `account` is still here, but its maker no longer
/// takes it (scheduler FR-103).
pub(crate) fn sign_in_was_refused(account: &crate::execution_environments::Account) -> bool {
    let home = account.credential_home.as_deref().map(PathBuf::from);
    !account.uses_api_key()
        && home
            .or_else(|| usual_home(&account.tool))
            .is_some_and(|home| crate::sign_in_losses::is_lost(&account.tool, Some(&home)))
}

pub fn pool_sign_in(account: &crate::execution_environments::Account) -> Option<SignIn> {
    let home = account.credential_home.as_deref().map(Path::new);
    if home.is_some_and(|home| !is_managed_home(&account.tool, &account.id, home)) {
        return None;
    }
    if account.uses_api_key() {
        // The key is read when a session starts, not each time a screen asks.
        return home.map(|_| SignIn { identity: None });
    }
    if sign_in_was_refused(account) {
        return None;
    }
    if resolve_agent_id(&account.tool) == Some(AgentId::Copilot) {
        let identity = account.sign_in_identity.as_deref()?;
        if home.is_none() {
            return sign_in_state(&account.tool, None).filter(|state| {
                state
                    .identity
                    .as_deref()
                    .is_some_and(|actual| actual.eq_ignore_ascii_case(identity))
            });
        }
        let token = saved_copilot_token(&account.id)?;
        let cwd = user_home().ok()?;
        let (key, path) = account_launch_env(&account.tool, home)?;
        let env = HashMap::from([(key.into(), path)]);
        let removals: Vec<_> = COPILOT_ADOPTION_OVERRIDES
            .iter()
            .map(|key| (*key).into())
            .collect();
        let executable = copilot_executable(&HashMap::new(), &removals, &cwd)?;
        confirm_copilot_identity(identity, Some(token), |token| {
            copilot_status(&executable, token, &env, &removals, &cwd)
        })
        .ok()?;
        return Some(SignIn {
            identity: Some(identity.into()),
        });
    }
    sign_in_state(&account.tool, home)
}

pub fn home_env_key(tool: &str) -> Option<&'static str> {
    match resolve_agent_id(tool)? {
        AgentId::ClaudeCode => Some("CLAUDE_CONFIG_DIR"),
        AgentId::Codex => Some("CODEX_HOME"),
        AgentId::GrokBuild => Some("GROK_HOME"),
        AgentId::Copilot => Some("GH_CONFIG_DIR"),
        _ => None,
    }
}

/// `None` for the default account leaves the CLI's environment intact.
pub fn account_launch_env(tool: &str, home: Option<&Path>) -> Option<(&'static str, String)> {
    Some((home_env_key(tool)?, home?.to_str()?.to_owned()))
}

/// The home of the tool's own sign-in, the default account.
pub(crate) fn usual_home(tool: &str) -> Option<PathBuf> {
    Some(gwt_config::home::user_home()?.join(local_home_name(&resolve_agent_id(tool)?)?))
}

fn local_home_name(agent: &AgentId) -> Option<&'static str> {
    match agent {
        AgentId::ClaudeCode => Some(".claude"),
        AgentId::Codex => Some(".codex"),
        AgentId::GrokBuild => Some(".grok"),
        _ => None,
    }
}

/// Return positive local credential evidence. In particular, a provider's
/// installation or config directory alone does not establish a sign-in.
pub fn sign_in_state(tool: &str, home: Option<&Path>) -> Option<SignIn> {
    let agent = resolve_agent_id(tool)?;
    let user_home = gwt_config::home::user_home()?;
    if agent == AgentId::Copilot {
        if home.is_some() {
            return None;
        }
        let path = user_home.to_str()?.to_owned();
        let env = HashMap::from([
            ("HOME".to_string(), path.clone()),
            ("USERPROFILE".to_string(), path),
        ]);
        let remove_env: Vec<String> = COPILOT_ADOPTION_OVERRIDES
            .iter()
            .map(|key| (*key).into())
            .collect();
        let executable = copilot_executable(&env, &remove_env, &user_home)?;
        return copilot_status(&executable, None, &env, &remove_env, &user_home).map(|identity| {
            SignIn {
                identity: Some(identity),
            }
        });
    }

    if agent == AgentId::Antigravity {
        // It keeps one sign-in, in the credential store of the computer, and
        // says itself whether there is one.
        return antigravity_account()
            .filter(|account| account.signed_in && home.is_none())
            .map(|_| SignIn { identity: None });
    }
    let default_home = user_home.join(local_home_name(&agent)?);
    let effective_home = home.unwrap_or(&default_home);
    if home.is_some() && !isolated_credentials(&agent, effective_home) {
        return None;
    }
    let signed_in = if agent == AgentId::ClaudeCode {
        // Claude Code says it itself. It is asked once for each version of its
        // file; one that does not answer is not signed out by that.
        claude_file_says(effective_home) == Some(true)
            || cli_sign_in(&agent, home, &user_home)
                .unwrap_or_else(|| claude_file_looks_signed_in(effective_home))
    } else {
        has_file_sign_in(tool, effective_home)
            || cli_sign_in(&agent, home, &user_home) == Some(true)
    };
    signed_in.then_some(SignIn { identity: None })
}

/// The email address of the sign-in at `home` (`None` is the tool's own), for
/// a tool that keeps one where gwt can read it. It may be of an earlier
/// sign-in, so ask [`sign_in_state`] whether there is one.
pub fn account_email(tool: &str, home: Option<&Path>) -> Option<String> {
    let agent = resolve_agent_id(tool)?;
    if agent == AgentId::Antigravity {
        return antigravity_account()?.email.clone();
    }
    let home = match home {
        Some(home) => home.to_owned(),
        None => gwt_config::home::user_home()?.join(local_home_name(&agent)?),
    };
    match agent {
        AgentId::ClaudeCode => gwt_core::usage::claude::read_profile_account_email(&home),
        AgentId::Codex => fs::read_to_string(home.join("auth.json"))
            .ok()
            .and_then(|auth| gwt_core::usage::codex::parse_auth_account_label(&auth)),
        AgentId::GrokBuild => {
            let auth: Value =
                serde_json::from_slice(&fs::read(home.join("auth.json")).ok()?).ok()?;
            let mut profiles = auth.as_object()?.values();
            profiles
                .find_map(|profile| profile["email"].as_str())
                .map(str::to_owned)
        }
        _ => None,
    }
}

/// One version of the file Claude Code keeps a sign-in in. The file is Claude
/// Code's own: gwt never opens it, and asks `claude auth status` what it is.
type ClaudeFile = (Option<std::time::SystemTime>, u64);

/// Whether the file at each home holds the sign-in of a plan, as Claude Code
/// said of that version of it.
static CLAUDE_FILES: Mutex<BTreeMap<PathBuf, (ClaudeFile, bool)>> = Mutex::new(BTreeMap::new());

fn claude_file(home: &Path) -> Option<ClaudeFile> {
    let file = fs::metadata(home.join(".credentials.json")).ok()?;
    file.is_file().then(|| (file.modified().ok(), file.len()))
}

/// The file at each home that Claude Code was asked about and gave no answer
/// for: it is too old, or took too long. Nobody waits for it again so soon.
static CLAUDE_SILENT: Mutex<BTreeMap<PathBuf, (ClaudeFile, Instant)>> = Mutex::new(BTreeMap::new());

/// When Claude Code last gave no answer about this version of the file.
fn claude_was_silent(home: &Path) -> Option<Instant> {
    let file = claude_file(home)?;
    let silent = CLAUDE_SILENT.lock().unwrap_or_else(PoisonError::into_inner);
    silent
        .get(home)
        .filter(|(of, _)| *of == file)
        .map(|(_, at)| *at)
}

fn note_claude_silence(home: &Path, file: ClaudeFile) {
    CLAUDE_SILENT
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(home.to_path_buf(), (file, Instant::now()));
}

/// `None` while Claude Code was not asked about this version of the file.
pub(crate) fn claude_file_says(home: &Path) -> Option<bool> {
    let Some(file) = claude_file(home) else {
        return Some(false);
    };
    let known = CLAUDE_FILES.lock().unwrap_or_else(PoisonError::into_inner);
    let (of, plan) = known.get(home)?;
    (*of == file).then_some(*plan)
}

/// What `claude auth status` said about the file that is there now.
#[cfg(test)]
pub(crate) fn claude_said(home: &Path, answer: &str) {
    let answer = serde_json::from_str(answer).unwrap();
    let file = claude_file(home);
    if let Some(file) = file {
        note_claude_file(home, file, &answer);
    }
    note_claude_billing(home.to_path_buf(), file, &answer);
}

#[cfg(test)]
pub(crate) fn claude_said_nothing(home: &Path) {
    note_claude_silence(home, claude_file(home).unwrap());
}

/// Whether the file there holds a sign-in, or `None` while that needs asking:
/// Claude Code is asked in the background, for whoever looks next. Where it
/// gives no answer the files decide, so that a person who signed in again is
/// not asked for it for ever.
pub(crate) fn claude_file_settled(home: &Path) -> Option<bool> {
    let says = claude_file_says(home);
    if says.is_none() {
        let usual = usual_home("claude").is_some_and(|usual| usual == home);
        ask_claude_in_the_background((!usual).then_some(home), home);
        return (claude_was_silent(home).is_some() && claude_file_looks_signed_in(home))
            .then_some(true);
    }
    says
}

/// What the files show where Claude Code cannot be asked: it has a sign-in
/// file, and its profile names an account. Signing out takes both away.
fn claude_file_looks_signed_in(home: &Path) -> bool {
    // The usual home's profile is beside it.
    let profile = read_json(
        &match home.file_name().is_some_and(|name| name == ".claude") {
            true => home.with_file_name(".claude.json"),
            false => home.join(".claude.json"),
        },
    );
    claude_file(home).is_some() && profile.is_none_or(|profile| profile["oauthAccount"].is_object())
}

fn has_file_sign_in(tool: &str, home: &Path) -> bool {
    let read = |name| {
        let path = home.join(name);
        if !path.is_file() {
            return None;
        }
        let bytes = fs::read(path).ok()?;
        serde_json::from_slice::<Value>(&bytes).ok()
    };
    match resolve_agent_id(tool) {
        Some(AgentId::ClaudeCode) => {
            claude_file_says(home).unwrap_or_else(|| claude_file_looks_signed_in(home))
        }
        Some(AgentId::Codex) => {
            home.join("auth.json").is_file()
                && matches!(
                    crate::scheduler::provider_auth_state(
                        "codex",
                        &crate::scheduler::ProviderAuthProbe {
                            codex_home: Some(home),
                            ..Default::default()
                        }
                    ),
                    crate::scheduler::ProviderAuthState::Authenticated
                )
        }
        Some(AgentId::GrokBuild) => read("auth.json").is_some_and(|auth| {
            auth.as_object().is_some_and(|profiles| {
                profiles.values().any(|profile| {
                    // Without a refresh token, a sign-in ends when its key does.
                    let ended = profile["expires_at"]
                        .as_str()
                        .and_then(gwt_core::timestamp::UtcTimestamp::parse_rfc3339)
                        .is_some_and(|end| end <= gwt_core::timestamp::UtcTimestamp::now());
                    has_secret(&profile["refresh_token"]) || (has_secret(&profile["key"]) && !ended)
                })
            })
        }),
        _ => false,
    }
}

/// Whether Grok Build's own sign-in on this computer is over: it was signed
/// out, its key ended, or its maker refused it. A key of its own in the
/// environment or in Grok's settings needs no sign-in.
pub(crate) fn grok_is_signed_out() -> bool {
    let Some(home) = gwt_core::usage::grok::grok_home().filter(|home| home.is_dir()) else {
        return false;
    };
    // A command of the person's can sign Grok in too.
    let has_key = [
        "GROK_API_KEY",
        "XAI_API_KEY",
        "GROK_AUTH_PROVIDER_COMMAND",
        "GROK_AUTH_PATH",
    ]
    .iter()
    .any(|key| gwt_core::env::var(key).is_ok_and(|key| !key.trim().is_empty()))
        || fs::read_to_string(home.join("config.toml")).is_ok_and(|config| {
            ["api_key", "env_key", "auth_provider"]
                .iter()
                .any(|setting| config.contains(setting))
        });
    !has_key
        && (!has_file_sign_in("grok", &home) || crate::sign_in_losses::is_lost("grok", Some(&home)))
}

/// Whether each use of this account is billed instead of drawing on a plan:
/// an API key, or for Claude Code a cloud provider. Of the tools' own
/// sign-ins, only Codex and Claude Code say so.
pub(crate) fn is_billed_by_api_key(account: &crate::execution_environments::Account) -> bool {
    if account.uses_api_key() {
        return true;
    }
    let home = account.credential_home.as_deref().map(Path::new);
    let Some(used) = home
        .map(Path::to_path_buf)
        .or_else(|| usual_home(&account.tool))
    else {
        return false;
    };
    match resolve_agent_id(&account.tool) {
        Some(AgentId::Codex) => {
            read_json(&used.join("auth.json")).is_some_and(|auth| codex_auth_uses_api_key(&auth))
        }
        Some(AgentId::ClaudeCode) => claude_is_billed_by_use(home, &used, |key| {
            // The shell that runs the tests is not part of them.
            gwt_core::env::var(key).ok().filter(|_| !cfg!(test))
        }),
        _ => false,
    }
}

/// The last characters of the key a tool signs in with, as the tool keeps it:
/// they tell the person which key it is.
pub(crate) fn found_key_end(account: &crate::execution_environments::Account) -> Option<String> {
    let home = account.credential_home.as_deref().map(Path::new);
    let used = home
        .map(Path::to_path_buf)
        .or_else(|| usual_home(&account.tool))?;
    let key = match resolve_agent_id(&account.tool)? {
        AgentId::Codex => read_json(&used.join("auth.json"))?["OPENAI_API_KEY"].take(),
        AgentId::ClaudeCode => {
            let set = read_json(&used.join("settings.json"))
                .map(|mut settings| settings["env"]["ANTHROPIC_API_KEY"].take());
            let state = match home {
                Some(home) => home.join(".claude.json"),
                None => used.with_file_name(".claude.json"),
            };
            set.filter(has_secret)
                .or_else(|| Some(read_json(&state)?["primaryApiKey"].take()))?
        }
        _ => return None,
    };
    let key: Vec<char> = key.as_str()?.trim().chars().collect();
    // As much of a short one would be most of it.
    (key.len() > 12).then(|| key[key.len() - 4..].iter().collect())
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

/// What `claude auth status` said about a home without a sign-in file, which
/// is how macOS keeps one, and when. It is asked where a sign-in is looked
/// for, never here: this is read for every waiting task. A plan is only the one
/// of the file that was there. That each use is billed holds until Claude Code
/// says otherwise: forgetting it would let work start without a yes.
static CLAUDE_SAID_BILLED: Mutex<BTreeMap<PathBuf, SaidBilled>> = Mutex::new(BTreeMap::new());
type SaidBilled = (Option<ClaudeFile>, bool, Instant);

/// An answer this old is asked for again before a launch goes by it.
const CLAUDE_SAID_IS_FRESH: Duration = Duration::from_secs(60);
/// One that keeps work waiting is asked for again in the background.
const CLAUDE_ASKED_AGAIN: Duration = Duration::from_secs(10 * 60);

fn claude_said_billed(used: &Path) -> Option<(bool, Instant)> {
    let file = claude_file(used);
    let said = CLAUDE_SAID_BILLED
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    said.get(used)
        .filter(|(of, billed, _)| *billed || *of == file)
        .map(|(_, billed, at)| (*billed, *at))
}

/// Claude Code gave no answer, and no file tells whether the plan it named
/// before is still there.
fn forget_claude_plan(used: &Path) {
    CLAUDE_SAID_BILLED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .retain(|home, (_, billed, _)| *billed || home != used);
}

/// Whether Claude Code still has to say what the file of `account` is, so that
/// waiting for a yes may be over as soon as it did.
pub(crate) fn claude_file_is_unasked(account: &crate::execution_environments::Account) -> bool {
    let home = account.credential_home.as_deref().map(PathBuf::from);
    account.tool == "claude"
        && !account.uses_api_key()
        && home.or_else(|| usual_home("claude")).is_some_and(|used| {
            claude_file_says(&used).is_none() && claude_was_silent(&used).is_none()
        })
}

/// Keep how the sign-in that was there with `file` is paid for. One that is
/// gone leaves nothing to go by.
fn note_claude_billing(used: PathBuf, file: Option<ClaudeFile>, said: &Value) {
    let mut all = CLAUDE_SAID_BILLED
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if said["loggedIn"] == true {
        let billed = crate::setup_checks::claude_billed_by(said).is_some();
        all.insert(used, (file, billed, Instant::now()));
    } else {
        all.remove(&used);
    }
}

/// Ask Claude Code how this account is paid for, where no file says so. Run it
/// where work is about to start: it can take a moment.
pub(crate) fn learn_how_it_is_billed(account: &crate::execution_environments::Account) {
    let home = account.credential_home.as_deref().map(Path::new);
    let Some(used) = home.map(Path::to_path_buf).or_else(|| usual_home("claude")) else {
        return;
    };
    let of_file = claude_file_says(&used);
    let fresh =
        || claude_said_billed(&used).is_some_and(|(_, at)| at.elapsed() < CLAUDE_SAID_IS_FRESH);
    if account.tool != "claude"
        || account.uses_api_key()
        || of_file == Some(true)
        || (of_file.is_some() && fresh())
    {
        return;
    }
    sign_in_state("claude", home);
}

/// Claude Code signs in with an API key or through a cloud provider where its
/// settings or this computer's environment say so, or where no plan's sign-in
/// is kept beside a saved key.
fn claude_is_billed_by_use(
    home: Option<&Path>,
    used: &Path,
    env: impl Fn(&str) -> Option<String>,
) -> bool {
    const CLOUDS: [&str; 3] = [
        "CLAUDE_CODE_USE_BEDROCK",
        "CLAUDE_CODE_USE_VERTEX",
        "CLAUDE_CODE_USE_FOUNDRY",
    ];
    let says = |text: &str| !matches!(text.trim(), "" | "0" | "false");
    let set = |value: &Value| match value {
        Value::String(text) => says(text),
        Value::Bool(on) => *on,
        Value::Number(_) => value.as_i64() != Some(0),
        _ => false,
    };
    let by_settings = read_json(&used.join("settings.json")).is_some_and(|settings| {
        let of_env = |key: &str| set(&settings["env"][key]);
        set(&settings["apiKeyHelper"])
            || of_env("ANTHROPIC_API_KEY")
            || CLOUDS.iter().any(|key| of_env(key))
    });
    if by_settings
        || CLOUDS
            .iter()
            .any(|key| env(key).is_some_and(|on| says(&on)))
    {
        return true;
    }
    // The file can be large, so it is read only where it decides.
    let state = || {
        read_json(&match home {
            Some(home) => home.join(".claude.json"),
            None => used.with_file_name(".claude.json"),
        })
    };
    let said = claude_said_billed(used);
    // Only Claude Code's own word lets work go on beside a key.
    let on_a_plan = claude_file_says(used) == Some(true) || said.is_some_and(|(billed, _)| !billed);
    if let Some(key) = env("ANTHROPIC_API_KEY").filter(|key| says(key)) {
        // Beside a plan it counts once the person let Claude Code use it.
        let end: Vec<char> = key.trim().chars().rev().take(20).collect();
        let end: String = end.into_iter().rev().collect();
        let let_in = || {
            state().is_some_and(|state| {
                state["customApiKeyResponses"]["approved"]
                    .as_array()
                    .is_some_and(|keys| keys.iter().any(|key| key.as_str() == Some(&end)))
            })
        };
        if !on_a_plan || let_in() {
            ask_claude_in_the_background(home, used);
            return true;
        }
    }
    if on_a_plan {
        return false;
    }
    let billed = said.is_some() || state().is_some_and(|state| has_secret(&state["primaryApiKey"]));
    if billed {
        ask_claude_in_the_background(home, used);
    }
    billed
}

/// Work waits for this: nobody asked yet, or a person may have signed in to a
/// plan since.
fn ask_claude_in_the_background(home: Option<&Path>, used: &Path) {
    type Ask = (Instant, Option<ClaudeFile>);
    static ASKED: Mutex<BTreeMap<PathBuf, Ask>> = Mutex::new(BTreeMap::new());
    if cfg!(test) {
        return;
    }
    let mut asked = ASKED.lock().unwrap_or_else(PoisonError::into_inner);
    // A file it did not answer about yet keeps work waiting too.
    let again = match claude_file_says(used) {
        Some(_) => CLAUDE_ASKED_AGAIN,
        None => CLAUDE_SAID_IS_FRESH,
    };
    let file = claude_file(used);
    if asked
        .get(used)
        .is_some_and(|(at, of)| *of == file && at.elapsed() < again)
    {
        return;
    }
    asked.insert(used.to_path_buf(), (Instant::now(), file));
    let home = home.map(Path::to_path_buf);
    gwt_core::named_thread::spawn("gwt-sign-in-look", move || {
        sign_in_state("claude", home.as_deref())
    });
}

/// Whether nothing in the files of `account` says that it is signed in. A
/// person who signed out leaves it like one who never signed in, so this alone
/// does not tell them apart.
pub(crate) fn files_show_no_sign_in(account: &crate::execution_environments::Account) -> bool {
    let own = account.credential_home.as_deref().map(PathBuf::from);
    let Some(home) = own.clone().or_else(|| usual_home(&account.tool)) else {
        return false;
    };
    let home = home.as_path();
    if account.uses_api_key() || has_file_sign_in(&account.tool, home) {
        return false;
    }
    match resolve_agent_id(&account.tool) {
        Some(AgentId::ClaudeCode) => {
            claude_said_billed(home).is_none()
                && read_json(&match own {
                    Some(_) => home.join(".claude.json"),
                    None => home.with_file_name(".claude.json"),
                })
                .is_none_or(|state| {
                    !state["oauthAccount"].is_object() && !has_secret(&state["primaryApiKey"])
                })
        }
        Some(AgentId::Codex) => {
            // Codex can be set to keep its sign-in outside its files.
            let elsewhere = usual_home("codex")
                .and_then(|home| fs::read_to_string(home.join("config.toml")).ok())
                .is_some_and(|config| config.contains("cli_auth_credentials_store"));
            !elsewhere && !home.join("auth.json").exists()
        }
        Some(AgentId::GrokBuild) => true,
        _ => false,
    }
}

fn codex_auth_uses_api_key(auth: &Value) -> bool {
    if let Some(mode) = auth["auth_mode"].as_str() {
        return mode.eq_ignore_ascii_case("apikey");
    }
    has_secret(&auth["OPENAI_API_KEY"])
        && !has_secret(&auth["tokens"]["access_token"])
        && !has_secret(&auth["tokens"]["refresh_token"])
}

fn credential_paths(agent: &AgentId) -> &[&str] {
    match agent {
        AgentId::ClaudeCode => &[".credentials.json", ".claude.json"],
        AgentId::Codex | AgentId::GrokBuild => &["auth.json"],
        _ => &[],
    }
}

fn isolated_credentials(agent: &AgentId, home: &Path) -> bool {
    home.is_dir()
        && credential_paths(agent)
            .iter()
            .all(|name| match home.join(name).symlink_metadata() {
                Ok(metadata) => metadata.is_file() && !is_link(&metadata),
                Err(error) => error.kind() == io::ErrorKind::NotFound,
            })
}

fn has_secret(value: &Value) -> bool {
    value.as_str().is_some_and(|value| !value.trim().is_empty())
}

/// `None` where the tool cannot be asked, or did not answer.
fn cli_sign_in(agent: &AgentId, home: Option<&Path>, user_home: &Path) -> Option<bool> {
    let (args, credential_overrides): (&[&str], &[&str]) = match agent {
        AgentId::ClaudeCode => (&["auth", "status", "--json"], CLAUDE_AUTH_OVERRIDES),
        AgentId::Codex => (&["login", "status"], CODEX_AUTH_OVERRIDES),
        _ => return None,
    };
    // On Claude Code an auth-status request can initialize a missing
    // configuration. Only probe a home with existing Claude state.
    let asked = home.map_or_else(|| user_home.join(".claude"), Path::to_path_buf);
    let file = claude_file(&asked);
    if agent == &AgentId::ClaudeCode
        && file.is_none()
        && !home.unwrap_or(user_home).join(".claude.json").is_file()
    {
        return None;
    }
    if agent == &AgentId::ClaudeCode
        && claude_was_silent(&asked).is_some_and(|at| at.elapsed() < CLAUDE_SAID_IS_FRESH)
    {
        return None;
    }
    let output = account_cli(
        agent,
        home,
        user_home,
        "Check local CLI sign-in",
        args,
        credential_overrides,
    );
    if agent != &AgentId::ClaudeCode {
        return Some(output?.success());
    }
    let said = output
        .and_then(|output| serde_json::from_str::<Value>(&output.stdout).ok())
        .and_then(|body| Some((body["loggedIn"].as_bool()?, body)));
    let Some((signed_in, body)) = said else {
        match file {
            Some(file) => note_claude_silence(&asked, file),
            None => forget_claude_plan(&asked),
        }
        return None;
    };
    if let Some(file) = file {
        note_claude_file(&asked, file, &body);
    }
    note_claude_billing(asked, file, &body);
    Some(signed_in)
}

/// Keep what `claude auth status` said about `file`, the version that was
/// there when it was asked.
fn note_claude_file(home: &Path, file: ClaudeFile, said: &Value) {
    let plan = said["loggedIn"] == true && said["authMethod"] == "claude.ai";
    CLAUDE_FILES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(home.to_path_buf(), (file, plan));
}

/// The accounts a tool is being asked about, by its command and their home.
static BEING_ASKED: Mutex<BTreeSet<Asked>> = Mutex::new(BTreeSet::new());
type Asked = (&'static str, Option<PathBuf>);

/// Says when the tool has ended, however it does.
struct BeingAsked(Asked);

impl BeingAsked {
    /// `None` while the tool is still busy with the question before.
    fn begin(asked: Asked) -> Option<Self> {
        let mut busy = BEING_ASKED.lock().unwrap_or_else(PoisonError::into_inner);
        busy.insert(asked.clone()).then(|| Self(asked))
    }
}

impl Drop for BeingAsked {
    fn drop(&mut self) {
        let mut busy = BEING_ASKED.lock().unwrap_or_else(PoisonError::into_inner);
        busy.remove(&self.0);
    }
}

/// What `ask` says within `wait`. It goes on to its own end when it does not,
/// and the same question is not asked beside it.
fn said_within<T: Send + 'static>(
    wait: Duration,
    asked: Asked,
    ask: impl FnOnce() -> Option<T> + Send + 'static,
) -> Option<T> {
    let being_asked = BeingAsked::begin(asked)?;
    let (said, hear) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let answer = ask();
        drop(being_asked);
        said.send(answer)
    });
    hear.recv_timeout(wait).ok()?
}

/// What Claude Code answers when it is asked how much of its plan is left. It
/// signs in by itself, as in a session; gwt only reads the answer.
pub(crate) fn ask_claude_usage(home: Option<&Path>) -> Option<String> {
    let home = home.map(Path::to_path_buf);
    said_within(USAGE_WAIT, ("claude", home.clone()), move || {
        claude_usage(home.as_deref())
    })
}

fn claude_usage(home: Option<&Path>) -> Option<String> {
    // A folder without a project, so that there is none for it to look into.
    let nowhere = gwt_core::paths::gwt_home().join("tmp").join("claude-usage");
    fs::create_dir_all(&nowhere).ok()?;
    account_cli_in(
        &nowhere,
        USAGE_TIMEOUT,
        &AgentId::ClaudeCode,
        home,
        &user_home().ok()?,
        "Read Claude plan usage",
        gwt_core::usage::claude::USAGE_QUESTION,
        CLAUDE_AUTH_OVERRIDES,
    )
    .filter(process_console::SpawnOutput::success)
    .map(|output| output.stdout)
}

/// What Codex says is left of the plan `home` is signed in to. It signs in by
/// itself, as in a session; gwt only reads the answer.
pub(crate) fn ask_codex_limits(home: &Path) -> Option<gwt_core::usage::codex::CodexAccount> {
    let home = home.to_path_buf();
    said_within(USAGE_WAIT, ("codex", Some(home.clone())), move || {
        codex_limits(&home)
    })
}

fn codex_limits(home: &Path) -> Option<gwt_core::usage::codex::CodexAccount> {
    if cfg!(test) || gwt_config::home::gwt_home_override().is_some() {
        return None;
    }
    let nowhere = gwt_core::paths::gwt_home().join("tmp").join("codex-limits");
    fs::create_dir_all(&nowhere).ok()?;
    let answer = crate::provider_reset::codex::CodexResetClient::limits(
        Path::new(AgentId::Codex.command()),
        &nowhere,
        &user_home().ok()?,
        home,
        USAGE_TIMEOUT,
    )
    .inspect_err(|error| tracing::debug!(%error, "Codex did not say what is left of its plan"))
    .ok()?;
    gwt_core::usage::codex::parse_answered_limits(&answer)
}

/// The name of the plan Claude Code is signed in to, like `max`.
pub(crate) fn ask_claude_plan(home: Option<&Path>) -> Option<String> {
    let output = account_cli(
        &AgentId::ClaudeCode,
        home,
        &user_home().ok()?,
        "Read the Claude plan",
        &["auth", "status", "--json"],
        CLAUDE_AUTH_OVERRIDES,
    )?;
    let said = serde_json::from_str::<Value>(&output.stdout).ok()?;
    said["subscriptionType"].as_str().map(str::to_owned)
}

/// Run the provider's own command against one account home, isolated from the
/// credentials in this process's environment. Never in a test or a relocated
/// gwt home, which must not reach the person's real sign-ins.
fn account_cli(
    agent: &AgentId,
    home: Option<&Path>,
    user_home: &Path,
    label: &str,
    args: &[&str],
    credential_overrides: &[&str],
) -> Option<process_console::SpawnOutput> {
    account_cli_in(
        user_home,
        PROBE_TIMEOUT,
        agent,
        home,
        user_home,
        label,
        args,
        credential_overrides,
    )
}

#[allow(clippy::too_many_arguments)]
fn account_cli_in(
    folder: &Path,
    timeout: Duration,
    agent: &AgentId,
    home: Option<&Path>,
    user_home: &Path,
    label: &str,
    args: &[&str],
    credential_overrides: &[&str],
) -> Option<process_console::SpawnOutput> {
    if cfg!(test) || gwt_config::home::gwt_home_override().is_some() {
        return None;
    }
    let key = home_env_key(agent.command())?;
    let mut options = SpawnOptions::new(label)
        .env("HOME", user_home)
        .env("USERPROFILE", user_home)
        .current_dir(folder.to_path_buf())
        .capture(true, false)
        .forward_output(false);
    options = if let Some(home) = home {
        options.env(key, home)
    } else {
        options.env_remove(key)
    };
    for key in credential_overrides {
        options = options.env_remove(key);
    }
    spawn_logged_blocking_with_deadline(
        &process_console::global(),
        ProcessKind::AgentBootstrap,
        agent.command(),
        args,
        options,
        Instant::now() + timeout,
    )
    .ok()
}

/// Verified provider program and optional in-memory credential for its child.
pub struct VerifiedCopilot {
    pub executable: PathBuf,
    pub token: Option<String>,
}

/// Validate the installed program and same credential source the child
/// will use. An isolated token leaves this function only after login matches.
pub fn verified_copilot_launch(
    account_id: &str,
    home: Option<&Path>,
    expected_identity: &str,
    env: &HashMap<String, String>,
    remove_env: &[String],
    cwd: &Path,
) -> Result<VerifiedCopilot, &'static str> {
    let trusted_home = gwt_config::home::user_home().ok_or("Could not locate the user home")?;
    let installed = copilot_executable(&HashMap::new(), &[], &trusted_home);
    let executable = copilot_executable(env, remove_env, cwd)
        .filter(|candidate| installed.as_ref() == Some(candidate))
        .filter(|candidate| {
            cwd.canonicalize()
                .is_ok_and(|root| !candidate.starts_with(root))
        })
        .ok_or("The launch does not use the installed Copilot executable")?;
    let (token, env_override) = if let Some(home) = home {
        let (key, value) =
            account_launch_env("gh", Some(home)).ok_or("Copilot credential home is not valid")?;
        let token = saved_copilot_token(account_id).ok_or(
            "The token of this Copilot account is no longer in this computer's credential store",
        )?;
        let mut env = env.clone();
        env.insert(key.into(), value);
        (Some(token), Some(env))
    } else {
        (None, None)
    };
    let token = confirm_copilot_identity(expected_identity, token, |token| {
        copilot_status(
            &executable,
            token,
            env_override.as_ref().unwrap_or(env),
            remove_env,
            cwd,
        )
    })?;
    Ok(VerifiedCopilot { executable, token })
}

fn confirm_copilot_identity(
    expected: &str,
    token: Option<String>,
    status: impl FnOnce(Option<&str>) -> Option<String>,
) -> Result<Option<String>, &'static str> {
    let actual = status(token.as_deref()).ok_or("Could not verify the Copilot account")?;
    if !expected.eq_ignore_ascii_case(&actual) {
        return Err("Copilot authentication belongs to a different account");
    }
    Ok(token)
}

pub(crate) fn verify_copilot_enrollment(login: &str, token: &str) -> io::Result<String> {
    let cwd = user_home()?;
    let removals: Vec<_> = COPILOT_ADOPTION_OVERRIDES
        .iter()
        .map(|key| (*key).into())
        .collect();
    let executable = copilot_executable(&HashMap::new(), &removals, &cwd)
        .ok_or_else(|| io::Error::other("Install Copilot CLI before adding a Copilot account."))?;
    let probe_home = tempfile::tempdir()?;
    let path = probe_home
        .path()
        .to_str()
        .ok_or_else(|| io::Error::other("Copilot probe path is not valid Unicode."))?;
    let env = HashMap::from([
        ("COPILOT_HOME".into(), path.into()),
        ("GH_CONFIG_DIR".into(), path.into()),
    ]);
    copilot_enrollment_identity(login, token, |token| {
        copilot_status(&executable, Some(token), &env, &removals, &cwd)
    })
}

fn copilot_enrollment_identity(
    login: &str,
    token: &str,
    probe: impl FnOnce(&str) -> Option<String>,
) -> io::Result<String> {
    let login = login.trim();
    if login.is_empty()
        || login.len() > 39
        || !login
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    {
        return Err(io::Error::other("Enter a valid GitHub login."));
    }
    if !token.strip_prefix("github_pat_").is_some_and(|body| {
        !body.is_empty()
            && body.len() <= 256
            && body
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    }) {
        return Err(io::Error::other(
            "Enter a fine-grained GitHub personal access token.",
        ));
    }
    let identity = format!("github.com/{}", login.to_ascii_lowercase());
    let actual =
        probe(token).ok_or_else(|| io::Error::other("Could not verify the Copilot account."))?;
    if !identity.eq_ignore_ascii_case(&actual) {
        return Err(io::Error::other(
            "Copilot authentication belongs to a different account.",
        ));
    }
    Ok(identity)
}

fn saved_copilot_token(id: &str) -> Option<String> {
    let token = OsSecretStore::COPILOT_TOKENS.get(id).ok()?;
    token.filter(|token| !token.is_empty())
}

pub(crate) fn save_copilot_token(id: &str, token: &str, replace: bool) -> io::Result<()> {
    keep_copilot_token(&OsSecretStore::COPILOT_TOKENS, id, token, replace)
}

/// Without `replace`, a token that another account left under this id is not
/// written over.
fn keep_copilot_token(
    tokens: &dyn SecretStore,
    id: &str,
    token: &str,
    replace: bool,
) -> io::Result<()> {
    if !replace && tokens.get(id).map_err(io::Error::other)?.is_some() {
        return Err(io::Error::other(
            "This computer already keeps a Copilot token for this account.",
        ));
    }
    tokens.put(id, token).map_err(io::Error::other)
}

pub(crate) fn remove_copilot_token(id: &str) {
    if let Err(error) = OsSecretStore::COPILOT_TOKENS.delete(id) {
        tracing::warn!(%error, "Could not remove an unused Copilot token");
    }
}

mod sign_in_removal;
pub(crate) use sign_in_removal::note_api_key;
pub use sign_in_removal::{remove_requested_sign_ins, request_sign_in_removal};

fn copilot_executable(
    env: &HashMap<String, String>,
    remove_env: &[String],
    cwd: &Path,
) -> Option<PathBuf> {
    let value = |key| {
        if let Some((_, value)) = env.iter().find(|(name, _)| env_key_matches(name, key)) {
            return (!value.is_empty()).then(|| std::ffi::OsString::from(value));
        }
        if remove_env
            .iter()
            .any(|removed| env_key_matches(removed, key))
        {
            return None;
        }
        gwt_core::env::var_os(key).filter(|value| !value.is_empty())
    };
    if let Some(path) = value("PATH") {
        for directory in std::env::split_paths(&path) {
            if let Ok(binary) = which::which_in("copilot", Some(&directory), cwd) {
                return if directory.is_absolute() {
                    binary.canonicalize().ok()
                } else {
                    None
                };
            }
        }
    }

    let gh_data = value("XDG_DATA_HOME")
        .map(PathBuf::from)
        .map(|path| path.join("gh"))
        .or_else(|| {
            if cfg!(windows) {
                return value("LOCALAPPDATA").map(|path| PathBuf::from(path).join("GitHub CLI"));
            }
            None
        })
        .or_else(|| {
            value(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
                .map(|path| PathBuf::from(path).join(".local/share/gh"))
        })?;
    let name = if cfg!(windows) {
        "copilot.exe"
    } else {
        "copilot"
    };
    let binary = gh_data.join("copilot").join(name);
    if binary.is_absolute() && binary.is_file() {
        return binary.canonicalize().ok();
    }
    None
}

fn env_key_matches(left: &str, right: &str) -> bool {
    if cfg!(windows) {
        left.eq_ignore_ascii_case(right)
    } else {
        left == right
    }
}

fn copilot_status(
    executable: &Path,
    token: Option<&str>,
    env: &HashMap<String, String>,
    remove_env: &[String],
    cwd: &Path,
) -> Option<String> {
    if cfg!(test) || gwt_config::home::gwt_home_override().is_some() {
        return None;
    }
    let run = || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .ok()?
            .block_on(async {
                tokio::time::timeout(
                    PROBE_TIMEOUT,
                    copilot_status_rpc(executable, token, env, remove_env, cwd),
                )
                .await
                .ok()
                .flatten()
            })
    };
    if tokio::runtime::Handle::try_current().is_ok() {
        return std::thread::scope(|scope| scope.spawn(run).join().ok().flatten());
    }
    run()
}

async fn copilot_status_rpc(
    executable: &Path,
    token: Option<&str>,
    env: &HashMap<String, String>,
    remove_env: &[String],
    cwd: &Path,
) -> Option<String> {
    let mut request = gwt_core::process::ProcessPlanRequest::new(executable)
        .args(["--server", "--stdio"])
        .current_dir(cwd);
    for key in remove_env {
        request = request.env_remove(key);
    }
    for (key, value) in env {
        request = request.env(key, value);
    }
    request = request
        .env("COPILOT_GH", "true")
        .env("COPILOT_AUTO_UPDATE", "false")
        .env("COPILOT_ALLOW_ALL", "false")
        .env("GITHUB_COPILOT_PROMPT_MODE_EXTENSIONS", "false")
        .env("GITHUB_COPILOT_PROMPT_MODE_REPO_HOOKS", "false")
        .env("GITHUB_COPILOT_PROMPT_MODE_WORKSPACE_MCP", "false");
    if let Some(token) = token {
        request = request
            .args([format!("--secret-env-vars={COPILOT_TOKEN_ENV}")])
            .env(COPILOT_TOKEN_ENV, token);
    }
    // The gh wrapper downloads a missing executable. Probing the same
    // already available binary avoids installation during startup.
    let mut child = gwt_core::process::resolved_tokio_command(request)
        .ok()?
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    let mut input = child.stdin.take()?;
    let mut output = BufReader::new(child.stdout.take()?);
    let request = r#"{"jsonrpc":"2.0","id":1,"method":"auth.getStatus","params":{}}"#;
    let frame = format!("Content-Length: {}\r\n\r\n{request}", request.len());
    input.write_all(frame.as_bytes()).await.ok()?;

    // A small bounded response contains only status metadata. Ignore
    // notifications until the reply to our request is received.
    for _ in 0..8 {
        let mut length = None;
        for _ in 0..8 {
            let mut header = String::new();
            (&mut output).take(256).read_line(&mut header).await.ok()?;
            if header == "\r\n" {
                break;
            }
            if let Some(value) = header.strip_prefix("Content-Length:") {
                length = value.trim().parse::<usize>().ok();
            }
        }
        let length = length.filter(|length| *length <= 16 * 1024)?;
        let mut body = vec![0; length];
        output.read_exact(&mut body).await.ok()?;
        let response = serde_json::from_slice::<Value>(&body).ok()?;
        if response["id"].as_u64() == Some(1) {
            return parse_copilot_status(&response, token.is_some());
        }
    }
    None
}

fn parse_copilot_status(response: &Value, require_env_token: bool) -> Option<String> {
    let result = response.get("result")?;
    if result["isAuthenticated"].as_bool() != Some(true) {
        return None;
    }
    if require_env_token && !matches!(result["authType"].as_str(), Some("env" | "token")) {
        return None;
    }
    let login = result["login"].as_str()?.trim();
    let host = result["host"].as_str().unwrap_or("github.com");
    let host = host
        .strip_prefix("https://")
        .unwrap_or(host)
        .trim_end_matches('/');
    // Include the host because a login alone is ambiguous across GitHub
    // installations. Keep status values safe to display and persist.
    let is_login =
        |character: u8| character.is_ascii_alphanumeric() || matches!(character, b'-' | b'_');
    let is_host =
        |character: u8| character.is_ascii_alphanumeric() || matches!(character, b'-' | b'.');
    (!login.is_empty()
        && login.len() <= 128
        && login.bytes().all(is_login)
        && !host.is_empty()
        && host.len() <= 253
        && host.bytes().all(is_host))
    .then(|| format!("{host}/{login}").to_ascii_lowercase())
}

fn normal_component(name: &str) -> bool {
    !name.contains(['/', '\\', ':', '\0'])
        && !name.ends_with(['.', ' '])
        && matches!(
            (
                Path::new(name).components().next(),
                Path::new(name).components().count()
            ),
            (Some(Component::Normal(_)), 1)
        )
}

fn user_home() -> io::Result<PathBuf> {
    gwt_config::home::user_home()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Could not locate the user home"))
}

/// Prepare the account's home and link only the provider's shared paths.
/// Claude conversations stay in the home that owns them.
pub fn prepare(tool: &str, account_id: &str) -> io::Result<PathBuf> {
    prepare_at(&user_home()?, tool, account_id)
}

/// A previously removed account may still have a home while its session
/// finishes. Do not assign that home to a new account.
pub(crate) fn managed_home_exists(tool: &str, account_id: &str) -> io::Result<bool> {
    managed_home(&user_home()?, tool, account_id, false).map(|home| home.is_some())
}

/// Remove only the exact gwt-managed home for this account.
pub fn remove(tool: &str, account_id: &str) -> io::Result<()> {
    remove_at(&user_home()?, tool, account_id)
}

/// Confirm a stored home is the expected existing directory for this account.
pub fn is_managed_home(tool: &str, account_id: &str, home: &Path) -> bool {
    user_home()
        .and_then(|root| managed_home(&root, tool, account_id, false))
        .is_ok_and(|managed| managed.is_some_and(|(_, path)| path == home))
}

/// Read-only callers can still display legacy sessions from the default home.
/// Never fall back to that home for a missing or invalid managed account.
pub fn claude_session_home(session: &gwt_agent::Session) -> Option<PathBuf> {
    if session.execution_account.is_none() {
        return gwt_core::usage::claude::claude_home();
    }
    account_session_home(
        session,
        "claude",
        "CLAUDE_CONFIG_DIR",
        ".claude",
        "projects",
    )
}

/// The home whose `sessions` hold the conversations of a Grok Build Session.
pub fn grok_session_home(session: &gwt_agent::Session) -> Option<PathBuf> {
    if session.execution_account.is_none() {
        return gwt_core::usage::grok::grok_home();
    }
    account_session_home(session, "grok", "GROK_HOME", ".grok", "sessions")
}

fn account_session_home(
    session: &gwt_agent::Session,
    tool: &str,
    env_key: &str,
    usual: &str,
    store: &str,
) -> Option<PathBuf> {
    let account = session.execution_account.as_ref()?;
    // A model server has no home of its own; the tool uses its usual one.
    if !(account.env_key == env_key || account.is_model_server())
        || account.account_id.trim().is_empty()
    {
        return None;
    }
    let Some(path) = account.credential_home.as_deref() else {
        // The enrolled default account uses the same HOME as sign_in_state.
        // On Windows the OS profile can differ from the launch environment.
        return user_home().ok().map(|home| home.join(usual));
    };
    let home = Path::new(path);
    has_own_history(tool, &account.account_id, home, store).then(|| home.to_owned())
}

/// Every place where Claude accounts keep conversations: the default home and
/// the home of each added account.
pub(crate) fn claude_history_homes(store: &crate::execution_environments::Store) -> Vec<PathBuf> {
    history_homes(
        store,
        "claude",
        "projects",
        gwt_core::usage::claude::claude_home(),
    )
}

/// The same for Grok accounts.
pub(crate) fn grok_history_homes(store: &crate::execution_environments::Store) -> Vec<PathBuf> {
    history_homes(
        store,
        "grok",
        "sessions",
        gwt_core::usage::grok::grok_home(),
    )
}

fn history_homes(
    store: &crate::execution_environments::Store,
    tool: &str,
    history: &str,
    default: Option<PathBuf>,
) -> Vec<PathBuf> {
    let added = store.accounts.iter().filter_map(|account| {
        let home = Path::new(account.credential_home.as_deref()?);
        let own = account.tool == tool && has_own_history(tool, &account.id, home, history);
        own.then(|| home.to_owned())
    });
    default.into_iter().chain(added).collect()
}

/// An older account's home links to the history of the default one.
fn has_own_history(tool: &str, account_id: &str, home: &Path, store: &str) -> bool {
    is_managed_home(tool, account_id, home)
        && home
            .join(store)
            .symlink_metadata()
            .is_ok_and(|store| store.is_dir() && !is_link(&store))
}

/// The opaque fingerprint of the Claude account signed in to the given
/// credential home (`None` is the default `~/.claude`). It is derived from
/// profile metadata only, so a token refresh keeps it. `None` when the owner
/// cannot be confirmed.
pub fn claude_owner_identity(credential_home: Option<&str>) -> Option<String> {
    let home = match credential_home {
        Some(path) => PathBuf::from(path),
        None => user_home().ok()?.join(".claude"),
    };
    gwt_core::usage::claude::read_profile_account_identity(&home)
}

/// Whose plan an account is signed in to, as an opaque fingerprint: the person
/// and the workspace. Read from local files only.
pub(crate) fn sign_in_owner(account: &crate::execution_environments::Account) -> Option<String> {
    let home = account.credential_home.as_deref();
    if account.uses_api_key() {
        return None;
    }
    match resolve_agent_id(&account.tool)? {
        AgentId::ClaudeCode => claude_owner_identity(home),
        AgentId::Codex => gwt_core::usage::codex::read_auth_account_identity(
            &home
                .map(PathBuf::from)
                .or_else(gwt_core::usage::codex::codex_home)?,
        ),
        _ => None,
    }
}

/// Whether the account signed in now is the one that started the recorded
/// Claude conversation. The default home is shared by every sign-in, so it
/// requires a recorded owner; a managed home is checked when one was recorded.
pub fn claude_conversation_owner_confirmed(account: &gwt_agent::ExecutionAccount) -> bool {
    let current = account
        .owner_identity
        .as_ref()
        .and_then(|_| claude_owner_identity(account.credential_home.as_deref()));
    claude_conversation_owner_matches(account, current.as_deref())
}

pub(crate) fn claude_conversation_owner_matches(
    account: &gwt_agent::ExecutionAccount,
    current: Option<&str>,
) -> bool {
    match account.owner_identity.as_deref() {
        Some(owner) => current == Some(owner),
        // No sign-in owns a conversation on the user's own server.
        None => account.credential_home.is_some() || account.is_model_server(),
    }
}

/// Called after validating the selected account's managed home, right before
/// the tool starts in `folder`. Previously enrolled accounts may still have the
/// original shared history link.
pub(crate) fn prepare_claude_home(home: &Path, folder: &Path) -> io::Result<()> {
    let user_home = user_home()?;
    private_claude_projects(&user_home, home)?;
    take_over_given_answers(&user_home, home, folder)
}

/// Claude Code asks its first questions in every home it has not run in. The
/// person answered them in their usual home, so an added account goes on where
/// nobody watches. What tools may do, a sign-in and terms are asked for each
/// account, and the usual home is only read.
fn take_over_given_answers(user_home: &Path, home: &Path, folder: &Path) -> io::Result<()> {
    let path = home.join(".claude.json");
    let usual_path = user_home.join(".claude.json");
    // Nobody answers, and no other start passes an answer on, until this one
    // is kept. Without that only the welcome is taken over.
    let answers = crate::project_trust::hold(folder)
        .inspect_err(|error| tracing::warn!(%error, "an added account may ask again"))
        .ok()
        .filter(|_| !crate::project_trust::is_left_in_a_tool(folder));
    let gwt_wrote_it = crate::project_trust::told_claude(folder, &usual_path);
    let Some(usual) = read_json(&usual_path) else {
        return Ok(());
    };
    let trusts = std::cell::Cell::new(false);
    let take_over = |state: &mut serde_json::Map<String, Value>| {
        let welcome = skip_the_welcome_seen_before(&usual, state);
        trusts.set(answers.is_some() && trust_what_was_trusted_before(&usual, state, folder));
        trusts.get() || welcome
    };
    // A yes from gwt goes from here as well when it is taken back
    // (agent-management FR-263).
    let note = || -> io::Result<()> {
        let place = place_claude_trusts(folder).filter(|_| gwt_wrote_it && trusts.get());
        if let (Some(place), Some(answers)) = (place, &answers) {
            let state = path.clone();
            let told = crate::project_trust::Told::Claude { state, place };
            answers.passed_on(folder, told)?;
        }
        Ok(())
    };
    let may_ask_again = |error: io::Error| {
        tracing::warn!(path = %path.display(), %error, "an added account may ask again");
    };
    if path.exists() {
        // Claude Code asks in the terminal what it is not told here. A file
        // that it can't read either is left to it.
        if let Err(error) = change_claude_state(&path, take_over).and_then(|_| note()) {
            may_ask_again(error);
        }
        return Ok(());
    }
    let mut state = serde_json::Map::new();
    if !take_over(&mut state) {
        return Ok(());
    }
    let body = serde_json::to_vec_pretty(&state).map_err(io::Error::other)?;
    gwt_core::atomic_file::write_atomic_private(&path, &body)?;
    if let Err(error) = note() {
        may_ask_again(error);
    }
    Ok(())
}

/// The welcome and the choice of a text style wait for a key.
fn skip_the_welcome_seen_before(usual: &Value, state: &mut serde_json::Map<String, Value>) -> bool {
    const WELCOME: [&str; 3] = ["hasCompletedOnboarding", "lastOnboardingVersion", "theme"];
    let seen = Value::Bool(true);
    if state.get(WELCOME[0]) == Some(&seen) || usual[WELCOME[0]] != seen {
        return false;
    }
    for name in WELCOME {
        if let Some(answer) = usual.get(name) {
            state.insert(name.to_string(), answer.clone());
        }
    }
    true
}

const TRUSTED: &str = "hasTrustDialogAccepted";

/// Whether the repository the tool starts in is trusted. Only a yes the person
/// gave in their usual home for this very place counts, or for the folder that
/// held the repository before gwt changed its layout, and an answer the added
/// account already has stays.
fn trust_what_was_trusted_before(
    usual: &Value,
    state: &mut serde_json::Map<String, Value>,
    folder: &Path,
) -> bool {
    let Some(place) = place_claude_trusts(folder) else {
        return false;
    };
    let usual = usual["projects"].as_object();
    if answer_for(state.get("projects").and_then(Value::as_object), &place).is_some() {
        return false;
    }
    let path = match answer_for(usual, &place) {
        Some((path, answer)) => answer.then(|| path.clone()),
        None => folder_before_the_layout_changed(&place)
            .and_then(|before| answer_for(usual, &before))
            .and_then(|(_, answer)| answer.then(|| claude_key(&place)).flatten()),
    };
    path.is_some_and(|path| write_trust(state, path))
}

/// What was answered for `place`, under the name it has there. The person
/// trusts many places, and one may be on a disk that is away: only what can be
/// this place is looked at.
fn answer_for<'a>(
    projects: Option<&'a serde_json::Map<String, Value>>,
    place: &Path,
) -> Option<(&'a String, bool)> {
    let is_the_place = |path: &str| {
        let path = Path::new(path);
        path == place
            || path.is_absolute()
                && path.file_name().is_some_and(|name| {
                    let own = place.file_name().unwrap_or_default();
                    name.eq_ignore_ascii_case(own)
                })
                && dunce::canonicalize(path).is_ok_and(|path| path == place)
    };
    let mut answers = projects?
        .iter()
        .filter_map(|(path, answers)| Some((path, answers.get(TRUSTED)? == true)))
        .filter(|(path, _)| is_the_place(path));
    let first = answers.next()?;
    Some(answers.find(|(_, answer)| *answer).unwrap_or(first))
}

fn write_trust(state: &mut serde_json::Map<String, Value>, path: String) -> bool {
    let projects = state
        .entry("projects")
        .or_insert_with(|| Value::Object(serde_json::Map::new()));
    let Some(projects) = projects.as_object_mut() else {
        return false;
    };
    let answers = projects
        .entry(path)
        .or_insert_with(|| Value::Object(serde_json::Map::new()));
    let Some(answers) = answers.as_object_mut() else {
        return false;
    };
    answers.insert(TRUSTED.to_string(), Value::Bool(true));
    true
}

/// The name Claude Code gives a folder in its own file.
fn claude_key(place: &Path) -> Option<String> {
    let name = place.to_str()?;
    Some(match cfg!(windows) {
        true => name.replace('\\', "/"),
        false => name.to_string(),
    })
}

/// The folder that held the repository before gwt moved its Git data into
/// `<name>.git` below it. gwt's own note there says that it did.
pub(crate) fn folder_before_the_layout_changed(common_dir: &Path) -> Option<PathBuf> {
    let before = common_dir.parent()?;
    let note = gwt_core::config::BareProjectConfig::load(before).ok()??;
    (note.migrated_from.as_deref() == Some("normal")
        && common_dir.file_name()? == note.bare_repo_name.as_str())
    .then(|| before.to_path_buf())
}

/// agent-management FR-258 to FR-260: tell Claude Code, in the file it reads,
/// what need not be asked: `known`, the Project Manager's own folder or the
/// place of a project that the person trusted in gwt, or else the place of a
/// repository that was trusted before gwt changed its layout. A file that is
/// not there yet is left to Claude Code.
pub(crate) fn tell_claude_what_is_trusted(
    path: &Path,
    folder: &Path,
    known: Option<&Path>,
) -> io::Result<bool> {
    if !path.exists() {
        return Ok(false);
    }
    change_claude_state(path, |state| {
        let before = Value::Object(state.clone());
        let Some(place) = known else {
            return trust_what_was_trusted_before(&before, state, folder);
        };
        // Here `false` is only "not accepted yet": Claude Code writes it with
        // other settings of a folder, and a No is never saved.
        match answer_for(before["projects"].as_object(), place) {
            Some((_, true)) => false,
            Some((key, false)) => write_trust(state, key.clone()),
            None => claude_key(place).is_some_and(|key| write_trust(state, key)),
        }
    })
}

/// agent-management FR-263: take the yes for `place` out of this file again.
/// Without an answer Claude Code asks, and an added account may still take over
/// what the person answers in their usual home.
pub(crate) fn forget_that_claude_trusts(path: &Path, place: &Path) -> io::Result<()> {
    if !path.exists() {
        return Ok(());
    }
    change_claude_state(path, |state| {
        let mut changed = false;
        while let Some((key, true)) =
            answer_for(state.get("projects").and_then(Value::as_object), place)
        {
            let key = key.clone();
            let Some(projects) = state.get_mut("projects").and_then(Value::as_object_mut) else {
                break;
            };
            let Some(answers) = projects.get_mut(&key).and_then(Value::as_object_mut) else {
                break;
            };
            answers.remove(TRUSTED);
            if answers.is_empty() {
                projects.remove(&key);
            }
            changed = true;
        }
        changed
    })
    .map(|_| ())
}

/// Change the file in which Claude Code keeps its answers, when `change` says
/// that there is something to write. Every running Claude Code writes it too,
/// so it is read again under the lock they share.
fn change_claude_state(
    path: &Path,
    change: impl Fn(&mut serde_json::Map<String, Value>) -> bool,
) -> io::Result<bool> {
    // The lock goes by the name the file has here, also when that is a link.
    let file = dunce::canonicalize(path)?;
    let changed = || -> io::Result<Option<serde_json::Map<String, Value>>> {
        let Value::Object(mut state) = serde_json::from_slice(&fs::read(&file)?)? else {
            return Ok(None);
        };
        Ok(change(&mut state).then_some(state))
    };
    if changed()?.is_none() {
        return Ok(false);
    }
    let _lock = ClaudeStateLock::take(path)?;
    let Some(state) = changed()? else {
        return Ok(false);
    };
    let body = serde_json::to_vec_pretty(&state).map_err(io::Error::other)?;
    gwt_core::atomic_file::write_atomic_private(&file, &body)?;
    Ok(true)
}

/// The lock Claude Code 2.1 takes around each write: a folder beside the file,
/// which nobody holds any more once it is 10 seconds old.
struct ClaudeStateLock(PathBuf);

impl ClaudeStateLock {
    fn take(state: &Path) -> io::Result<Self> {
        const NOBODY_HOLDS_IT_AFTER: Duration = Duration::from_secs(10);
        let mut name = state.as_os_str().to_owned();
        name.push(".lock");
        let lock = PathBuf::from(name);
        let until = Instant::now() + Duration::from_secs(3);
        loop {
            match fs::create_dir(&lock) {
                Ok(()) => return Ok(Self(lock)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    let left = lock.symlink_metadata().and_then(|lock| lock.modified());
                    let left_behind = left.is_ok_and(|at| {
                        at.elapsed()
                            .is_ok_and(|elapsed| elapsed > NOBODY_HOLDS_IT_AFTER)
                    });
                    if left_behind && fs::remove_dir(&lock).is_ok() {
                        continue;
                    }
                    if Instant::now() > until {
                        return Err(error);
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                Err(error) => return Err(error),
            }
        }
    }
}

impl Drop for ClaudeStateLock {
    fn drop(&mut self) {
        let _ = fs::remove_dir(&self.0);
    }
}

/// Claude Code keeps one answer for a repository and all its worktrees: under
/// its main folder, or under the bare repository. Elsewhere it is the folder.
fn place_claude_trusts(folder: &Path) -> Option<PathBuf> {
    let folder = dunce::canonicalize(folder).ok()?;
    match folder.join(".git").exists() {
        true => crate::project_trust::place_of(&folder),
        false => Some(folder),
    }
}

/// Whether Claude Code has a yes for `place` in this file, when there is one.
pub(crate) fn claude_trusts(path: &Path, place: &Path) -> Option<bool> {
    let state = path.exists().then(|| read_json(path))?;
    Some(state.is_some_and(|state| {
        answer_for(state["projects"].as_object(), place).is_some_and(|(_, answer)| answer)
    }))
}

fn private_claude_projects(user_home: &Path, home: &Path) -> io::Result<()> {
    let projects = home.join("projects");
    match projects.symlink_metadata() {
        Ok(meta) if is_link(&meta) => {
            // Older homes linked this one directory into the default account.
            // Unlink the alias only, never follow it for deletion.
            if projects.canonicalize()? != user_home.join(".claude/projects").canonicalize()? {
                return Err(io::Error::other("Unexpected Claude projects link"));
            }
            #[cfg(windows)]
            fs::remove_dir(&projects)?;
            #[cfg(unix)]
            fs::remove_file(&projects)?;
        }
        Ok(meta) if meta.is_dir() => return Ok(()),
        Ok(_) => return Err(io::Error::other("Invalid Claude projects directory")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    fs::create_dir_all(projects)
}

fn prepare_at(user_home: &Path, tool: &str, account_id: &str) -> io::Result<PathBuf> {
    let (agent, destination) = managed_home(user_home, tool, account_id, true)?
        .expect("creating the managed directory always yields a path");
    if let Some(name) = local_home_name(&agent) {
        let source = user_home.join(name);
        let shared: &[&str] = match agent {
            AgentId::ClaudeCode => {
                private_claude_projects(user_home, &destination)?;
                &[
                    "settings.json",
                    "CLAUDE.md",
                    "agents",
                    "commands",
                    "skills",
                    "plugins",
                ]
            }
            AgentId::Codex => &[
                "config.toml",
                "AGENTS.md",
                "prompts",
                "skills",
                "rules",
                "sessions",
            ],
            AgentId::GrokBuild => &["config.toml", "skills", "sessions"],
            _ => unreachable!("only tools with a local home share settings"),
        };
        if agent != AgentId::ClaudeCode {
            fs::create_dir_all(source.join("sessions"))?;
        }
        for name in shared {
            let source = source.join(name);
            let target = destination.join(name);
            if source.exists()
                && target
                    .symlink_metadata()
                    .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
            {
                link_shared(&source.canonicalize()?, &target)?;
            }
        }
    }
    Ok(destination)
}

fn remove_at(user_home: &Path, tool: &str, account_id: &str) -> io::Result<()> {
    if let Some((_, path)) = managed_home(user_home, tool, account_id, false)? {
        fs::remove_dir_all(path)?;
    }
    Ok(())
}

fn managed_home(
    user_home: &Path,
    tool: &str,
    account_id: &str,
    create: bool,
) -> io::Result<Option<(AgentId, PathBuf)>> {
    let agent = resolve_agent_id(tool)
        .filter(|agent| home_env_key(agent.command()).is_some())
        .filter(|_| normal_component(account_id))
        .ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "Invalid managed account home")
        })?;
    let mut path = user_home.to_path_buf();
    for name in [".gwt", "accounts", agent.command(), account_id] {
        path.push(name);
        if create {
            let dir = fs::DirBuilder::new();
            #[cfg(unix)]
            let dir = {
                use std::os::unix::fs::DirBuilderExt;
                let mut dir = dir;
                dir.mode(0o700);
                dir
            };
            if let Err(error) = dir.create(&path) {
                if error.kind() != io::ErrorKind::AlreadyExists {
                    return Err(error);
                }
            }
        }
        match path.symlink_metadata() {
            Ok(metadata) if metadata.is_dir() && !is_link(&metadata) => {}
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Managed account path traverses a link or a non-directory",
                ))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound && !create => return Ok(None),
            Err(error) => return Err(error),
        }
    }
    Ok(Some((agent, path)))
}

fn is_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    metadata.file_type().is_symlink()
}

#[cfg(unix)]
fn link_shared(source: &Path, destination: &Path) -> io::Result<()> {
    match std::os::unix::fs::symlink(source, destination) {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        result => result,
    }
}

#[cfg(windows)]
fn link_shared(source: &Path, destination: &Path) -> io::Result<()> {
    let directory = source.is_dir();
    let link = if directory {
        std::os::windows::fs::symlink_dir(source, destination)
    } else {
        std::os::windows::fs::symlink_file(source, destination)
    };
    let error = match link {
        Ok(()) => return Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return Ok(()),
        Err(error) => error,
    };
    let source = gwt_core::paths::normalize_windows_child_process_path(source);
    if directory && create_junction(&source, destination) {
        tracing::info!(reason = %error, "Shared account directory uses a junction");
        return Ok(());
    }
    tracing::warn!(reason = %error, "Shared account path uses a Windows copy");
    let staging = tempfile::tempdir_in(destination.parent().expect("share has a parent"))?;
    let copy = staging.path().join("share");
    copy_shared(&source, &copy)?;
    match fs::rename(&copy, destination) {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        result => result,
    }
}

#[cfg(windows)]
fn create_junction(source: &Path, destination: &Path) -> bool {
    // mklink is a cmd builtin. Keep shell metacharacters out of the command;
    // the copy fallback handles paths that cannot be passed unambiguously.
    let safe = |path: &Path| {
        path.to_str().is_some_and(|path| {
            !path.contains(['"', '%', '!', '^', '&', '|', '<', '>', '(', ')', '\r', '\n'])
        })
    };
    let Some(windows) = std::env::var_os("SystemRoot") else {
        return false;
    };
    let cmd = PathBuf::from(windows).join("System32/cmd.exe");
    safe(source)
        && safe(destination)
        && gwt_core::process::hidden_command(cmd)
            .args(["/D", "/Q", "/V:OFF", "/C", "mklink", "/J"])
            .arg(destination)
            .arg(source)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
}

#[cfg(windows)]
fn copy_shared(source: &Path, destination: &Path) -> io::Result<()> {
    let metadata = source.symlink_metadata()?;
    // Do not follow nested reparse points while copying a shared directory.
    if is_link(&metadata) {
        return Ok(());
    }
    if metadata.is_dir() {
        fs::create_dir(destination)?;
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            copy_shared(&entry.path(), &destination.join(entry.file_name()))?;
        }
    } else if metadata.is_file() {
        let mut input = fs::File::open(source)?;
        let mut output = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(destination)?;
        io::copy(&mut input, &mut output)?;
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_asks_does_not_wait_for_a_tool_that_takes_too_long_nor_stops_it() {
        let one = || ("a tool of this test", Some(PathBuf::from("/one")));
        let other = ("a tool of this test", Some(PathBuf::from("/other")));
        assert_eq!(said_within(USAGE_WAIT, one(), || Some(7)), Some(7));
        assert_eq!(said_within(USAGE_WAIT, one(), || None::<u8>), None);
        let (go_on, waits) = std::sync::mpsc::channel::<()>();
        let (ended, ends) = std::sync::mpsc::channel();
        let said = said_within(Duration::ZERO, one(), move || {
            waits.recv().unwrap();
            ended.send(()).unwrap();
            Some(7)
        });
        assert_eq!(said, None);
        // The same account is not asked beside it; another one is.
        assert_eq!(said_within(USAGE_WAIT, one(), || Some(8)), None);
        assert_eq!(said_within(USAGE_WAIT, other, || Some(8)), Some(8));
        go_on.send(()).unwrap();
        ends.recv().unwrap();
    }

    #[test]
    fn an_added_account_skips_only_the_welcome_the_person_saw() {
        let user = tempfile::tempdir().unwrap();
        let home = user.path().join("added");
        fs::create_dir(&home).unwrap();
        let write = |path: PathBuf, value: Value| fs::write(path, value.to_string()).unwrap();
        let of = |path: &Path| read_json(path).unwrap();
        let (usual, own) = (user.path().join(".claude.json"), home.join(".claude.json"));

        // Nobody saw it yet, so Claude Code still shows it.
        write(usual.clone(), serde_json::json!({"theme": "dark"}));
        take_over_given_answers(user.path(), &home, user.path()).unwrap();
        assert!(!own.exists());

        write(
            usual.clone(),
            serde_json::json!({
                "hasCompletedOnboarding": true, "lastOnboardingVersion": "2.1.0", "theme": "dark",
                "oauthAccount": {"accountUuid": "one"}, "primaryApiKey": "fixture-key",
                "customApiKeyResponses": {"approved": ["fixture"]},
                "bypassPermissionsModeAccepted": true,
                "projects": {"/work": {"hasTrustDialogAccepted": true}},
            }),
        );
        let account = serde_json::json!({"accountUuid": "two"});
        write(own.clone(), serde_json::json!({"oauthAccount": account}));
        take_over_given_answers(user.path(), &home, user.path()).unwrap();
        let expected = serde_json::json!({
            "hasCompletedOnboarding": true, "lastOnboardingVersion": "2.1.0", "theme": "dark",
            "oauthAccount": account,
        });
        assert_eq!(of(&own), expected);

        // Later choices in either home stay as they are.
        write(
            own.clone(),
            serde_json::json!({"hasCompletedOnboarding": true, "theme": "light"}),
        );
        take_over_given_answers(user.path(), &home, user.path()).unwrap();
        assert_eq!(of(&own)["theme"], "light");

        fs::write(&own, "not json").unwrap();
        take_over_given_answers(user.path(), &home, user.path()).unwrap();
        assert_eq!(fs::read_to_string(&own).unwrap(), "not json");
    }

    /// agent-management FR-263: an added account takes over what gwt wrote in
    /// the usual home, and that goes with it. What the person said there stays.
    #[test]
    fn a_yes_that_gwt_wrote_goes_from_the_added_accounts_that_took_it_over() {
        use crate::project_trust::{answer, hold, noes_so_far, take_back, Told};
        let passed_on = |folder: &Path, told| hold(folder).unwrap().passed_on(folder, told);
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("gwt"));
        let user = dunce::canonicalize(temp.path()).unwrap();
        let project = user.join("project");
        let homes = [user.join("one"), user.join("two")];
        for folder in homes.iter().chain([&project]) {
            fs::create_dir_all(folder).unwrap();
        }
        let done = gwt_core::process::hidden_command("git")
            .args(["init", "-q"])
            .current_dir(&project)
            .status();
        assert!(done.unwrap().success());
        let usual = user.join(".claude.json");
        let files = homes.clone().map(|home| home.join(".claude.json"));
        let key = claude_key(&project).unwrap();
        let yes = serde_json::json!({"projects": {key: {"hasTrustDialogAccepted": true}}});
        let trusts = |file: &Path| claude_trusts(file, &project) == Some(true);
        let start = || {
            for home in &homes {
                take_over_given_answers(&user, home, &project).unwrap();
            }
        };
        // The second account has the person's own yes.
        fs::write(&files[1], yes.to_string()).unwrap();
        answer(&project, true, noes_so_far()).unwrap();
        fs::write(&usual, yes.to_string()).unwrap();
        let told = || Told::Claude {
            state: usual.clone(),
            place: project.clone(),
        };
        assert!(passed_on(&project, told()).unwrap());
        start();
        assert!(files.iter().all(|file| trusts(file)));
        take_back(&project).unwrap();
        assert_eq!(files.clone().map(|file| trusts(&file)), [false, true]);
        assert!(!trusts(&usual));

        // One that could not be taken out is not handed on either.
        answer(&project, true, noes_so_far()).unwrap();
        fs::write(&usual, yes.to_string()).unwrap();
        assert!(passed_on(&project, told()).unwrap());
        let lock = user.join(".claude.json.lock");
        fs::create_dir(&lock).unwrap();
        assert!(take_back(&project).is_err());
        start();
        assert!(trusts(&usual) && !trusts(&files[0]));
        fs::remove_dir(&lock).unwrap();
        take_back(&project).unwrap();
        assert!(!trusts(&usual));
        // A start that was on its way is undone.
        fs::write(&usual, yes.to_string()).unwrap();
        assert!(!passed_on(&project, told()).unwrap());
        assert!(!trusts(&usual));
    }

    #[test]
    fn an_added_account_trusts_only_the_same_repository_the_person_trusted() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let git = |args: &[&str], cwd: &Path| {
            let identity = ["-c", "user.name=x", "-c", "user.email=x@example.invalid"];
            let done = gwt_core::process::hidden_command("git")
                .args(identity)
                .args(args)
                .current_dir(cwd)
                .status();
            assert!(done.unwrap().success(), "{args:?}");
        };
        for name in ["user/added", "main", "seed", "plain/inside", "other"] {
            fs::create_dir_all(root.join(name)).unwrap();
        }
        for name in ["main", "seed", "other"] {
            git(&["init", "-q"], &root.join(name));
            git(
                &["commit", "-q", "--allow-empty", "-m", "x"],
                &root.join(name),
            );
        }
        git(
            &["worktree", "add", "-q", "../tree", "-b", "tree"],
            &root.join("main"),
        );
        git(&["clone", "-q", "--bare", "seed", "bare.git"], &root);
        git(
            &["worktree", "add", "-q", "../bare-tree", "-b", "t"],
            &root.join("bare.git"),
        );

        let (user, home) = (root.join("user"), root.join("user/added"));
        let (usual, own) = (user.join(".claude.json"), home.join(".claude.json"));
        let key = |name: &str| root.join(name).to_str().unwrap().to_string();
        let yes = serde_json::json!({"hasTrustDialogAccepted": true});
        let said = serde_json::json!({"projects": {
            key("main"): {
                "hasTrustDialogAccepted": true, "allowedTools": ["Bash"],
                "enabledMcpjsonServers": ["one"], "mcpServers": {"two": {}},
                "hasClaudeMdExternalIncludesApproved": true,
            },
            key("bare.git"): yes, key("plain"): yes,
            key("other"): {"hasTrustDialogAccepted": false},
        }})
        .to_string();
        fs::write(&usual, &said).unwrap();
        let added = |folder: &str| {
            let _ = fs::remove_file(&own);
            take_over_given_answers(&user, &home, &root.join(folder)).unwrap();
            read_json(&own)
        };

        for (folder, place) in [
            ("main", "main"),
            ("tree", "main"),
            ("bare-tree", "bare.git"),
            ("plain", "plain"),
        ] {
            let only = serde_json::json!({"projects": {key(place): yes}});
            assert_eq!(added(folder), Some(only), "{folder}");
        }
        for folder in ["other", "seed", "plain/inside"] {
            assert_eq!(added(folder), None, "{folder}");
        }
        assert_eq!(fs::read_to_string(&usual).unwrap(), said);

        // The person may have opened it through a link to the folder above.
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&root, root.join("link")).unwrap();
            let linked = root.join("link/main").to_str().unwrap().to_string();
            fs::write(
                &usual,
                serde_json::json!({"projects": {&linked: yes}}).to_string(),
            )
            .unwrap();
            let only = serde_json::json!({"projects": {linked: yes}});
            assert_eq!(added("tree"), Some(only));
            fs::write(&usual, &said).unwrap();
        }

        // What the added account has of its own stays, a no above all.
        for answers in [
            serde_json::json!({"hasTrustDialogAccepted": false}),
            serde_json::json!({"hasTrustDialogAccepted": true, "allowedTools": ["Read"]}),
        ] {
            let kept = serde_json::json!({"projects": {key("main"): answers}}).to_string();
            fs::write(&own, &kept).unwrap();
            take_over_given_answers(&user, &home, &root.join("tree")).unwrap();
            assert_eq!(fs::read_to_string(&own).unwrap(), kept);
        }
        let tools = serde_json::json!({"allowedTools": ["Read"]});
        let before = serde_json::json!({"projects": {key("main"): tools, key("other"): tools}});
        fs::write(&own, before.to_string()).unwrap();
        take_over_given_answers(&user, &home, &root.join("tree")).unwrap();
        let mut after = before;
        after["projects"][key("main")]["hasTrustDialogAccepted"] = true.into();
        assert_eq!(read_json(&own), Some(after));
    }

    /// agent-management FR-258: only the folder gwt made is added to the file
    /// Claude Code reads, which every running one writes too.
    #[test]
    fn claude_is_told_about_the_folder_gwt_made_and_nothing_else_changes() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let (file, lock) = (root.join(".claude.json"), root.join(".claude.json.lock"));
        let room = root.join("pm/runtime");
        fs::create_dir_all(&room).unwrap();
        let key = claude_key(&room).unwrap();
        let tell = || tell_claude_what_is_trusted(&file, &room, Some(&room));

        assert!(!tell().unwrap(), "Claude Code makes its own file first");
        assert!(!file.exists());

        let mut said = serde_json::json!({
            "oauthAccount": {"accountUuid": "one"}, "numStartups": 3,
            "projects": {"/work": {"allowedTools": ["Bash"], "lastCost": 0.25}},
        });
        fs::write(&file, said.to_string()).unwrap();
        assert!(!tell_claude_what_is_trusted(&file, &room, None).unwrap());
        assert!(tell().unwrap());
        said["projects"][&key] = serde_json::json!({"hasTrustDialogAccepted": true});
        assert_eq!(read_json(&file), Some(said.clone()));
        assert!(!lock.exists());
        assert!(!tell().unwrap(), "said once");

        said["projects"][&key] = serde_json::json!({"hasTrustDialogAccepted": false});
        fs::write(&file, said.to_string()).unwrap();
        assert!(tell().unwrap(), "asked before, and never accepted");
        said["projects"][&key] = serde_json::json!({"hasTrustDialogAccepted": true});
        assert_eq!(read_json(&file), Some(said.clone()));

        // Another Claude Code is writing: its change is kept, and so is ours.
        said["projects"].as_object_mut().unwrap().remove(&key);
        fs::write(&file, said.to_string()).unwrap();
        fs::create_dir(&lock).unwrap();
        std::thread::scope(|scope| {
            let told = scope.spawn(tell);
            std::thread::sleep(Duration::from_millis(200));
            assert_eq!(read_json(&file), Some(said.clone()));
            said["numStartups"] = 4.into();
            fs::write(&file, said.to_string()).unwrap();
            fs::remove_dir(&lock).unwrap();
            assert!(told.join().unwrap().unwrap());
        });
        said["projects"][&key] = serde_json::json!({"hasTrustDialogAccepted": true});
        assert_eq!(read_json(&file), Some(said));

        // One that never lets go is left alone, and the file with it.
        fs::write(&file, "{}").unwrap();
        fs::create_dir(&lock).unwrap();
        assert!(tell().is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "{}");
        assert!(lock.exists());

        // One left behind is taken away, unless something keeps it there.
        let long_ago = std::time::SystemTime::now() - Duration::from_secs(60);
        let left_behind = |lock: &Path| {
            fs::File::open(lock)
                .and_then(|lock| lock.set_modified(long_ago))
                .is_ok()
        };
        fs::write(lock.join("kept"), "").unwrap();
        if left_behind(&lock) {
            assert!(tell().is_err());
            assert_eq!(fs::read_to_string(&file).unwrap(), "{}");
            fs::remove_file(lock.join("kept")).unwrap();
            assert!(left_behind(&lock));
            assert!(tell().unwrap());
            assert!(!lock.exists());
        }

        fs::write(&file, "not json").unwrap();
        assert!(tell().is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "not json");
    }

    /// Claude Code locks the name it opens, also when that is a link.
    #[cfg(unix)]
    #[test]
    fn a_linked_claude_file_is_locked_under_its_own_name() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let (home, kept) = (root.join("home"), root.join("dotfiles"));
        for folder in [&home, &kept] {
            fs::create_dir_all(folder).unwrap();
        }
        let file = home.join(".claude.json");
        fs::write(kept.join("claude.json"), "{}").unwrap();
        std::os::unix::fs::symlink(kept.join("claude.json"), &file).unwrap();
        fs::create_dir(home.join(".claude.json.lock")).unwrap();
        assert!(tell_claude_what_is_trusted(&file, &root, Some(&root)).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "{}");
        fs::remove_dir(home.join(".claude.json.lock")).unwrap();
        assert!(tell_claude_what_is_trusted(&file, &root, Some(&root)).unwrap());
        assert!(file.symlink_metadata().unwrap().is_symlink());
        assert!(fs::read_to_string(kept.join("claude.json"))
            .unwrap()
            .contains(TRUSTED));
    }

    /// agent-management FR-259: a yes for the folder that held the repository
    /// goes on for the repository gwt made of it, and for no other.
    #[test]
    fn a_yes_goes_on_after_gwt_changed_the_layout() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let git = |args: &[&str], cwd: &Path| {
            let done = gwt_core::process::hidden_command("git")
                .args(["-c", "user.name=x", "-c", "user.email=x@example.invalid"])
                .args(args)
                .current_dir(cwd)
                .status();
            assert!(done.unwrap().success(), "{args:?}");
        };
        let project = root.join("project");
        fs::create_dir_all(root.join("seed")).unwrap();
        fs::create_dir_all(root.join("user/added")).unwrap();
        git(&["init", "-q"], &root.join("seed"));
        git(
            &["commit", "-q", "--allow-empty", "-m", "x"],
            &root.join("seed"),
        );
        for name in ["project.git", "other.git"] {
            let bare = project.join(name);
            git(
                &["clone", "-q", "--bare", "seed", bare.to_str().unwrap()],
                &root,
            );
            let work = project.join(format!("{name}-work"));
            git(
                &["worktree", "add", "-q", "-b", "t", work.to_str().unwrap()],
                &bare,
            );
        }
        let note = |from: Option<&str>| {
            gwt_core::config::BareProjectConfig {
                bare_repo_name: "project.git".into(),
                remote_url: None,
                created_at: "2026-12-31T00:00:00Z".into(),
                migrated_from: from.map(str::to_string),
            }
            .save(&project)
            .unwrap();
        };
        let key = |path: &Path| claude_key(path).unwrap();
        let place = key(&project.join("project.git"));
        let (user, home) = (root.join("user"), root.join("user/added"));
        let (usual, own) = (user.join(".claude.json"), home.join(".claude.json"));
        let yes = serde_json::json!({"hasTrustDialogAccepted": true});
        let no = serde_json::json!({"hasTrustDialogAccepted": false});
        // What each home knows about the repository after a start in `folder`.
        let start = |projects: &Value, folder: &str| {
            let _ = fs::remove_file(&own);
            let said = serde_json::json!({ "projects": projects }).to_string();
            fs::write(&usual, said).unwrap();
            let folder = project.join(folder);
            take_over_given_answers(&user, &home, &folder).unwrap();
            tell_claude_what_is_trusted(&usual, &folder, None).unwrap();
            [&usual, &own].map(|home| {
                let projects = read_json(home).unwrap_or_default()["projects"].clone();
                (projects[&place] == yes, projects)
            })
        };

        note(Some("normal"));
        let before = serde_json::json!({ key(&project): yes });
        let [in_usual, in_own] = start(&before, "project.git-work");
        assert!(in_usual.0 && in_own.0);
        assert_eq!(in_own.1, serde_json::json!({ &place: yes }));
        assert_eq!(
            in_usual.1,
            serde_json::json!({ key(&project): yes, &place: yes })
        );

        let nothing_new = |projects: Value, folder: &str| {
            let [in_usual, in_own] = start(&projects, folder);
            assert_eq!(in_usual.1, projects);
            assert_eq!(in_own.1, Value::Null);
        };
        nothing_new(before.clone(), "other.git-work");
        nothing_new(serde_json::json!({ key(&project): no }), "project.git-work");
        nothing_new(serde_json::json!({ key(&root): yes }), "project.git-work");
        nothing_new(
            serde_json::json!({ key(&project): yes, &place: no }),
            "project.git-work",
        );
        note(None);
        nothing_new(before, "project.git-work");
    }

    #[test]
    fn login_uses_the_account_home_and_clears_inherited_credentials() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let mut store = crate::execution_environments::Store::default();
        for (tool, key, args, override_key) in [
            (
                "claude",
                "CLAUDE_CONFIG_DIR",
                &["auth", "login"][..],
                "ANTHROPIC_API_KEY",
            ),
            ("codex", "CODEX_HOME", &["login"], "OPENAI_API_KEY"),
            (
                "grok",
                "GROK_HOME",
                &["login", "--device-auth"],
                "XAI_API_KEY",
            ),
        ] {
            let account = store.add_pool_account(tool).unwrap();
            let login = login_command(&account).unwrap();
            assert_eq!(login.program, tool);
            assert_eq!(login.args, args);
            assert_eq!(login.env.get(key), account.credential_home.as_ref());
            assert!(login.remove_env.iter().any(|key| key == override_key));
            assert!(pool_sign_in(&account).is_none());
        }
    }

    #[test]
    fn only_supported_tools_have_an_isolated_launch_environment() {
        let home = Path::new("/fixture/account");
        for (tool, key) in [
            ("claude", "CLAUDE_CONFIG_DIR"),
            ("codex", "CODEX_HOME"),
            ("grok", "GROK_HOME"),
            ("gh", "GH_CONFIG_DIR"),
        ] {
            assert_eq!(account_launch_env(tool, None), None);
            assert_eq!(
                account_launch_env(tool, Some(home)),
                Some((key, home.to_str().unwrap().to_string()))
            );
        }
        assert_eq!(account_launch_env("agy", Some(home)), None);
    }

    #[test]
    fn claude_code_itself_says_whether_its_file_is_a_sign_in() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let write = |name: &str, text: &str| fs::write(home.join(name), text).unwrap();
        let signed_in = || has_file_sign_in("claude", home);
        assert_eq!(claude_file_says(home), Some(false), "there is no file");
        // Nobody asked yet: the file and the profile beside it stand in, and
        // the file is not opened for it.
        write(".credentials.json", "not json");
        assert!(signed_in());
        write(".claude.json", "{}");
        assert!(!signed_in(), "signing out takes the account away");
        write(".claude.json", r#"{"oauthAccount":{"accountUuid":"one"}}"#);
        assert!(signed_in());
        assert_eq!(claude_file_says(home), None);

        for (answer, plan) in [
            (r#"{"loggedIn":true,"authMethod":"claude.ai"}"#, true),
            // A key, or the computer's one Console sign-in, is no plan.
            (r#"{"loggedIn":true,"authMethod":"api_key"}"#, false),
            (r#"{"loggedIn":true,"authMethod":"oauth_token"}"#, false),
            (r#"{"loggedIn":false,"authMethod":"none"}"#, false),
        ] {
            claude_said(home, answer);
            assert_eq!(claude_file_says(home), Some(plan), "{answer}");
            assert_eq!(signed_in(), plan, "{answer}");
        }
        // Another version of the file is asked about anew.
        write(".credentials.json", "written again");
        assert_eq!(claude_file_says(home), None);
    }

    #[test]
    fn signed_in_files_are_positive_evidence_without_the_cli() {
        let home = tempfile::tempdir().unwrap();
        let cases = [
            (
                "codex",
                "auth.json",
                r#"{"tokens":{"refresh_token":"fixture"}}"#,
            ),
            (
                "grok",
                "auth.json",
                r#"{"https://auth.x.ai::fixture":{"key":"fixture"}}"#,
            ),
        ];
        for (tool, file, signed_in) in cases {
            let root = home.path().join(tool);
            fs::create_dir(&root).unwrap();
            let credentials = root.join(file);
            fs::write(&credentials, "{}").unwrap();
            assert!(!has_file_sign_in(tool, &root));
            fs::write(&credentials, signed_in).unwrap();
            assert!(has_file_sign_in(tool, &root));
        }
    }

    #[test]
    fn a_key_a_tool_signs_in_with_is_known_by_its_end() {
        let home = tempfile::tempdir().unwrap();
        let file = |name: &str, text: &str| fs::write(home.path().join(name), text).unwrap();
        let end = |tool: &str| {
            let mut store = crate::execution_environments::Store::default();
            store.register_account(tool);
            let mut account = store.accounts[0].clone();
            account.credential_home = Some(home.path().display().to_string());
            found_key_end(&account)
        };
        assert_eq!(
            [end("codex"), end("claude"), end("grok")],
            [None, None, None]
        );
        file("auth.json", r#"{"OPENAI_API_KEY":"fixture-key-000009f3e"}"#);
        assert_eq!(end("codex").as_deref(), Some("9f3e"));
        file(
            ".claude.json",
            r#"{"primaryApiKey":"fixture-key-000004f2a"}"#,
        );
        assert_eq!(end("claude").as_deref(), Some("4f2a"));
        file(
            "settings.json",
            r#"{"env":{"ANTHROPIC_API_KEY":"fixture-key-000001c1d"}}"#,
        );
        assert_eq!(end("claude").as_deref(), Some("1c1d"));
        file("auth.json", r#"{"OPENAI_API_KEY":"short"}"#);
        assert_eq!(end("codex"), None);
    }

    #[test]
    fn a_grok_sign_in_says_whose_it_is() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(account_email("grok", Some(home.path())), None);
        let auth = r#"{"https://auth.x.ai::fixture":{"key":"fixture","email":"dev@example.com"}}"#;
        fs::write(home.path().join("auth.json"), auth).unwrap();
        assert_eq!(
            account_email("grok", Some(home.path())).as_deref(),
            Some("dev@example.com")
        );
    }

    #[test]
    fn a_grok_sign_in_ends_with_its_key_unless_grok_can_renew_it() {
        let home = tempfile::tempdir().unwrap();
        for (profile, signed_in) in [
            (
                r#"{"key":"fixture","expires_at":"2020-01-01T00:00:00Z"}"#,
                false,
            ),
            (
                r#"{"key":"fixture","expires_at":"2999-01-01T00:00:00Z"}"#,
                true,
            ),
            (r#"{"key":"fixture"}"#, true),
            (
                r#"{"key":"fixture","refresh_token":"fixture","expires_at":"2020-01-01T00:00:00Z"}"#,
                true,
            ),
        ] {
            let auth = format!(r#"{{"https://auth.x.ai::fixture":{profile}}}"#);
            fs::write(home.path().join("auth.json"), auth).unwrap();
            assert_eq!(
                has_file_sign_in("grok", home.path()),
                signed_in,
                "{profile}"
            );
            let _grok = gwt_core::test_support::ScopedEnvOverride::set("GROK_HOME", home.path());
            let _key = gwt_core::test_support::ScopedEnvOverride::unset("XAI_API_KEY");
            let _other = gwt_core::test_support::ScopedEnvOverride::unset("GROK_API_KEY");
            let _path = gwt_core::test_support::ScopedEnvOverride::unset("GROK_AUTH_PATH");
            let command = "GROK_AUTH_PROVIDER_COMMAND";
            let _command = gwt_core::test_support::ScopedEnvOverride::unset(command);
            // Work goes to no tool whose sign-in is over.
            assert_eq!(
                crate::scheduler::provider_auth_state_from_env("grok"),
                match signed_in {
                    true => crate::scheduler::ProviderAuthState::Unknown,
                    false => crate::scheduler::ProviderAuthState::Unauthenticated,
                }
            );
        }
    }

    #[test]
    fn a_codex_account_with_only_an_api_key_is_billed_per_request() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let root = home.path().join("account");
        fs::create_dir(&root).unwrap();
        let account = |tool: &str| crate::execution_environments::Account {
            id: "fixture".into(),
            tool: tool.into(),
            name: "Fixture".into(),
            credential_home: Some(root.to_str().unwrap().into()),
            added_at: None,
            origin: None,
            sign_in_identity: None,
            api_key_end: None,
        };
        assert!(!is_billed_by_api_key(&account("codex")), "not signed in");
        for (auth, billed) in [
            (r#"{"OPENAI_API_KEY":"fixture"}"#, true),
            (r#"{"auth_mode":"apikey","OPENAI_API_KEY":"fixture"}"#, true),
            (r#"{"tokens":{"refresh_token":"fixture"}}"#, false),
            (
                r#"{"OPENAI_API_KEY":"fixture","tokens":{"access_token":"fixture"}}"#,
                false,
            ),
            (
                r#"{"auth_mode":"chatgpt","OPENAI_API_KEY":null,"tokens":{"access_token":"fixture"}}"#,
                false,
            ),
            ("{", false),
        ] {
            fs::write(root.join("auth.json"), auth).unwrap();
            assert_eq!(is_billed_by_api_key(&account("codex")), billed, "{auth}");
            assert!(!is_billed_by_api_key(&account("claude")));
        }
    }

    #[test]
    fn claude_code_is_billed_by_use_where_its_settings_or_its_saved_key_say_so() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let mut store = crate::execution_environments::Store::default();
        store.register_account("claude");
        let billed = || is_billed_by_api_key(&store.accounts[0]);
        let own = home.path().join(".claude");
        fs::create_dir_all(&own).unwrap();
        assert!(!billed(), "nothing is known");
        fs::write(
            home.path().join(".claude.json"),
            r#"{"primaryApiKey":"fixture"}"#,
        )
        .unwrap();
        assert!(billed());
        let plan = r#"{"claudeAiOauth":{"accessToken":"fixture"}}"#;
        fs::write(own.join(".credentials.json"), plan).unwrap();
        assert!(billed(), "nothing says yet that this is a plan");
        claude_said(&own, r#"{"loggedIn":true,"authMethod":"claude.ai"}"#);
        assert!(!billed(), "a plan is used first");
        for (settings, expected) in [
            (r#"{"env":{"CLAUDE_CODE_USE_BEDROCK":"1"}}"#, true),
            (r#"{"env":{"CLAUDE_CODE_USE_BEDROCK":"0"}}"#, false),
            (r#"{"apiKeyHelper":"print-key"}"#, true),
            (r#"{"env":{"ANTHROPIC_API_KEY":"fixture"}}"#, true),
            ("{", false),
        ] {
            fs::write(own.join("settings.json"), settings).unwrap();
            assert_eq!(billed(), expected, "{settings}");
        }

        // What this computer's environment hands to Claude Code.
        let with = |set: &[(&str, &str)]| {
            claude_is_billed_by_use(None, &own, |key| {
                let found = set.iter().find(|(name, _)| *name == key);
                found.map(|(_, value)| value.to_string())
            })
        };
        assert!(with(&[("CLAUDE_CODE_USE_VERTEX", "1")]));
        assert!(!with(&[("CLAUDE_CODE_USE_VERTEX", "0")]));
        let key = [("ANTHROPIC_API_KEY", "fixture-0123456789-0123456789")];
        assert!(!with(&key), "Claude Code asks before it leaves the plan");
        let let_in = r#"{"customApiKeyResponses":{"approved":["123456789-0123456789"]}}"#;
        fs::write(home.path().join(".claude.json"), let_in).unwrap();
        assert!(with(&key));
        assert!(!with(&[]));
        fs::write(home.path().join(".claude.json"), "{}").unwrap();
        assert!(!with(&key));
        // The answer was about the file that was there, not about the next one.
        fs::write(own.join(".credentials.json"), "written again").unwrap();
        assert!(with(&key), "nobody said that this one is a plan");
        claude_said(&own, r#"{"loggedIn":false}"#);
        assert!(with(&key));
        fs::remove_file(own.join(".credentials.json")).unwrap();
        assert!(with(&key), "there is nothing else to sign in with");
        // Without a file, as macOS keeps one, a sign-out ends the answer.
        claude_said(&own, r#"{"loggedIn":true,"authMethod":"claude.ai"}"#);
        assert!(!with(&key));
        claude_said(&own, r#"{"loggedIn":false}"#);
        assert!(with(&key), "the plan is signed out");
    }

    #[test]
    fn a_word_that_each_use_is_billed_outlives_the_file() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let mut store = crate::execution_environments::Store::default();
        store.register_account("claude");
        let billed = || is_billed_by_api_key(&store.accounts[0]);
        let own = home.path().join(".claude");
        fs::create_dir_all(&own).unwrap();
        fs::write(own.join(".credentials.json"), "one").unwrap();
        // Where the computer's own settings name a helper, no file of this
        // home says so.
        let by_helper =
            r#"{"loggedIn":true,"authMethod":"api_key_helper","apiKeySource":"apiKeyHelper"}"#;
        claude_said(&own, by_helper);
        assert!(billed());
        fs::write(own.join(".credentials.json"), "written again").unwrap();
        assert!(billed(), "nobody said that this is a plan now");
        claude_said(&own, r#"{"loggedIn":true,"authMethod":"claude.ai"}"#);
        assert!(!billed());
    }

    #[test]
    fn without_an_answer_an_earlier_plan_is_not_gone_by() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let own = home.path().join(".claude");
        fs::create_dir_all(&own).unwrap();
        fs::write(home.path().join(".claude.json"), "{}").unwrap();
        let with_key = || {
            claude_is_billed_by_use(None, &own, |key| {
                (key == "ANTHROPIC_API_KEY").then(|| "fixture-0123456789-0123456789".into())
            })
        };
        claude_said(&own, r#"{"loggedIn":true,"authMethod":"claude.ai"}"#);
        assert!(!with_key());
        // No test reaches the real Claude Code, so it gives no answer here.
        assert_eq!(cli_sign_in(&AgentId::ClaudeCode, None, home.path()), None);
        assert!(with_key(), "nobody knows whether the plan is still there");
        let by_key =
            r#"{"loggedIn":true,"authMethod":"api_key","apiKeySource":"/login managed key"}"#;
        claude_said(&own, by_key);
        assert_eq!(cli_sign_in(&AgentId::ClaudeCode, None, home.path()), None);
        assert!(
            claude_is_billed_by_use(None, &own, |_| None),
            "it stays billed"
        );
    }

    #[test]
    fn claude_projects_are_private_even_after_a_legacy_share() {
        let home = tempfile::tempdir().unwrap();
        let source = home.path().join(".claude");
        let shared = source.join("projects");
        fs::create_dir_all(&shared).unwrap();
        fs::write(source.join("CLAUDE.md"), "settings").unwrap();
        let (_, old) = managed_home(home.path(), "claude", "old", true)
            .unwrap()
            .unwrap();
        link_shared(&shared.canonicalize().unwrap(), &old.join("projects")).unwrap();
        // Windows can fall back to an independent directory copy. Existing
        // local files must survive, while neither home may see later writes.
        fs::write(shared.join("original"), "default").unwrap();
        let first = prepare_at(home.path(), "claude", "old").unwrap();
        let second = prepare_at(home.path(), "claude", "new").unwrap();
        assert!(!first.join("projects/original").exists());
        assert!(!second.join("projects/original").exists());
        assert_eq!(
            fs::read_to_string(first.join("CLAUDE.md")).unwrap(),
            "settings"
        );
        fs::write(first.join("projects/own"), "private").unwrap();
        prepare_at(home.path(), "claude", "old").unwrap();
        assert!(first.join("projects/own").is_file());
        assert!(!shared.join("own").exists());
        assert!(!second.join("projects/own").exists());
        assert_eq!(
            fs::read_to_string(shared.join("original")).unwrap(),
            "default"
        );
    }

    #[test]
    fn managed_codex_home_shares_settings_and_history_without_credentials() {
        let home = tempfile::tempdir().unwrap();
        let source = home.path().join(".codex");
        fs::create_dir(&source).unwrap();
        for name in ["config.toml", "auth.json", "state_5.sqlite"] {
            fs::write(source.join(name), "fixture").unwrap();
        }
        let dest = prepare_at(home.path(), "codex", "account-2").unwrap();
        assert_eq!(prepare_at(home.path(), "codex", "account-2").unwrap(), dest);
        assert_eq!(
            fs::read_to_string(dest.join("config.toml")).unwrap(),
            "fixture"
        );
        assert!(dest.join("sessions").is_dir());
        assert!(!dest.join("auth.json").exists());
        assert!(!dest.join("state_5.sqlite").exists());
        remove_at(home.path(), "codex", "account-2").unwrap();
        assert!(!dest.exists());
        assert!(source.join("config.toml").is_file());
        assert!(source.join("sessions").is_dir());
        assert!(source.join("auth.json").is_file());
        assert!(remove_at(home.path(), "codex", "../../.codex").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn remove_refuses_a_symlink_in_the_managed_home_path() {
        let home = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let account = outside.path().join("account");
        fs::create_dir(&account).unwrap();
        let root = home.path().join(".gwt/accounts");
        fs::create_dir_all(&root).unwrap();
        std::os::unix::fs::symlink(outside.path(), root.join("codex")).unwrap();

        assert!(remove_at(home.path(), "codex", "account").is_err());
        assert!(prepare_at(home.path(), "codex", "account").is_err());
        assert!(account.is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn an_isolated_home_cannot_sign_in_through_a_link_to_another_account() {
        let root = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root.path());
        let account = crate::execution_environments::Store::default()
            .add_pool_account("codex")
            .unwrap();
        let home = Path::new(account.credential_home.as_deref().unwrap());
        let other_credentials = root.path().join("other-auth.json");
        fs::write(
            &other_credentials,
            r#"{"tokens":{"access_token":"fixture"}}"#,
        )
        .unwrap();
        std::os::unix::fs::symlink(other_credentials, home.join("auth.json")).unwrap();
        assert!(pool_sign_in(&account).is_none());
        assert!(login_command(&account).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn copilot_executable_rejects_a_relative_path_entry() {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("bin");
        fs::create_dir(&bin).unwrap();
        let executable = bin.join("copilot");
        fs::File::create(&executable)
            .unwrap()
            .set_permissions(fs::Permissions::from_mode(0o700))
            .unwrap();
        let mut env = HashMap::from([("PATH".into(), bin.to_str().unwrap().into())]);
        assert_eq!(
            copilot_executable(&env, &[], root.path()),
            Some(executable.canonicalize().unwrap())
        );
        env.insert("PATH".into(), "bin".into());
        assert_eq!(copilot_executable(&env, &[], root.path()), None);
    }

    #[test]
    fn a_copilot_token_is_replaced_only_on_request() {
        #[derive(Default)]
        struct Tokens(std::cell::RefCell<HashMap<String, String>>);
        impl SecretStore for Tokens {
            fn put(&self, name: &str, secret: &str) -> Result<(), String> {
                self.0.borrow_mut().insert(name.into(), secret.into());
                Ok(())
            }
            fn get(&self, name: &str) -> Result<Option<String>, String> {
                Ok(self.0.borrow().get(name).cloned())
            }
            fn delete(&self, _: &str) -> Result<(), String> {
                unreachable!("a save removes no token")
            }
        }
        let tokens = Tokens::default();
        keep_copilot_token(&tokens, "gh-2", "first", false).unwrap();
        let refused = keep_copilot_token(&tokens, "gh-2", "second", false).unwrap_err();
        assert!(!refused.to_string().contains("second"));
        assert_eq!(tokens.0.borrow()["gh-2"], "first");
        keep_copilot_token(&tokens, "gh-2", "second", true).unwrap();
        assert_eq!(tokens.0.borrow()["gh-2"], "second");
    }

    /// Wherever gwt can keep the token, a second account can be added.
    #[test]
    fn copilot_accounts_need_a_credential_store_and_no_certain_system() {
        let refusal = pool_login_tool_refusal("gh");
        let has_store = cfg!(any(target_os = "macos", windows));
        assert_eq!(refusal.is_none(), has_store, "{refusal:?}");
    }

    #[test]
    fn copilot_requires_a_current_identity_match_before_releasing_the_token() {
        const DUMMY_TOKEN: &str = "fixture-copilot-token";
        let status = |token: Option<&str>| {
            assert_eq!(token, Some(DUMMY_TOKEN));
            Some("alice".to_string())
        };
        assert_eq!(
            confirm_copilot_identity("Alice", Some(DUMMY_TOKEN.into()), status),
            Ok(Some(DUMMY_TOKEN.into()))
        );
        assert_eq!(
            confirm_copilot_identity("bob", Some(DUMMY_TOKEN.into()), status),
            Err("Copilot authentication belongs to a different account")
        );
        assert_eq!(
            confirm_copilot_identity("alice", Some(DUMMY_TOKEN.into()), |_| None),
            Err("Could not verify the Copilot account")
        );
    }

    #[test]
    fn copilot_enrollment_binds_a_fine_grained_token_to_the_selected_login() {
        const TOKEN: &str = "github_pat_FIXTURE_ONLY";
        assert_eq!(
            copilot_enrollment_identity("Fixture-User", TOKEN, |token| {
                assert_eq!(token, TOKEN);
                Some("github.com/fixture-user".into())
            })
            .unwrap(),
            "github.com/fixture-user"
        );
        assert!(copilot_enrollment_identity("fixture-user", TOKEN, |_| {
            Some("github.com/another-user".into())
        })
        .is_err());
        assert!(
            copilot_enrollment_identity("fixture-user", "ghp_fixture", |_| {
                panic!("classic PAT must not reach the authentication probe")
            })
            .is_err()
        );
    }

    #[test]
    fn copilot_auth_status_requires_the_authenticated_sdk_receipt() {
        let result = |fields| serde_json::json!({"jsonrpc":"2.0","id":1,"result":fields});
        assert_eq!(
            parse_copilot_status(
                &result(serde_json::json!({"isAuthenticated":true,"login":"alice"})),
                false
            ),
            Some("github.com/alice".into())
        );
        assert_eq!(
            parse_copilot_status(
                &result(serde_json::json!({"isAuthenticated":false,"login":"alice"})),
                false
            ),
            None
        );
        assert_eq!(
            parse_copilot_status(
                &result(
                    serde_json::json!({"isAuthenticated":true,"authType":"gh-cli","login":"alice"})
                ),
                true
            ),
            None
        );
        assert_eq!(
            parse_copilot_status(
                &result(
                    serde_json::json!({"isAuthenticated":true,"authType":"env","host":"https://fixture.ghe.com","login":"alice"})
                ),
                true
            ),
            Some("fixture.ghe.com/alice".into())
        );
    }
}
