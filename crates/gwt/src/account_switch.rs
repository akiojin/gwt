//! Resolve the execution account against the final host profile before spawn.

use std::{collections::HashMap, path::Path};

use gwt_agent::{
    model_connection::{self, LaunchSecret},
    session::AccountChoice,
    AccountSwitch, AccountSwitchReason, AgentId, ExecutionAccount, LaunchConfig, Session,
};
use gwt_core::{timestamp::UtcTimestamp, usage::account_limits::AccountLimit};

use crate::{
    account_homes::{self, VerifiedCopilot, COPILOT_TOKEN_ENV},
    execution_environments::{self, api_key_accounts, local_models, model_servers, Account, Store},
    github_apps::keys::{OsSecretStore, SecretStore},
};

const CLAUDE_RESUME_OWNER_UNCONFIRMED: &str = "Cannot resume this Claude Code conversation because the signed-in account could not be confirmed as its owner.";
const CLAUDE_RESUME_OWNER_UNRECORDED: &str = "Cannot resume this Claude Code conversation because gwt has no record of the account that started it, as with one from an earlier version of gwt.";
const CLAUDE_RESUME_ACCOUNT_MISSING: &str =
    "Cannot resume Claude Code without the original conversation account.";

/// Whether `detail` refuses a conversation for its account. Asking again for
/// the same conversation gets the same answer; only a new one can start.
pub fn refuses_conversation_account(detail: &str) -> bool {
    [
        CLAUDE_RESUME_OWNER_UNCONFIRMED,
        CLAUDE_RESUME_OWNER_UNRECORDED,
        CLAUDE_RESUME_ACCOUNT_MISSING,
    ]
    .iter()
    .any(|refusal| detail.contains(refusal))
}

/// Why a conversation whose owner is not confirmed cannot resume. Nobody signed
/// in to another account when the owner was never recorded.
fn owner_refusal(account: &ExecutionAccount) -> &'static str {
    if account.owner_identity.is_some() {
        CLAUDE_RESUME_OWNER_UNCONFIRMED
    } else {
        CLAUDE_RESUME_OWNER_UNRECORDED
    }
}

/// The account a saved Claude Code conversation was started with. A Claude
/// conversation resumes only under that account, so a Session that never
/// recorded it (Sessions saved before accounts were recorded) cannot resume.
pub(crate) fn claude_conversation_account<'a>(
    session: &'a Session,
    env_key: &str,
) -> Result<&'a ExecutionAccount, &'static str> {
    session
        .execution_account
        .as_ref()
        .filter(|account| account.env_key == env_key || account.is_model_server())
        .filter(|account| !account.account_id.trim().is_empty())
        .ok_or(CLAUDE_RESUME_ACCOUNT_MISSING)
}

/// Issue #8623: whether a saved Claude Code conversation can resume at all —
/// its account was recorded and is still confirmed as the owner. Restart asks
/// this before choosing Resume, so a conversation the launch would refuse
/// starts as a new conversation instead of failing.
pub(crate) fn claude_conversation_resumable(session: &Session) -> Result<(), &'static str> {
    let env_key = account_homes::home_env_key(AgentId::ClaudeCode.command())
        .ok_or(CLAUDE_RESUME_ACCOUNT_MISSING)?;
    let account = claude_conversation_account(session, env_key)?;
    if !account_homes::claude_conversation_owner_confirmed(account) {
        return Err(owner_refusal(account));
    }
    Ok(())
}

pub(crate) struct PoolAccountLaunch {
    pub(crate) account: ExecutionAccount,
    pub(crate) choice: AccountChoice,
    pub(crate) copilot: Option<VerifiedCopilot>,
    /// The key of an API key account or of a model server, for the environment
    /// of the process alone.
    pub(crate) key: Option<LaunchSecret>,
}

/// What an account that can be used signs in with, where it is not a file of
/// the tool.
#[derive(Default)]
struct Credentials {
    copilot: Option<VerifiedCopilot>,
    api_key: Option<String>,
}

/// Refusals observed in one pane during a switch. Existing sessions outside
/// this pane never inherit these exclusions.
#[derive(Default)]
pub(crate) struct PoolSwitchAttempt {
    held_accounts: HashMap<String, HeldAccount>,
}

/// An account that refused, until it has room again.
#[derive(Clone, Copy)]
struct HeldAccount {
    refused_at: UtcTimestamp,
    /// `None`: nothing told gwt when.
    reset: Option<UtcTimestamp>,
    /// How often it was tried again without knowing when, and refused.
    retries: u32,
}

impl HeldAccount {
    fn retry_at(&self) -> UtcTimestamp {
        self.refused_at + crate::scheduler::unknown_reset_retry_after(self.retries)
    }

    fn is_free(&self, now: UtcTimestamp) -> bool {
        self.reset.unwrap_or_else(|| self.retry_at()) <= now
    }
}

impl PoolSwitchAttempt {
    pub(crate) fn record_limit(
        &mut self,
        account: &str,
        reset: Option<UtcTimestamp>,
        now: UtcTimestamp,
    ) {
        // An account that worked for a while starts over.
        let retries = self.held_accounts.get(account).map_or(0, |held| {
            let was_a_retry = held.reset.is_none()
                && now >= held.retry_at()
                && now - held.retry_at() < crate::scheduler::unknown_reset_retry_after(0);
            if was_a_retry {
                held.retries.saturating_add(1)
            } else if held.reset.is_none() && now < held.retry_at() {
                held.retries
            } else {
                0
            }
        });
        let held = HeldAccount {
            refused_at: now,
            reset,
            retries,
        };
        self.held_accounts.insert(account.to_owned(), held);
    }

    /// Whether gwt still has to find out when an account has room again.
    pub(crate) fn lacks_a_reset(&self) -> bool {
        self.held_accounts.values().any(|held| held.reset.is_none())
    }

    /// Another agent on the same account may have been told when it has room
    /// again, before this one was refused or later.
    pub(crate) fn learn_resets(&mut self, limits: &[AccountLimit]) {
        for (account, held) in &mut self.held_accounts {
            if held.reset.is_none() {
                held.reset = limits
                    .iter()
                    .filter(|limit| limit.account_id == *account)
                    .filter_map(|limit| limit.observation.resets_at)
                    .find(|reset| *reset > held.refused_at);
            }
        }
    }

    pub(crate) fn next_account<'a>(
        &self,
        pool: impl IntoIterator<Item = &'a str>,
        current: &str,
        now: UtcTimestamp,
    ) -> Option<&'a str> {
        let mut pool: Vec<_> = pool.into_iter().collect();
        if let Some(index) = pool.iter().position(|id| *id == current) {
            pool.rotate_left(index + 1);
        }
        pool.into_iter().find(|id| {
            self.held_accounts
                .get(*id)
                .is_none_or(|held| held.is_free(now))
        })
    }

    pub(crate) fn next_reset<'a>(
        &self,
        pool: impl IntoIterator<Item = &'a str>,
        now: UtcTimestamp,
    ) -> Option<UtcTimestamp> {
        pool.into_iter()
            .filter_map(|id| self.held_accounts.get(id)?.reset)
            .filter(|at| *at > now)
            .min()
    }
}

pub(crate) fn pool_account_for_launch(
    config: &mut LaunchConfig,
    project_root: Option<&Path>,
    predecessor: Option<&Session>,
    cwd: &Path,
    report: impl FnMut(String),
) -> Result<Option<PoolAccountLaunch>, String> {
    account_for_launch(
        config,
        project_root,
        predecessor,
        cwd,
        &OsSecretStore::MODEL_KEYS,
        report,
    )
}

fn account_for_launch(
    config: &mut LaunchConfig,
    project_root: Option<&Path>,
    predecessor: Option<&Session>,
    cwd: &Path,
    keys: &dyn SecretStore,
    mut report: impl FnMut(String),
) -> Result<Option<PoolAccountLaunch>, String> {
    let switching = config.execution_account_switch_reason.is_some();
    if switching && config.execution_account_id.is_none() {
        return Err("An account switch requires an exact target account.".into());
    }
    let launch = model_server_for_launch(
        config,
        project_root,
        predecessor,
        keys,
        model_servers::not_answering,
    )?;
    if let Some(launch) = launch {
        return Ok(Some(launch));
    }
    let tool = config.agent_id.command();
    let env_key = account_homes::home_env_key(tool)
        .filter(|_| config.runtime_target == gwt_agent::LaunchRuntimeTarget::Host);
    let Some(env_key) = env_key else {
        // gwt hands over no sign-in here, but what is turned off starts nothing
        // with the tool's own either (tools-and-accounts FR-021, FR-031).
        let store = execution_environments::load();
        if store.is_err() {
            refuse_unread_paid_use(config, tool)?;
        }
        if let Ok(store) = store {
            store.learn_how_it_is_billed(tool);
            if store.tool_is_off(tool) {
                return Err(turned_off_refusal(config));
            }
            let mut used = store.clone().without_accounts_off();
            if let Some(root) = project_root {
                let prefs = project_prefs(root)?;
                if store.project_leaves_out(&prefs, tool) {
                    return Err(left_out_refusal(config));
                }
                used = store.with_accounts_of(&prefs);
            }
            if !started_by_hand(config) && used.tool_waits_for_paid_use(tool) {
                return Err(format!(
                    "{}.",
                    execution_environments::waits_for_a_yes_reason(tool)
                ));
            }
        }
        return Ok(None);
    };
    let previous = predecessor.and_then(|session| session.execution_account.as_ref());
    let auth_override = has_auth_override(config, env_key);
    // Pool order is appropriate for new work. A saved Claude conversation
    // belongs to one account even after a reorder or an explicit switch.
    let resume_account = if config.agent_id == AgentId::ClaudeCode
        && config.session_mode == gwt_agent::SessionMode::Resume
        && config.resume_session_id.is_some()
    {
        let account = predecessor
            .filter(|session| {
                session.exact_resume_session_id() == config.resume_session_id.as_deref()
            })
            .ok_or(CLAUDE_RESUME_ACCOUNT_MISSING)
            .and_then(|session| claude_conversation_account(session, env_key))?;
        if config
            .execution_account_id
            .as_ref()
            .is_some_and(|id| id != &account.account_id)
            || auth_override
        {
            return Err("Cannot resume a Claude Code conversation under another account.".into());
        }
        if !account_homes::claude_conversation_owner_confirmed(account) {
            return Err(owner_refusal(account).into());
        }
        Some(account)
    } else {
        None
    };
    if auth_override {
        if switching {
            return Err("The configured authentication prevents an account switch.".into());
        }
        let message = format!(
            "Using the configured {} authentication instead of an account pool.",
            config.agent_id.display_name()
        );
        tracing::info!(
            agent = tool,
            "explicit authentication overrides execution account selection"
        );
        // tools-and-accounts FR-031: a tool the project uses no account of does
        // not start here, whatever it would sign in with.
        let store = execution_environments::load();
        if store.is_err() {
            refuse_unread_paid_use(config, tool)?;
        }
        if let Ok(store) = store {
            if let Some(root) = project_root {
                if store.project_leaves_out(&project_prefs(root)?, tool) {
                    return Err(left_out_refusal(config));
                }
            }
            // A key of this computer's environment is no choice of gwt's user.
            if !started_by_hand(config)
                && store.without_accounts_off().tool_waits_for_paid_use(tool)
            {
                return Err(format!(
                    "{}.",
                    execution_environments::waits_for_a_yes_reason(tool)
                ));
            }
        }
        report(message);
        return Ok(None);
    }
    let store = match execution_environments::adopt_default_accounts(&[tool]) {
        Ok(store) => store,
        Err(error)
            if predecessor
                .and_then(|s| s.execution_account.as_ref())
                .is_none()
                && config.execution_account_id.is_none() =>
        {
            refuse_unread_paid_use(config, tool)?;
            tracing::warn!(%error, "Could not read execution accounts; using the existing launch environment");
            return Ok(None);
        }
        Err(error) => return Err(format!("Could not restore the execution account: {error}")),
    };
    let name = || config.agent_id.display_name();
    if resume_account.is_some_and(|saved| store.accounts_off.contains(&saved.account_id)) {
        return Err(format!(
            "The {} account this conversation belongs to is turned off. Turn it on in gwt's settings to continue it.",
            name()
        ));
    }
    if store.tool_is_off(tool) {
        return Err(turned_off_refusal(config));
    }
    store.learn_how_it_is_billed(tool);
    let mut store = store.without_accounts_off();
    if let Some(root) = project_root {
        let holds_conversation = |store: &Store| {
            resume_account.is_some_and(|saved| store.account(&saved.account_id).is_some())
        };
        let registered = holds_conversation(&store);
        let prefs = project_prefs(root)?;
        let left_out = store.project_leaves_out(&prefs, tool);
        store = store.with_accounts_of(&prefs);
        if registered && !holds_conversation(&store) {
            return Err("This project does not use the account this conversation belongs to. Choose it in the project's settings to continue it.".into());
        }
        // tools-and-accounts FR-031: never the tool's own sign-in instead.
        if left_out {
            return Err(left_out_refusal(config));
        }
    }
    let preferred = resume_account
        .map(|account| account.account_id.as_str())
        .or(config.execution_account_id.as_deref());
    // tools-and-accounts FR-008: what is billed for each use is taken only
    // where a person chose it: in the accounts, or by starting this work by
    // hand with it. Nobody chose what gwt starts by itself, also when it goes
    // on with work that already ran there.
    let ran_on = previous.map(|account| account.account_id.as_str());
    let by_hand = started_by_hand(config);
    // Nor does gwt start one by itself whose notice waits for an answer
    // (agent-management FR-261). A person answers it in the terminal.
    if by_hand || !config.skip_permissions {
        store = store.without_open_notices();
    }
    let waiting = store.accounts_that_wait_for_a_yes();
    // Opened again without anybody's press, it stays where it ran.
    let whole_tool = store.tool_waits_for_paid_use(tool) && !config.automatic_restore;
    let ones_of_tool = |store: &Store| {
        store
            .accounts
            .iter()
            .filter(|item| item.tool == tool)
            .count()
    };
    let had = ones_of_tool(&store);
    store.accounts.retain(|account| {
        !waiting.contains(&account.id)
            || (by_hand && (whole_tool || [preferred, ran_on].contains(&Some(account.id.as_str()))))
    });
    let gone = |id: &str| waiting.contains(id) && store.account(id).is_none();
    if preferred.is_some_and(gone) || (had > 0 && ones_of_tool(&store) == 0) {
        return Err(format!(
            "{}.",
            execution_environments::waits_for_a_yes_reason(tool)
        ));
    }
    let left_out = ones_of_tool(&store) < had;
    // A sign-in its maker refused starts nothing while another one is there
    // (scheduler FR-103). Alone it stays, so that the tool says what is wrong.
    let refused: Vec<String> = store
        .accounts
        .iter()
        .filter(|account| account.tool == tool && account_homes::sign_in_was_refused(account))
        .map(|account| account.id.clone())
        .collect();
    let another = |account: &Account| {
        account.tool == tool
            && !refused.contains(&account.id)
            && account_homes::pool_sign_in(account).is_some()
    };
    if preferred.is_none() && !refused.is_empty() && store.accounts.iter().any(another) {
        store
            .accounts
            .retain(|account| !refused.contains(&account.id));
    }
    let rows = crate::usage_reading::accounts();
    let model = config.model.as_deref().unwrap_or_default();
    let now = UtcTimestamp::now();
    // Only new work takes a turn, and only where nobody named an account
    // (launch-resolver FR-031).
    let takes_turn = !is_project_manager(config)
        && preferred.is_none()
        && !switching
        && config.session_mode == gwt_agent::SessionMode::Normal;
    let next = if is_project_manager(config) {
        // It would go on from a fuller one right after (Issue #9052).
        let kept = |_: &str| crate::environment_choice::PROJECT_MANAGER_SHARE;
        crate::usage_reading::account_to_start(&rows, &store, tool, model, kept, now)
    } else {
        let kept = crate::usage_reading::kept_for_project_managers(tool);
        let for_work = |last: Option<&str>| {
            crate::usage_reading::account_for_work(&rows, &store, tool, model, &kept, last, now)
        };
        if takes_turn {
            let pick = |last: Option<&str>| {
                let next = for_work(last);
                (next.id.to_owned(), next)
            };
            crate::account_turns::take(tool, pick).1
        } else {
            for_work(None)
        }
    };
    let selected = choose_account(&store, tool, previous, preferred, next.id, |account| {
        if resume_account.is_some_and(|saved| {
            saved.account_id != account.id || saved.credential_home != account.credential_home
        }) {
            return None;
        }
        if switching && preferred != Some(account.id.as_str()) {
            return None;
        }
        let home = account.credential_home.as_deref().map(Path::new);
        if home.is_some_and(|home| !account_homes::is_managed_home(tool, &account.id, home)) {
            tracing::info!(account_id = %account.id, "execution account home is unavailable");
            return None;
        }
        if account.uses_api_key() {
            return match api_key_accounts::key_of(keys, &account.id) {
                Ok(Some(key)) => Some(Credentials {
                    api_key: Some(key),
                    ..Credentials::default()
                }),
                missing => {
                    let reason = missing.err().unwrap_or_default();
                    tracing::warn!(account_id = %account.id, reason, "the API key of an account could not be read");
                    None
                }
            };
        }
        if config.agent_id == AgentId::Copilot {
            let identity = account.sign_in_identity.as_deref()?;
            return match account_homes::verified_copilot_launch(
                &account.id,
                home,
                identity,
                &config.env_vars,
                &config.remove_env,
                cwd,
            ) {
                Ok(copilot) => Some(Credentials {
                    copilot: Some(copilot),
                    ..Credentials::default()
                }),
                Err(reason) => {
                    tracing::info!(account_id = %account.id, reason, "Copilot account skipped");
                    None
                }
            };
        }
        account_homes::sign_in_state(tool, home).map(|_| Credentials::default())
    })
    .map_err(|error| {
        // Signing in again is one way on, and allowing the other is one. An
        // open notice is not what stopped this account: with its words the
        // failure would pass for a wait.
        let reason = execution_environments::waits_for_a_yes_reason(tool);
        if left_out && !crate::bypass_notice::waits_for_the_answer(&reason) {
            format!("{error} {reason}.")
        } else {
            error
        }
    })?;
    let Some((account, credentials)) = selected else {
        return Ok(None);
    };
    let choice = if switching {
        match config.execution_account_switch_reason {
            Some(AccountSwitchReason::RateLimit) => AccountChoice::AfterLimit,
            _ => AccountChoice::Asked,
        }
    } else if resume_account.is_some() {
        AccountChoice::Conversation
    } else if let Some(preferred) = preferred {
        if preferred == account.id {
            AccountChoice::Asked
        } else {
            AccountChoice::NextUsable
        }
    } else {
        choice_from_pool(&store, tool, &account.id, next, takes_turn)
    };
    if let (AgentId::ClaudeCode, Some(home)) = (&config.agent_id, &account.credential_home) {
        account_homes::prepare_claude_home(Path::new(home), cwd).map_err(|error| {
            format!("Could not prepare the Claude Code account folder: {error}")
        })?;
    }
    let owner_identity = (config.agent_id == AgentId::ClaudeCode)
        .then(|| account_homes::claude_owner_identity(account.credential_home.as_deref()))
        .flatten();
    let account = execution_account_for_launch(account, env_key, owner_identity, resume_account)?;
    if let Some((key, value)) =
        account_homes::account_launch_env(tool, account.credential_home.as_deref().map(Path::new))
    {
        if config.agent_id == AgentId::Codex {
            config.codex_auth_root =
                dunce::canonicalize(&value)
                    .ok()
                    .map(|path| gwt_agent::CodexAuthRoot {
                        path,
                        origin: gwt_agent::CodexAuthRootOrigin::CallerEnv,
                    });
        }
        config.env_vars.insert(key.to_owned(), value);
    }
    let key = credentials
        .api_key
        .map(|key| model_connection::use_api_key(config, &key))
        .transpose()?;
    Ok(Some(PoolAccountLaunch {
        account,
        choice,
        copilot: credentials.copilot,
        key,
    }))
}

/// Without the list of accounts nobody can have said yes.
fn refuse_unread_paid_use(config: &LaunchConfig, tool: &str) -> Result<(), String> {
    if started_by_hand(config) || !execution_environments::own_sign_in_is_paid_by_use(tool) {
        return Ok(());
    }
    Err(format!(
        "{}.",
        execution_environments::waits_for_a_yes_reason(tool)
    ))
}

/// Whether a person started this work, or the conversation it goes on with,
/// and chose its tool. The Project Manager is started by gwt.
pub(crate) fn started_by_hand(config: &LaunchConfig) -> bool {
    config.launch_route.is_attended() && !is_project_manager(config)
}

fn is_project_manager(config: &LaunchConfig) -> bool {
    config
        .working_dir
        .as_deref()
        .is_some_and(crate::pm_registry::is_canonical_pm_worktree)
}

/// Connect a launch to the model server it names, or to the one its
/// conversation runs on. Work of a server that is gone does not start
/// anywhere else: the user may have chosen it to keep the work there.
fn model_server_for_launch(
    config: &mut LaunchConfig,
    project_root: Option<&Path>,
    predecessor: Option<&Session>,
    keys: &dyn SecretStore,
    not_answering: impl Fn(&model_servers::ModelServer, Option<&str>) -> Option<String>,
) -> Result<Option<PoolAccountLaunch>, String> {
    let before = predecessor
        .and_then(|session| session.execution_account.as_ref())
        .filter(|account| account.is_model_server())
        .map(|account| account.account_id.as_str());
    // Work that starts by itself with a model of another company takes the key
    // that company's models need (tools-and-accounts FR-046). A conversation
    // that goes on, and what a person starts by hand, name theirs.
    let decided_by_model = config.execution_account_id.is_none()
        && before.is_none()
        && config.session_mode == gwt_agent::SessionMode::Normal
        && !started_by_hand(config);
    let by_model = decided_by_model.then(|| {
        execution_environments::companies::key_for_launch(
            config.agent_id.command(),
            config.model.as_deref(),
            project_root,
        )
    });
    let by_model = by_model.flatten();
    // It was turned off or deleted between the choice and the start. Its id is
    // the model of nobody.
    let local = config.model.as_deref();
    if let Some(tool) = local.filter(|model| {
        by_model.is_none()
            && before.is_none()
            && config.execution_account_id.is_none()
            && local_models::is_local_model(model)
    }) {
        return Err(format!(
            "{} takes no work of this project any more.",
            local_models::name(tool)
        ));
    }
    // The same for a key. An account of the tool's own maker has no such model;
    // a service that the person set up by hand can have it.
    if decided_by_model && by_model.is_none() && !config.env_vars.contains_key("ANTHROPIC_BASE_URL")
    {
        if let Some(company) = execution_environments::companies::registered_for(
            config.agent_id.command(),
            config.model.as_deref(),
        ) {
            return Err(format!(
                "The model belongs to {}, and no key of {} is in use here.",
                company.full_name(),
                company.name()
            ));
        }
    }
    let Some(id) = config
        .execution_account_id
        .as_deref()
        .or(before)
        .or(by_model.as_deref())
        .filter(|id| id.starts_with(model_servers::ID_PREFIX))
        .map(str::to_owned)
    else {
        return Ok(None);
    };
    let id = id.as_str();
    let choice = if before == Some(id) {
        AccountChoice::Conversation
    } else if by_model.is_some() {
        AccountChoice::Only
    } else {
        AccountChoice::Asked
    };
    let servers = model_servers::list().map_err(|error| error.to_string())?;
    let server = servers
        .iter()
        .find(|server| server.id == id)
        .ok_or("The account this work runs on is no longer registered.")?;
    model_servers::allowed(server, project_root)?;
    if config.resume_session_id.is_some() && before != Some(id) {
        return Err("A conversation of another account cannot go on with this account.".into());
    }
    if config.runtime_target != gwt_agent::LaunchRuntimeTarget::Host {
        return Err("This account can be used only for work outside Docker.".into());
    }
    if let Some(reason) = server.not_ready() {
        return Err(reason.to_string());
    }
    let key = model_servers::key_of(keys, server).map_err(|error| error.to_string())?;
    let stopped = not_answering(server, key.as_deref());
    model_servers::note_answer(server, stopped.clone());
    if let Some(reason) = stopped {
        // Work that starts by itself waits for the server or goes elsewhere.
        return Err(if started_by_hand(config) {
            reason
        } else {
            crate::scheduler::no_agent_ready_refusal(&local_models::wait_reason(&reason))
        });
    }
    let key = server.connect(config, key.as_deref())?;
    Ok(Some(PoolAccountLaunch {
        account: ExecutionAccount::model_server(&server.id),
        choice,
        copilot: None,
        key,
    }))
}

fn execution_account_for_launch(
    account: &Account,
    env_key: &str,
    owner_identity: Option<String>,
    resume_account: Option<&ExecutionAccount>,
) -> Result<ExecutionAccount, String> {
    if let Some(saved) = resume_account.filter(|saved| {
        !account_homes::claude_conversation_owner_matches(saved, owner_identity.as_deref())
    }) {
        return Err(owner_refusal(saved).into());
    }
    Ok(ExecutionAccount {
        account_id: account.id.clone(),
        env_key: env_key.to_owned(),
        credential_home: account.credential_home.clone(),
        owner_identity,
    })
}

/// Why `chosen` was taken from the accounts of `tool`, where `next` is the one
/// it should start with. New work of agents `takes_turn`; everything else goes
/// by the order.
fn choice_from_pool(
    store: &Store,
    tool: &str,
    chosen: &str,
    next: crate::usage_reading::AccountToStart<'_>,
    takes_turn: bool,
) -> AccountChoice {
    let accounts = store.accounts.iter().filter(|known| known.tool == tool);
    if accounts.count() == 1 {
        AccountChoice::Only
    } else if chosen != next.id {
        AccountChoice::NextUsable
    } else if !next.open {
        AccountChoice::MostLeft
    } else if takes_turn {
        AccountChoice::Turn
    } else if store.accounts_without_extra_charge(tool).first() == Some(&next.id) {
        AccountChoice::First
    } else {
        AccountChoice::Room
    }
}

fn choose_account<'a, T>(
    store: &'a Store,
    tool: &str,
    previous: Option<&ExecutionAccount>,
    explicit: Option<&str>,
    first: &str,
    usable: impl FnMut(&Account) -> Option<T>,
) -> Result<Option<(&'a Account, T)>, String> {
    if explicit.is_some_and(|id| store.account(id).is_none_or(|account| account.tool != tool)) {
        return Err(format!(
            "The selected execution account is unavailable for {tool}."
        ));
    }
    let account = store.select_pool_account(tool, explicit.or(Some(first)), usable);
    if account.is_none()
        && (explicit.is_some()
            || previous.is_some()
            || store.accounts.iter().any(|account| {
                account.tool == tool
                    && (account.origin.is_some() || account.credential_home.is_some())
            }))
    {
        let hint = if tool == AgentId::Copilot.command() {
            " Restore the registered sign-in in GitHub Copilot CLI and try again."
        } else {
            " Sign in to the tool and try again."
        };
        return Err(format!(
            "No signed-in execution account is available for {tool}.{hint}"
        ));
    }
    Ok(account)
}

fn project_prefs(root: &Path) -> Result<crate::SchedulerPrefs, String> {
    crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(root))
        .map_err(|error| format!("Could not read which accounts this project uses: {error}"))
}

fn turned_off_refusal(config: &LaunchConfig) -> String {
    format!(
        "Every {} account is turned off. Turn one on in gwt's settings.",
        config.agent_id.display_name()
    )
}

fn left_out_refusal(config: &LaunchConfig) -> String {
    format!(
        "This project uses none of the {} accounts. Choose one in the project's settings.",
        config.agent_id.display_name()
    )
}

fn has_auth_override(config: &LaunchConfig, home_key: &str) -> bool {
    let provider_keys: &[&str] = match config.agent_id {
        AgentId::ClaudeCode => &[
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_AUTH_TOKEN",
            "CLAUDE_CODE_OAUTH_TOKEN",
            "ANTHROPIC_BASE_URL",
        ],
        AgentId::Codex => &[
            "OPENAI_API_KEY",
            "CODEX_API_KEY",
            "OPENAI_BASE_URL",
            "CODEX_API_BASE_URL",
            "CHATGPT_BASE_URL",
        ],
        AgentId::GrokBuild => &["XAI_API_KEY", "GROK_API_KEY"],
        AgentId::Copilot => &[
            COPILOT_TOKEN_ENV,
            "GH_TOKEN",
            "GITHUB_TOKEN",
            "COPILOT_HOME",
            "GH_HOST",
            "COPILOT_GH_HOST",
            "COPILOT_PROVIDER_BASE_URL",
            "COPILOT_PROVIDER_API_KEY",
            "COPILOT_PROVIDERS_CONFIG",
        ],
        _ => &[],
    };
    let is_key = |actual: &str, expected: &str| {
        if cfg!(windows) {
            actual.eq_ignore_ascii_case(expected)
        } else {
            actual == expected
        }
    };
    config.env_vars.iter().any(|(key, value)| {
        !value.is_empty()
            && (is_key(key, home_key)
                || provider_keys.iter().any(|expected| is_key(key, expected))
                || (is_key(key, "HOME")
                    && gwt_config::home::user_home().is_some_and(|home| home != Path::new(value))))
    })
}

pub(crate) fn record_launch_account(
    session: &mut Session,
    predecessor: Option<&Session>,
    account: Option<ExecutionAccount>,
    reason: Option<AccountSwitchReason>,
) {
    session.execution_account = account;
    if let Some(predecessor) = predecessor {
        session
            .account_switches
            .clone_from(&predecessor.account_switches);
        if let Some((from, to)) = predecessor
            .execution_account
            .as_ref()
            .zip(session.execution_account.as_ref())
        {
            if from.account_id != to.account_id {
                tracing::info!(from = %from.account_id, to = %to.account_id, "resuming with a different execution account");
                session.account_switches.push(AccountSwitch {
                    from: from.account_id.clone(),
                    to: to.account_id.clone(),
                    reason: reason.unwrap_or(AccountSwitchReason::Manual),
                    at: UtcTimestamp::now(),
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution_environments::AccountOrigin;

    struct Keys(Option<&'static str>);

    impl SecretStore for Keys {
        fn put(&self, _: &str, _: &str) -> Result<(), String> {
            unreachable!("a launch only reads")
        }
        fn get(&self, _: &str) -> Result<Option<String>, String> {
            Ok(self.0.map(str::to_owned))
        }
        fn delete(&self, _: &str) -> Result<(), String> {
            unreachable!("a launch only reads")
        }
    }

    /// tools-and-accounts FR-021 and FR-031 hold where gwt hands over no
    /// sign-in: in a container, and for a tool that keeps one of its own.
    #[test]
    fn what_is_turned_off_does_not_start_in_a_container_either() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        execution_environments::mutate(|store| {
            store.register_account("claude");
            store.register_account("codex");
            Ok(())
        })
        .unwrap();
        let root = home.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        let start = |agent: AgentId, root: Option<&Path>| {
            let mut config = gwt_agent::AgentLaunchBuilder::new(agent).build();
            config.runtime_target = gwt_agent::LaunchRuntimeTarget::Docker;
            account_for_launch(&mut config, root, None, home.path(), &Keys(None), |_| {})
                .map(|launch| assert!(launch.is_none()))
        };
        assert_eq!(start(AgentId::ClaudeCode, Some(&root)), Ok(()));

        crate::mutate_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(&root), |prefs| {
            prefs.environments_off = Some(Default::default());
            prefs.environments_known = Some(["codex".to_string()].into());
        })
        .unwrap();
        let refused = start(AgentId::ClaudeCode, Some(&root)).unwrap_err();
        assert!(refused.contains("uses none of"), "{refused}");
        assert_eq!(start(AgentId::Codex, Some(&root)), Ok(()));

        execution_environments::set_account_used("claude", false).unwrap();
        let refused = start(AgentId::ClaudeCode, None).unwrap_err();
        assert!(refused.contains("is turned off"), "{refused}");
    }

    /// tools-and-accounts FR-008: the launch itself never takes what is billed
    /// by use without the person's word.
    #[test]
    fn a_launch_that_no_person_makes_never_takes_a_sign_in_that_is_billed_by_use() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let codex = home.path().join(".codex");
        std::fs::create_dir_all(&codex).unwrap();
        let by_key = r#"{"auth_mode":"apikey","OPENAI_API_KEY":"fixture"}"#;
        std::fs::write(codex.join("auth.json"), by_key).unwrap();
        execution_environments::mutate(|store| {
            store.was_signed_in("claude");
            store.register_account("codex");
            Ok(())
        })
        .unwrap();
        use gwt_agent::LaunchRoute::{Autonomous, Manual};
        use gwt_agent::LaunchRuntimeTarget::{Docker, Host};
        let start = |route, target, account: Option<&str>| {
            let mut config = gwt_agent::AgentLaunchBuilder::new(AgentId::Codex)
                .launch_route(route)
                .build();
            config.runtime_target = target;
            config.execution_account_id = account.map(str::to_owned);
            account_for_launch(&mut config, None, None, home.path(), &Keys(None), |_| {})
                .map(|launch| launch.map(|launch| launch.account.account_id))
        };
        for target in [Host, Docker] {
            let refused = start(Autonomous, target, None).unwrap_err();
            assert!(
                refused.contains("Codex is billed for each use"),
                "{refused}"
            );
        }
        let own = Ok(Some("codex".to_string()));
        assert_eq!(start(Manual, Host, None), own, "a person started Codex");
        assert!(start(Autonomous, Host, Some("codex")).is_err());
        assert_eq!(start(Manual, Host, Some("codex")), own);
        assert_eq!(start(Manual, Docker, None), Ok(None));

        // Work that ran there before, as when a used-up plan had moved it: gwt
        // does not go on with it by itself, a person does.
        let mut ran_there = Session::new(home.path(), "develop", AgentId::Codex);
        ran_there.agent_session_id = Some("conversation".into());
        ran_there.execution_account = Some(ExecutionAccount {
            account_id: "codex".into(),
            env_key: "CODEX_HOME".into(),
            credential_home: None,
            owner_identity: None,
        });
        let go_on = |route, cwd: &Path| {
            let mut config =
                crate::session_launch::launch_config_from_persisted_session(&ran_there);
            config.launch_route = route;
            config.working_dir = Some(cwd.to_path_buf());
            account_for_launch(
                &mut config,
                None,
                Some(&ran_there),
                home.path(),
                &Keys(None),
                |_| {},
            )
            .map(|launch| launch.map(|launch| launch.account.account_id))
        };
        assert_eq!(go_on(Manual, home.path()), own);
        assert!(go_on(Autonomous, home.path()).is_err());
        // Started by hand on a plan that is gone, and opened again when gwt
        // starts: it does not move there. What ran there stays there.
        let reopen = |account: &str| {
            let mut session = ran_there.clone();
            session.execution_account.as_mut().unwrap().account_id = account.into();
            let mut config = crate::session_launch::launch_config_from_persisted_session(&session);
            config.automatic_restore = true;
            pool_account_for_launch(&mut config, None, Some(&session), home.path(), |_| {})
                .map(|launch| launch.map(|launch| launch.account.account_id))
        };
        assert!(reopen("codex-9").is_err());
        assert_eq!(reopen("codex"), own);
        // The Project Manager is started by gwt, whatever its route says.
        let pm = gwt_core::paths::gwt_projects_dir().join("fixture/pm/worktree");
        assert!(go_on(Manual, &pm).is_err());

        // A project that leaves the plan out has not chosen it by that.
        let root = home.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        crate::mutate_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(&root), |prefs| {
            prefs.environments_off = Some(Default::default());
            prefs.sign_ins_off = ["claude".to_string()].into();
        })
        .unwrap();
        let mut config = gwt_agent::AgentLaunchBuilder::new(AgentId::Codex)
            .launch_route(Autonomous)
            .build();
        let there = account_for_launch(
            &mut config,
            Some(&root),
            None,
            home.path(),
            &Keys(None),
            |_| {},
        );
        assert!(there.is_err());
        assert!(
            crate::pm_registry::project_manager_waits_for_a_yes(&root, "claude")
                .is_some_and(|reason| reason.contains("Codex is billed for each use"))
        );
        assert_eq!(
            crate::pm_registry::project_manager_waits_for_a_yes(home.path(), "claude"),
            None
        );

        // Beside a plan of the same tool it is not the way out, by hand too.
        let (_, plan) =
            execution_environments::mutate(|store| store.add_pool_account("codex")).unwrap();
        assert!(start(Manual, Host, None).is_err(), "the plan is signed out");
        let file = Path::new(plan.credential_home.as_deref().unwrap()).join("auth.json");
        std::fs::write(file, r#"{"tokens":{"refresh_token":"fixture"}}"#).unwrap();
        assert_eq!(start(Manual, Host, None), Ok(Some(plan.id.clone())));

        execution_environments::set_account_used("codex", true).unwrap();
        assert_eq!(start(Autonomous, Host, Some("codex")), own);
        assert!(start(Autonomous, Host, None).is_ok());
    }

    /// Scheduler FR-103, AC-067: with two plans of one tool, the one its maker
    /// refused starts nothing while the other is there.
    #[test]
    fn new_work_leaves_out_the_account_whose_sign_in_was_refused() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let codex = home.path().join(".codex");
        std::fs::create_dir_all(&codex).unwrap();
        let sign_in = |home: &Path| {
            let plan = r#"{"tokens":{"refresh_token":"fixture"}}"#;
            std::fs::write(home.join("auth.json"), plan).unwrap();
        };
        sign_in(&codex);
        let (store, second) = execution_environments::mutate(|store| {
            store.register_account("codex");
            store.add_pool_account("codex")
        })
        .unwrap();
        let start = |account: Option<&str>| {
            let mut config = gwt_agent::AgentLaunchBuilder::new(AgentId::Codex)
                .launch_route(gwt_agent::LaunchRoute::Autonomous)
                .build();
            config.execution_account_id = account.map(str::to_owned);
            account_for_launch(&mut config, None, None, home.path(), &Keys(None), |_| {})
                .map(|launch| launch.map(|launch| launch.account.account_id))
        };
        let first = Ok(Some("codex".to_string()));
        assert_eq!(start(None), first);

        let later = UtcTimestamp::now()
            .checked_add(time::Duration::seconds(60))
            .unwrap();
        let refused = crate::sign_in_losses::LostSignIn {
            tool: "codex".into(),
            home: codex.clone(),
            since: later.to_rfc3339(),
        };
        crate::sign_in_losses::record(&refused, later);
        assert!(account_homes::sign_in_was_refused(&store.accounts[0]));
        assert_eq!(start(None), first, "the other one is not signed in");
        let pm = || crate::pm_registry::project_manager_place(home.path(), "codex", None).account;
        assert_eq!(pm().as_deref(), Some("codex"), "it says what is wrong");
        sign_in(Path::new(second.credential_home.as_deref().unwrap()));
        assert_eq!(start(None), Ok(Some(second.id.clone())));
        // Its room is that of the account that starts.
        let now = UtcTimestamp::now();
        let next = crate::usage_reading::account_to_start(&[], &store, "codex", "", |_| 0.0, now);
        assert_eq!(next.id, second.id);
        assert_eq!(pm().as_deref(), Some(second.id.as_str()));
        assert_eq!(start(Some("codex")), first, "chosen by name");

        // Put back by a person: it counts as signed in again.
        crate::sign_in_losses::give_back(&refused, &later.to_rfc3339());
        assert_eq!(start(None), first);
    }

    /// agent-management FR-261: gwt starts nothing by itself on an account
    /// whose notice waits for an answer; a person does, and so does what shows
    /// no notice.
    #[test]
    fn a_launch_that_no_person_makes_leaves_out_an_account_with_an_open_notice() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let sign_in = |home: &Path, state: &Path| {
            let plan = r#"{"claudeAiOauth":{"accessToken":"fixture"}}"#;
            std::fs::create_dir_all(home).unwrap();
            std::fs::write(home.join(".credentials.json"), plan).unwrap();
            std::fs::write(state, r#"{"oauthAccount":{"accountUuid":"fixture"}}"#).unwrap();
            account_homes::claude_said(home, r#"{"loggedIn":true,"authMethod":"claude.ai"}"#);
        };
        let (_, second) = execution_environments::mutate(|store| {
            store.was_signed_in("claude");
            store.add_pool_account("claude")
        })
        .unwrap();
        sign_in(
            &home.path().join(".claude"),
            &home.path().join(".claude.json"),
        );
        let other = Path::new(second.credential_home.as_deref().unwrap());
        sign_in(other, &other.join(".claude.json"));
        use gwt_agent::LaunchRoute::{Autonomous, Manual};
        let start = |route, skips, account: Option<&str>| {
            let mut config = gwt_agent::AgentLaunchBuilder::new(AgentId::ClaudeCode)
                .launch_route(route)
                .skip_permissions(skips)
                .build();
            config.execution_account_id = account.map(str::to_owned);
            account_for_launch(&mut config, None, None, home.path(), &Keys(None), |_| {})
                .map(|launch| launch.map(|launch| launch.account.account_id))
        };
        for account in [None, Some("claude")] {
            let refused = start(Autonomous, true, account).unwrap_err();
            assert!(
                crate::bypass_notice::waits_for_the_answer(&refused),
                "{refused}"
            );
            assert!(start(Autonomous, false, account).is_ok());
            assert!(start(Manual, true, account).is_ok());
        }
        crate::bypass_notice::answer(&crate::bypass_notice::BypassAnswer {
            account_id: second.id.clone(),
            owner: crate::bypass_notice::question().unwrap().owner,
            accept: true,
        })
        .unwrap();
        assert_eq!(start(Autonomous, true, None), Ok(Some(second.id.clone())));
        // Its own trouble is said as such, not as a wait for the other's answer.
        std::fs::remove_file(other.join(".credentials.json")).unwrap();
        account_homes::claude_said(other, r#"{"loggedIn":false}"#);
        let failed = start(Autonomous, true, None).unwrap_err();
        assert!(
            !crate::bypass_notice::waits_for_the_answer(&failed),
            "{failed}"
        );
        sign_in(other, &other.join(".claude.json"));
        let waits = || crate::pm_registry::project_manager_waits_for_a_yes(home.path(), "claude");
        let place = || crate::pm_registry::project_manager_place(home.path(), "claude", None);
        assert_eq!((waits(), place().account), (None, Some(second.id.clone())));
        execution_environments::set_account_used(&second.id, false).unwrap();
        let reason = waits().expect("the only account left waits");
        assert!(
            crate::bypass_notice::waits_for_the_answer(&reason),
            "{reason}"
        );
        assert_eq!(place().account, None);
        // An account that was signed out is no way around the question.
        execution_environments::mutate(|store| {
            store.was_signed_in("codex");
            Ok(())
        })
        .unwrap();
        assert!(waits().is_some());
        assert_eq!(place().account, None);
        assert!(!crate::pm_registry::project_manager_has_a_place(
            home.path(),
            "claude"
        ));
    }

    /// tools-and-accounts FR-008, AC-008: signing out of the plan is no word
    /// about the sign-in that is billed by use beside it.
    #[test]
    fn signing_out_of_a_plan_does_not_hand_the_work_to_what_is_billed_by_use() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let codex = home.path().join(".codex");
        std::fs::create_dir_all(&codex).unwrap();
        let by_key = r#"{"auth_mode":"apikey","OPENAI_API_KEY":"fixture"}"#;
        std::fs::write(codex.join("auth.json"), by_key).unwrap();
        let start = || {
            let mut config = gwt_agent::AgentLaunchBuilder::new(AgentId::Codex)
                .launch_route(gwt_agent::LaunchRoute::Autonomous)
                .build();
            account_for_launch(&mut config, None, None, home.path(), &Keys(None), |_| {})
                .map(|launch| launch.map(|launch| launch.account.account_id))
        };
        let own = Ok(Some("codex".to_string()));
        // Nobody ever signed in to Claude Code here: it is no plan to wait for.
        execution_environments::mutate(|store| {
            store.register_account("claude");
            store.register_account("codex");
            Ok(())
        })
        .unwrap();
        assert_eq!(start(), own);

        // A plan that was begun and given up is none either.
        let (_, plan) =
            execution_environments::mutate(|store| store.add_pool_account("codex")).unwrap();
        assert_eq!(start(), own);
        let signed_in = Path::new(plan.credential_home.as_deref().unwrap()).join("auth.json");
        std::fs::write(&signed_in, r#"{"tokens":{"refresh_token":"fixture"}}"#).unwrap();
        assert_eq!(start(), Ok(Some(plan.id.clone())));

        std::fs::remove_file(&signed_in).unwrap();
        for _ in 0..2 {
            let refused = start().unwrap_err();
            assert!(
                refused.contains("Codex is billed for each use"),
                "{refused}"
            );
        }
        execution_environments::set_account_used("codex", true).unwrap();
        assert_eq!(start(), own);
    }

    /// The same account, signed in on a plan first and by an API key later,
    /// keeps its place in the order but not the choice.
    #[test]
    fn a_plan_that_becomes_billed_by_use_waits_for_a_yes() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let codex = home.path().join(".codex");
        std::fs::create_dir_all(&codex).unwrap();
        let sign_in = |auth: &str| std::fs::write(codex.join("auth.json"), auth).unwrap();
        sign_in(r#"{"tokens":{"refresh_token":"fixture"}}"#);
        execution_environments::mutate(|store| {
            store.register_account("codex");
            Ok(())
        })
        .unwrap();
        let start = || {
            let mut config = gwt_agent::AgentLaunchBuilder::new(AgentId::Codex)
                .launch_route(gwt_agent::LaunchRoute::Autonomous)
                .build();
            account_for_launch(&mut config, None, None, home.path(), &Keys(None), |_| {})
                .map(|launch| launch.map(|launch| launch.account.account_id))
        };
        let own = Ok(Some("codex".to_string()));
        assert_eq!(start(), own);
        sign_in(r#"{"auth_mode":"apikey","OPENAI_API_KEY":"fixture"}"#);
        let refused = start().unwrap_err();
        assert!(
            refused.contains("Codex is billed for each use"),
            "{refused}"
        );
        execution_environments::set_account_used("codex", true).unwrap();
        assert_eq!(start(), own);
    }

    #[test]
    fn a_person_with_only_an_api_key_starts_work_with_it_until_a_plan_is_there() {
        const KEY: &str = "sk-fixture-1234";
        for (agent, sign_in, saved) in [
            (
                AgentId::ClaudeCode,
                ".credentials.json",
                r#"{"claudeAiOauth":{"accessToken":"fixture"}}"#,
            ),
            (
                AgentId::Codex,
                "auth.json",
                r#"{"tokens":{"refresh_token":"fixture"}}"#,
            ),
        ] {
            let home = tempfile::tempdir().unwrap();
            let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
            let tool = agent.command();
            let (_, key) = execution_environments::mutate(|store| {
                // The tool is installed and nobody signed in to it.
                store.register_account(tool);
                let id = store.add_pool_account(tool)?.id;
                let account = store
                    .accounts
                    .iter_mut()
                    .find(|account| account.id == id)
                    .unwrap();
                account.api_key_end = Some("1234".into());
                Ok(id)
            })
            .unwrap();
            let launch = |keys: &Keys| {
                let mut config = gwt_agent::AgentLaunchBuilder::new(agent.clone()).build();
                account_for_launch(&mut config, None, None, home.path(), keys, |_| {})
                    .map(|launch| (config, launch.unwrap()))
            };
            let (config, started) = launch(&Keys(Some(KEY))).unwrap();
            assert_eq!(started.account.account_id, key);
            let secret = started.key.unwrap();
            assert_eq!(secret.value, KEY);
            assert!(!serde_json::to_string(&config).unwrap().contains(KEY));
            assert!(launch(&Keys(None)).is_err(), "the key is gone");

            // tools-and-accounts FR-031: a project that chose other accounts
            // does not start the tool, not even on its own sign-in.
            let root = home.path().join("project");
            std::fs::create_dir_all(&root).unwrap();
            let choose = |ids: &[&str]| {
                let chosen = ids.iter().map(|id| id.to_string()).collect();
                crate::mutate_scheduler_prefs(
                    &crate::scheduler_prefs_path_for_repo_path(&root),
                    |prefs| {
                        prefs.environments_off = Some(Default::default());
                        prefs.environments_known = Some(chosen);
                    },
                )
                .unwrap();
                let mut config = gwt_agent::AgentLaunchBuilder::new(agent.clone()).build();
                account_for_launch(
                    &mut config,
                    Some(&root),
                    None,
                    home.path(),
                    &Keys(Some(KEY)),
                    |_| {},
                )
            };
            assert_eq!(choose(&[&key]).unwrap().unwrap().account.account_id, key);
            assert!(choose(&["another"]).err().unwrap().contains("uses none of"));
            // Nor with a sign-in that is set by hand.
            let by_hand = |root: Option<&Path>| {
                let home_key = account_homes::home_env_key(tool).unwrap();
                let mut config = gwt_agent::AgentLaunchBuilder::new(agent.clone())
                    .env(home_key, "configured-home")
                    .build();
                account_for_launch(&mut config, root, None, home.path(), &Keys(None), |_| {})
            };
            assert!(by_hand(Some(&root)).err().unwrap().contains("uses none of"));
            assert!(by_hand(None).unwrap().is_none());
            choose(&[&key]).unwrap();
            assert!(by_hand(Some(&root)).unwrap().is_none());

            // A plan added later comes first until the person orders them.
            let (_, plan) =
                execution_environments::mutate(|store| store.add_pool_account(tool)).unwrap();
            let file = Path::new(plan.credential_home.as_deref().unwrap()).join(sign_in);
            std::fs::write(file, saved).unwrap();
            let (_, started) = launch(&Keys(Some(KEY))).unwrap();
            assert_eq!(started.account.account_id, plan.id);
            assert!(started.key.is_none());
        }
    }

    struct OneKey;

    impl SecretStore for OneKey {
        fn put(&self, _: &str, _: &str) -> Result<(), String> {
            unreachable!("a launch saves no key")
        }
        fn get(&self, name: &str) -> Result<Option<String>, String> {
            Ok(name
                .starts_with("model-server-")
                .then(|| "sk-of-the-server".into()))
        }
        fn delete(&self, _: &str) -> Result<(), String> {
            unreachable!("a launch removes no key")
        }
    }

    /// runtime-environment-model FR-037, tools-and-accounts AC-009 and AC-011.
    #[test]
    fn work_on_a_local_model_starts_and_goes_on_there_only() {
        let _guard = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let saved = |servers: serde_json::Value| {
            let path = gwt_core::paths::gwt_home().join("machine-state/model-servers.json");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let file = serde_json::json!({"schema_version": 1, "servers": servers});
            std::fs::write(path, file.to_string()).unwrap();
        };
        let server = |id: &str, models: &[&str]| {
            serde_json::json!({
                "id": id, "name": id, "address": "http://127.0.0.1:1234", "key_end": "rver",
                "model": "qwen3-coder", "models": models, "formats": ["anthropic_messages"],
            })
        };
        let start = |config: &mut LaunchConfig, from: Option<&Session>| {
            model_server_for_launch(config, None, from, &OneKey, |_, _| None)
        };
        let new = |agent, id: Option<&str>| {
            let mut config = gwt_agent::AgentLaunchBuilder::new(agent).build();
            config.execution_account_id = id.map(str::to_owned);
            config
        };
        saved(serde_json::json!([server(
            "model-server-work",
            &["qwen3-coder"]
        )]));

        let mut config = new(AgentId::ClaudeCode, Some("model-server-work"));
        let launch = start(&mut config, None).unwrap().unwrap();
        assert!(launch.account.is_model_server());
        assert_eq!(launch.key.unwrap().value, "sk-of-the-server");
        assert_eq!(
            config.env_vars["ANTHROPIC_BASE_URL"],
            "http://127.0.0.1:1234"
        );
        assert!(!serde_json::to_string(&config)
            .unwrap()
            .contains("sk-of-the-server"));

        // A server that is stopped is told before anything starts, and none
        // is asked for work that is not its own.
        let stopped = |config: &mut LaunchConfig| {
            model_server_for_launch(config, None, None, &OneKey, |server, key| {
                assert_eq!(key, Some("sk-of-the-server"));
                Some(format!("{} is stopped", server.name))
            })
        };
        let mut config = new(AgentId::ClaudeCode, Some("model-server-work"));
        assert_eq!(
            stopped(&mut config).err().as_deref(),
            Some("model-server-work is stopped")
        );
        assert!(!config.env_vars.contains_key("ANTHROPIC_BASE_URL"));
        assert!(stopped(&mut new(AgentId::ClaudeCode, None))
            .unwrap()
            .is_none());

        // runtime-environment-model AC-025: the key of another company goes to
        // that company, whatever the file says of an address.
        saved(serde_json::json!([
            server("model-server-work", &["qwen3-coder"]),
            {"id": "model-server-zai", "name": "Z.ai", "company": "zai", "key_end": "rver", "model": "glm-5.4"},
        ]));
        let mut config = new(AgentId::ClaudeCode, Some("model-server-zai"));
        let zai = start(&mut config, None).unwrap().unwrap();
        assert!(zai.account.is_model_server());
        assert_eq!(zai.key.unwrap().value, "sk-of-the-server");
        assert_eq!(
            config.env_vars["ANTHROPIC_BASE_URL"],
            "https://api.z.ai/api/anthropic"
        );
        assert!(!serde_json::to_string(&config)
            .unwrap()
            .contains("sk-of-the-server"));

        // tools-and-accounts FR-021: turned off, an account starts nothing and
        // continues nothing.
        let mut earlier = Session::new(home.path(), "develop", AgentId::ClaudeCode);
        earlier.execution_account = Some(zai.account);
        let turn = |on: bool| {
            execution_environments::mutate(|store| {
                store
                    .set_account_used("model-server-zai", on, &["model-server-zai".into()])
                    .map_err(|refusal| std::io::Error::other(refusal.to_string()))
            })
            .unwrap();
        };
        turn(false);
        let on_zai = || new(AgentId::ClaudeCode, Some("model-server-zai"));
        assert!(start(&mut on_zai(), None).is_err());
        // tools-and-accounts FR-046: work chosen before that does not start
        // with a model that the account of the tool lacks.
        let by_itself = |model: &str| {
            let mut config = new(AgentId::ClaudeCode, None);
            config.launch_route = gwt_agent::LaunchRoute::Autonomous;
            config.model = Some(model.to_owned());
            start(&mut config, None)
        };
        let refused = by_itself("glm-5.4").err().unwrap();
        assert!(refused.contains("belongs to Z.ai GLM"), "{refused}");
        // Nor once the key is deleted. No key of Kimi was ever here.
        let refused = by_itself("kimi-k3.1-pro").err().unwrap();
        assert!(refused.contains("no key of Moonshot AI"), "{refused}");
        assert!(by_itself("opus").unwrap().is_none());
        let mut going_on = crate::session_launch::launch_config_from_persisted_session(&earlier);
        assert!(start(&mut going_on, Some(&earlier)).is_err());
        turn(true);
        assert!(start(&mut going_on, Some(&earlier)).is_ok());

        // FR-034: a project of chosen accounts sends nothing to another
        // company. A local model stays a choice there.
        let project = tempfile::tempdir().unwrap();
        let start_in_project = |id: &str| {
            let mut config = new(AgentId::ClaudeCode, Some(id));
            model_server_for_launch(&mut config, Some(project.path()), None, &OneKey, |_, _| {
                None
            })
        };
        let offered = || {
            let accounts = model_servers::launch_accounts(project.path()).unwrap();
            accounts
                .into_iter()
                .map(|account| account.id)
                .collect::<Vec<_>>()
        };
        assert!(start_in_project("model-server-zai").is_ok());
        assert_eq!(offered(), ["model-server-work", "model-server-zai"]);
        crate::mutate_scheduler_prefs(
            &crate::scheduler_prefs_path_for_repo_path(project.path()),
            |prefs| prefs.environments_known = Some(["claude".to_owned()].into()),
        )
        .unwrap();
        assert!(start_in_project("model-server-zai").is_err());
        assert!(start_in_project("model-server-work").is_ok());
        assert_eq!(offered(), ["model-server-work"]);

        // tools-and-accounts AC-067: work gwt gives a local model names it by
        // its id, and starts there or nowhere.
        let given = |id: &str, stopped: Option<&str>| {
            let mut config = new(AgentId::ClaudeCode, None);
            config.launch_route = gwt_agent::LaunchRoute::Autonomous;
            config.model = Some(id.to_owned());
            // A service of the person's own changes nothing about it.
            let own = "http://127.0.0.1:5678".to_owned();
            config.env_vars.insert("ANTHROPIC_BASE_URL".into(), own);
            let stopped = stopped.map(str::to_owned);
            let launch =
                model_server_for_launch(&mut config, None, None, &OneKey, |_, _| stopped.clone());
            (launch, config)
        };
        let (there, config) = given("model-server-work", None);
        assert_eq!(
            there.unwrap().unwrap().account.account_id,
            "model-server-work"
        );
        assert_eq!(config.model.as_deref(), Some("qwen3-coder"));
        assert_eq!(
            config.env_vars["ANTHROPIC_BASE_URL"],
            "http://127.0.0.1:1234"
        );
        let why = given("model-server-work", Some("It is off."))
            .0
            .err()
            .unwrap();
        assert!(why.contains(local_models::STARTS_AFTER), "{why}");
        let why = given("model-server-gone", None).0.err().unwrap();
        assert!(why.contains("takes no work"), "{why}");

        // Work that names none is left to the accounts of the makers.
        for id in [None, Some("claude")] {
            let mut config = new(AgentId::ClaudeCode, id);
            assert!(start(&mut config, None).unwrap().is_none());
            assert!(!config.env_vars.contains_key("ANTHROPIC_BASE_URL"));
        }
        // The server speaks no API of Codex.
        assert!(start(&mut new(AgentId::Codex, Some("model-server-work")), None).is_err());

        // It goes on there, with its conversation and without.
        let mut session = Session::new(home.path(), "develop", AgentId::ClaudeCode);
        session.execution_account = Some(launch.account);
        for conversation in [Some("conversation"), None] {
            session.agent_session_id = conversation.map(str::to_owned);
            assert_eq!(claude_conversation_resumable(&session), Ok(()));
            let mut config = crate::session_launch::launch_config_from_persisted_session(&session);
            assert_eq!(config.resume_session_id.as_deref(), conversation);
            assert!(start(&mut config, Some(&session)).unwrap().is_some());
        }
        // A launch built elsewhere, like Resume of a Work, is held to it too.
        for (mode, predecessor) in [
            (gwt_agent::SessionMode::Resume, Some(session.id.as_str())),
            (gwt_agent::SessionMode::Continue, Some(session.id.as_str())),
            (gwt_agent::SessionMode::Normal, None),
        ] {
            let mut config = gwt_agent::AgentLaunchBuilder::new(AgentId::ClaudeCode)
                .session_mode(mode)
                .build();
            crate::session_launch::stay_on_model_server(&mut config, &session);
            assert_eq!(config.predecessor_session_id.as_deref(), predecessor);
            assert!(start(&mut config, Some(&session)).unwrap().is_some());
        }
        // Another conversation does not come here.
        let mut foreign = new(AgentId::ClaudeCode, Some("model-server-work"));
        foreign.resume_session_id = Some("of-another-account".into());
        assert!(start(&mut foreign, None).is_err());

        // A model or a server that is gone stops the work instead of moving it.
        saved(serde_json::json!([server(
            "model-server-work",
            &["another"]
        )]));
        let mut config = crate::session_launch::launch_config_from_persisted_session(&session);
        assert!(start(&mut config, Some(&session)).is_err());
        saved(serde_json::json!([]));
        assert!(start(&mut config, Some(&session)).is_err());
        assert!(start(&mut config, None).is_err(), "also without its record");
    }

    #[test]
    fn quota_switch_selects_the_next_account_and_waits_for_the_earliest_reset() {
        let mut attempt = PoolSwitchAttempt::default();
        let now = UtcTimestamp::now();
        let reset_a = now + time::Duration::hours(2);
        let reset_b = now + time::Duration::hours(1);
        let pool = ["a", "b", "c"];

        attempt.record_limit("a", Some(reset_a), now);
        assert_eq!(attempt.next_account(pool, "a", now), Some("b"));
        attempt.record_limit("b", Some(reset_b), now);
        assert_eq!(attempt.next_account(pool, "b", now), Some("c"));
        attempt.record_limit("c", None, now);
        assert_eq!(attempt.next_account(pool, "c", now), None);
        assert_eq!(attempt.next_reset(pool, now), Some(reset_b));
        assert_eq!(attempt.next_account(pool, "c", reset_b), Some("b"));
    }

    /// agent-interruption-lifecycle FR-090: an account whose reset nobody told
    /// is never given up. It has room when another agent on it was told, and
    /// otherwise it is tried again after a growing time.
    #[test]
    fn an_account_without_a_known_reset_is_tried_again() {
        let now: UtcTimestamp = "2026-12-30T16:10:06Z".parse().unwrap();
        let minutes = |minutes| now + time::Duration::minutes(minutes);
        let next = |attempt: &PoolSwitchAttempt, at| attempt.next_account(["a"], "a", at);
        let mut attempt = PoolSwitchAttempt::default();
        attempt.record_limit("a", None, now);
        assert!(attempt.lacks_a_reset());
        assert_eq!(attempt.next_reset(["a"], now), None, "it says no time");
        assert_eq!(next(&attempt, minutes(29)), None);
        assert_eq!(next(&attempt, minutes(30)), Some("a"));
        // Refused again: twice the time from then on, at most four hours.
        attempt.record_limit("a", None, minutes(31));
        assert_eq!(next(&attempt, minutes(90)), None);
        assert_eq!(next(&attempt, minutes(91)), Some("a"));
        // The same refusal told twice is no other try.
        attempt.record_limit("a", None, minutes(32));
        assert_eq!(next(&attempt, minutes(92)), Some("a"));
        let mut at = minutes(92);
        for _ in 0..9 {
            attempt.record_limit("a", None, at);
            at += time::Duration::hours(4);
            assert_eq!(next(&attempt, at), Some("a"));
        }
        // It worked for a day, so it starts over.
        let later = at + time::Duration::days(1);
        attempt.record_limit("a", None, later);
        let first = later + time::Duration::minutes(30);
        assert_eq!(next(&attempt, first), Some("a"));

        let told = |account: &str, reset| AccountLimit {
            provider: gwt_core::usage::UsageProvider::ClaudeCode,
            account_id: account.into(),
            observation: gwt_core::usage::LimitObservation {
                detected_at: now,
                resets_at: Some(reset),
                series: None,
            },
        };
        let mut attempt = PoolSwitchAttempt::default();
        attempt.record_limit("a", None, now);
        // Neither of another account, nor of a limit that was over by then.
        attempt.learn_resets(&[told("b", minutes(2)), told("a", now)]);
        assert!(attempt.lacks_a_reset());
        attempt.learn_resets(&[told("a", minutes(2))]);
        assert!(!attempt.lacks_a_reset());
        assert_eq!(attempt.next_reset(["a"], now), Some(minutes(2)));
        assert_eq!(next(&attempt, minutes(1)), None);
        assert_eq!(next(&attempt, minutes(2)), Some("a"));
        // What the refusal itself says stands.
        attempt.record_limit("a", Some(minutes(9)), minutes(3));
        attempt.learn_resets(&[told("a", minutes(200))]);
        assert_eq!(attempt.next_reset(["a"], now), Some(minutes(9)));
    }

    #[test]
    fn claude_resume_requires_the_recorded_account_and_home_despite_pool_order() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let default = home.path().join(".claude");
        std::fs::create_dir_all(&default).unwrap();
        let account = execution_environments::mutate(|store| {
            store.register_account("claude").unwrap();
            store.add_pool_account("claude")
        })
        .unwrap()
        .1;
        let managed = account.credential_home.as_deref().unwrap();
        let projects = Path::new(managed).join("projects/repo");
        std::fs::create_dir_all(&projects).unwrap();
        std::fs::write(
            projects.join("conversation.jsonl"),
            serde_json::json!({"cwd": home.path()}).to_string(),
        )
        .unwrap();
        for path in [&default, Path::new(managed)] {
            std::fs::write(
                path.join(".credentials.json"),
                r#"{"claudeAiOauth":{"accessToken":"fixture"}}"#,
            )
            .unwrap();
        }
        let mut previous = Session::new(home.path(), "develop", AgentId::ClaudeCode);
        previous.agent_session_id = Some("conversation".into());
        previous.execution_account = Some(ExecutionAccount {
            account_id: account.id.clone(),
            env_key: "CLAUDE_CONFIG_DIR".into(),
            credential_home: account.credential_home.clone(),
            owner_identity: None,
        });
        let resume = |session: &Session, target: Option<&str>| {
            let mut config = crate::session_launch::launch_config_from_persisted_session(session);
            config.execution_account_id = target.map(str::to_owned);
            pool_account_for_launch(&mut config, None, Some(session), home.path(), |_| {})?;
            Ok::<_, String>(config)
        };
        let config = resume(&previous, None).unwrap();
        assert_eq!(
            config.env_vars.get("CLAUDE_CONFIG_DIR").map(String::as_str),
            Some(managed)
        );
        assert_eq!(config.resume_session_id.as_deref(), Some("conversation"));
        use crate::project_runtime::continuation::{
            provider_conversation_availability, ProviderConversationAvailability,
        };
        assert_eq!(
            provider_conversation_availability(&previous),
            ProviderConversationAvailability::Present
        );
        assert!(resume(&previous, Some("claude")).is_err());
        previous.execution_account.as_mut().unwrap().credential_home = None;
        assert!(resume(&previous, None).is_err());
        previous.execution_account = None;
        assert!(resume(&previous, None).is_err());
        assert_eq!(
            provider_conversation_availability(&previous),
            ProviderConversationAvailability::Foreign
        );
    }

    #[test]
    fn claude_resume_requires_the_conversation_owner_in_the_default_home() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let default = home.path().join(".claude");
        let projects = default.join("projects/repo");
        std::fs::create_dir_all(&projects).unwrap();
        std::fs::write(
            projects.join("conversation.jsonl"),
            serde_json::json!({"cwd": home.path()}).to_string(),
        )
        .unwrap();
        let sign_in = |account: &str, token: &str| {
            std::fs::write(
                home.path().join(".claude.json"),
                serde_json::json!({"oauthAccount": {
                    "accountUuid": account,
                    "organizationUuid": "fixture-org",
                }})
                .to_string(),
            )
            .unwrap();
            std::fs::write(
                default.join(".credentials.json"),
                serde_json::json!({"claudeAiOauth": {"accessToken": token}}).to_string(),
            )
            .unwrap();
        };
        sign_in("fixture-account-a", "fixture-token-a1");

        // A conversation started by account A records A as its owner.
        let mut config = gwt_agent::AgentLaunchBuilder::new(AgentId::ClaudeCode).build();
        let launch = pool_account_for_launch(&mut config, None, None, home.path(), |_| {})
            .unwrap()
            .unwrap();
        let mut previous = Session::new(home.path(), "develop", AgentId::ClaudeCode);
        previous.agent_session_id = Some("conversation".into());
        record_launch_account(&mut previous, None, Some(launch.account), None);
        let owner = previous
            .execution_account
            .as_ref()
            .and_then(|account| account.owner_identity.clone())
            .expect("the conversation owner is recorded");
        let stored = serde_json::to_string(&previous).unwrap();
        for secret in ["fixture-account-a", "fixture-org", "fixture-token-a1"] {
            assert!(!stored.contains(secret), "{secret} must not be stored");
        }

        let resume = |session: &Session| {
            let mut config = crate::session_launch::launch_config_from_persisted_session(session);
            pool_account_for_launch(&mut config, None, Some(session), home.path(), |_| {})
                .map(|launch| launch.map(|launch| launch.account))
        };
        use crate::project_runtime::continuation::{
            provider_conversation_availability, ProviderConversationAvailability,
        };

        // AC-2: a token refresh for the same account keeps the conversation.
        sign_in("fixture-account-a", "fixture-token-a2");
        let resumed = resume(&previous).unwrap().unwrap();
        assert_eq!(resumed.owner_identity.as_deref(), Some(owner.as_str()));
        assert_eq!(
            provider_conversation_availability(&previous),
            ProviderConversationAvailability::Present
        );

        // AC-1: account B signing in to the same home must not resume A's work.
        sign_in("fixture-account-b", "fixture-token-b1");
        let error = resume(&previous).unwrap_err();
        assert_eq!(error, CLAUDE_RESUME_OWNER_UNCONFIRMED);
        for secret in ["fixture-account", "fixture-token", owner.as_str()] {
            assert!(!error.contains(secret), "{secret} must not be shown");
        }
        assert_eq!(
            provider_conversation_availability(&previous),
            ProviderConversationAvailability::Foreign
        );

        // AC-3: a conversation without a confirmed owner is never resumed.
        sign_in("fixture-account-a", "fixture-token-a3");
        // One from before owners were recorded says so, and blames no sign-in.
        previous.execution_account.as_mut().unwrap().owner_identity = None;
        assert_eq!(
            resume(&previous).unwrap_err(),
            CLAUDE_RESUME_OWNER_UNRECORDED
        );
        assert!(refuses_conversation_account(CLAUDE_RESUME_OWNER_UNRECORDED));
        assert_eq!(
            provider_conversation_availability(&previous),
            ProviderConversationAvailability::Foreign
        );
        previous.execution_account.as_mut().unwrap().owner_identity = Some(owner);
        std::fs::remove_file(home.path().join(".claude.json")).unwrap();
        assert!(resume(&previous).is_err());
        assert_eq!(
            provider_conversation_availability(&previous),
            ProviderConversationAvailability::Foreign
        );
    }

    #[test]
    fn claude_resume_rejects_an_owner_change_at_final_capture() {
        let mut store = Store::default();
        let mut selected = store.register_account("claude").unwrap().clone();
        let env_key = "CLAUDE_CONFIG_DIR";

        for home in [None, Some("fixture-managed-home".into())] {
            selected.credential_home = home;
            let previous = execution_account_for_launch(
                &selected,
                env_key,
                Some("fixture-owner-a".into()),
                None,
            )
            .unwrap();
            let capture =
                |owner| execution_account_for_launch(&selected, env_key, owner, Some(&previous));

            assert_eq!(capture(Some("fixture-owner-a".into())).unwrap(), previous);
            assert!(capture(Some("fixture-owner-b".into())).is_err());
            assert!(capture(None).is_err());
        }
    }

    #[test]
    fn a_resume_uses_current_pool_priority_and_records_the_account_change() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let register = |id| {
            let path = account_homes::prepare("grok", id).unwrap();
            std::fs::write(path.join("auth.json"), r#"{"profile":{"key":"dummy"}}"#).unwrap();
            path
        };
        let first = register("first");
        let second = register("second");
        execution_environments::mutate(|store| {
            for (id, path) in [("first", &first), ("second", &second)] {
                store.accounts.push(Account {
                    id: id.into(),
                    tool: "grok".into(),
                    name: id.into(),
                    credential_home: Some(path.to_str().unwrap().to_owned()),
                    added_at: None,
                    origin: Some(AccountOrigin::Added),
                    sign_in_identity: None,
                    api_key_end: None,
                });
            }
            Ok(())
        })
        .unwrap();
        let fresh = || gwt_agent::AgentLaunchBuilder::new(AgentId::GrokBuild).build();
        let mut previous = Session::new(home.path(), "develop", AgentId::GrokBuild);
        previous.agent_session_id = Some("existing-conversation".into());
        let mut config = fresh();
        config.execution_account_id = Some("second".into());
        let launch = pool_account_for_launch(&mut config, None, None, home.path(), |_| {})
            .unwrap()
            .unwrap();
        record_launch_account(&mut previous, None, Some(launch.account), None);
        assert_eq!(config.env_vars["GROK_HOME"], second.to_str().unwrap());

        let mut config = crate::session_launch::launch_config_from_persisted_session(&previous);
        let launch =
            pool_account_for_launch(&mut config, None, Some(&previous), home.path(), |_| {})
                .unwrap()
                .unwrap();
        assert_eq!(launch.account.account_id, "first");
        assert_eq!(launch.choice, AccountChoice::First);
        assert_eq!(config.env_vars["GROK_HOME"], first.to_str().unwrap());

        let used = |id: &str, on: bool| {
            execution_environments::mutate(|store| Ok(store.set_account_used(id, on, &[])?))
                .unwrap()
        };
        let start = |config: &mut LaunchConfig| {
            pool_account_for_launch(config, None, None, home.path(), |_| {})
                .map(|launch| launch.map(|launch| (launch.account.account_id, launch.choice)))
        };
        // The one before it is there, but signed out.
        let sign_in = first.join("auth.json");
        let aside = first.join("aside.json");
        std::fs::rename(&sign_in, &aside).unwrap();
        assert_eq!(
            start(&mut fresh()),
            Ok(Some(("second".into(), AccountChoice::NextUsable)))
        );
        // Nobody asked for the one that takes the place of an asked one.
        for (asked, choice) in [
            ("first", AccountChoice::NextUsable),
            ("second", AccountChoice::Asked),
        ] {
            let mut config = fresh();
            config.execution_account_id = Some(asked.into());
            assert_eq!(start(&mut config), Ok(Some(("second".into(), choice))));
        }
        std::fs::rename(&aside, &sign_in).unwrap();
        execution_environments::mutate(|store| Ok(store.register_account("codex").is_some()))
            .unwrap();
        used("first", false);
        assert_eq!(
            start(&mut fresh()),
            Ok(Some(("second".into(), AccountChoice::Only)))
        );
        used("second", false);
        // Not even with the tool's own sign-in.
        assert!(start(&mut fresh()).unwrap_err().contains("turned off"));
        used("first", true);
        used("second", true);

        account_homes::remove("grok", "second").unwrap();
        let mut config = crate::session_launch::launch_config_from_persisted_session(&previous);
        config.execution_account_id = Some("first".into());
        config.execution_account_switch_reason = Some(AccountSwitchReason::RateLimit);
        let launch =
            pool_account_for_launch(&mut config, None, Some(&previous), home.path(), |_| {})
                .unwrap()
                .unwrap();
        assert_eq!(config.env_vars["GROK_HOME"], first.to_str().unwrap());
        assert_eq!(launch.choice, AccountChoice::AfterLimit);
        let mut resumed =
            crate::session_launch::initialize_launch_session(home.path(), home.path(), &config);
        record_launch_account(
            &mut resumed,
            Some(&previous),
            Some(launch.account),
            config.execution_account_switch_reason,
        );
        assert_eq!(
            resumed.exact_resume_session_id(),
            previous.exact_resume_session_id()
        );
        assert_eq!(resumed.execution_account.unwrap().account_id, "first");
        assert_eq!(resumed.account_switches[0].from, "second");
        assert_eq!(resumed.account_switches[0].to, "first");
        assert_eq!(
            resumed.account_switches[0].reason,
            AccountSwitchReason::RateLimit
        );
        let mut config = fresh();
        config.execution_account_id = Some("second".into());
        config.execution_account_switch_reason = Some(AccountSwitchReason::RateLimit);
        assert!(
            pool_account_for_launch(&mut config, None, Some(&previous), home.path(), |_| {})
                .is_err()
        );
    }

    #[test]
    fn the_choice_says_what_decided_it() {
        let mut store = Store::default();
        let choice = |store: &Store, chosen: &str, next: &str, open: bool, turn: bool| {
            let next = crate::usage_reading::AccountToStart {
                id: next,
                room: None,
                open,
                last_resort: false,
            };
            choice_from_pool(store, "codex", chosen, next, turn)
        };
        store.register_account("codex");
        assert_eq!(
            choice(&store, "codex", "codex", false, true),
            AccountChoice::Only
        );
        store.accounts.push(Account {
            id: "codex-2".into(),
            ..store.accounts[0].clone()
        });
        for (chosen, next, open, turn, said) in [
            ("codex", "codex", true, false, AccountChoice::First),
            ("codex-2", "codex-2", true, false, AccountChoice::Room),
            ("codex-2", "codex-2", true, true, AccountChoice::Turn),
            ("codex-2", "codex-2", false, true, AccountChoice::MostLeft),
            ("codex", "codex-2", true, true, AccountChoice::NextUsable),
        ] {
            assert_eq!(choice(&store, chosen, next, open, turn), said);
        }
    }

    #[test]
    fn explicit_homes_win_before_a_pool_is_read() {
        for (agent, key) in [
            (AgentId::ClaudeCode, "CLAUDE_CONFIG_DIR"),
            (AgentId::Codex, "CODEX_HOME"),
        ] {
            let mut config = gwt_agent::AgentLaunchBuilder::new(agent)
                .env(key, "configured-home")
                .build();
            config.execution_account_id = Some("otherwise-missing-account".into());
            let mut reports = Vec::new();
            let selected =
                pool_account_for_launch(&mut config, None, None, Path::new("."), |message| {
                    reports.push(message)
                })
                .unwrap();
            assert!(selected.is_none());
            assert_eq!(config.env_vars[key], "configured-home");
            assert_eq!(reports.len(), 1);
        }
    }
}
