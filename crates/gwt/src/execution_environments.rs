//! Machine-wide execution environments (Issue #7741, SPEC #7007 items 77-82).
//!
//! An execution environment is a definition: an account, the tool agents
//! reach it through, and the runtime options a session starts with. Several
//! agents may use one environment at the same time; nothing is reserved.
//!
//! Which environments a project may use, and in what priority order, is
//! saved with that project's Issues settings
//! ([`crate::scheduler::ProjectExecutionEnvironment`]). Agent priorities
//! are machine-wide and are saved with the definitions they reference.

pub mod api_key_accounts;
pub mod companies;
pub mod model_servers;

use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::launch_wizard::model_ranks::{model_for, RankedModel};

const SCHEMA_VERSION: u32 = 1;
const ADOPTABLE_TOOLS: [&str; 5] = ["claude", "codex", "grok", "gh", "agy"];

/// Runtime options a session starts with.
///
/// An environment no longer takes a model, Skip permissions or Fast mode
/// (Issue #4777, agent-registry FR-042 and FR-043). A saved model still
/// replaces the agent's own; a saved Fast mode reaches only an agent with no
/// speed of its own. Each can only be cleared.
///
/// An unset option (`None`, a `false` switch) leaves the launch
/// candidate's own value in place, so creating an environment never changes
/// an existing launch.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default)]
    pub skip_permissions: bool,
    #[serde(default)]
    pub fast_mode: bool,
    /// Where the agents Issues starts run. The agent's own Runtime wins.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_target: Option<gwt_agent::LaunchRuntimeTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows_shell: Option<gwt_agent::WindowsShellKind>,
}

/// An account in its tool's pool. Store order defines launch priority.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub id: String,
    /// Command id of the tool this account signs in to (`claude`, `codex`).
    pub tool: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_home: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added_at: Option<gwt_core::timestamp::UtcTimestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<AccountOrigin>,
    /// The login reported by Copilot itself. This is public account metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sign_in_identity: Option<String>,
    /// The last characters of the API key the person added this account with
    /// ([`api_key_accounts`]). `None` for an account with a sign-in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_end: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added_on_phone: Option<AddedOnPhone>,
}

/// From which paired phone an account was added, by the name the phone had
/// then (mobile-remote-access FR-073).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddedOnPhone {
    pub phone: String,
    pub at: gwt_core::timestamp::UtcTimestamp,
}

impl AddedOnPhone {
    pub fn now(phone: &str) -> Self {
        Self {
            phone: phone.to_owned(),
            at: gwt_core::timestamp::UtcTimestamp::now(),
        }
    }
}

impl Account {
    /// Whether the person added it with an API key instead of a sign-in.
    pub fn uses_api_key(&self) -> bool {
        self.api_key_end.is_some()
    }

    /// Whether the person named it, instead of gwt: the tool's name, with a
    /// number from the second account on.
    pub fn has_given_name(&self) -> bool {
        if let Some(end) = &self.api_key_end {
            return api_key_accounts::default_name(&self.tool, end) != self.name;
        }
        let tool = tool_name(&self.tool);
        self.name
            .strip_prefix(tool.as_str())
            .is_none_or(|rest| !rest.trim_start().bytes().all(|byte| byte.is_ascii_digit()))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountOrigin {
    Adopted,
    Added,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionEnvironment {
    pub id: String,
    pub name: String,
    pub account_id: String,
    /// Command id of the tool sessions are started with.
    pub via_tool: String,
    #[serde(default)]
    pub runtime: RuntimeOptions,
}

/// How an environment came to exist, which decides what can be done to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnvironmentKind {
    /// The account's own tool. Created with the account, deleted with it.
    Set,
    /// The account reached through a tool that reads its own settings file.
    Via,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentEnvironmentPriority {
    pub environment_ids: Vec<String>,
    /// Explicit consent follows the environment when the member's list is reordered.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub downgrade_environment_ids: Vec<String>,
    pub reverted_to_project: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Store {
    #[serde(default = "schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub accounts: Vec<Account>,
    #[serde(default)]
    pub environments: Vec<ExecutionEnvironment>,
    /// Issue #7732 (SPEC #7007 item 194): the Project Manager's own list of
    /// environment ids, in priority order. Empty while it was never saved.
    /// It is the machine's one order (Issue #9052, the
    /// runtime-environment-model specification, FR-013): agents fall back on
    /// it too, and a project only says which environments it uses.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pm_environment_ids: Vec<String>,
    /// Every account in the order of use, the user's model servers among them.
    /// Empty until the user moves one: until then the order is made from the
    /// Project Manager's list and the order of the accounts, which are kept.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    account_order: Vec<String>,
    /// Accounts the user turned off on this computer. No project and no
    /// Project Manager starts on one.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub accounts_off: BTreeSet<String>,
    /// Sign-ins the user said gwt may use although each use is billed
    /// (tools-and-accounts FR-008). An API key added in gwt needs no entry:
    /// adding it was that word.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    paid_use_allowed: BTreeSet<String>,
    /// Accounts without a plan that the person added or turned on since work
    /// that is already running may go on with one at a limit (tools-and-accounts
    /// FR-053). An update alone moves no running work to a key.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    running_work_may_take: BTreeSet<String>,
    /// A plan was deleted or turned off while such a sign-in stood behind it.
    /// It does not become the chosen one by being what is left.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    paid_use_asks: bool,
    /// Accounts whose first sign-in is not finished yet. Only these are no plan
    /// to wait for: one a person signed out of still is, and so is one from
    /// before this was kept.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    never_signed_in: BTreeSet<String>,
    /// Accounts gwt saw signed in on a plan. One that is billed by use now is
    /// not chosen by the place it had as a plan.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    was_a_plan: BTreeSet<String>,
    /// What the person said to Claude Code's notice about running without
    /// asking, for each account (agent-management FR-261).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) bypass_answers: BTreeMap<String, crate::bypass_notice::BypassAnswered>,
    /// [`Store::accounts_that_wait_for_paid_use`] of the whole computer, kept
    /// while a project's part of it is taken: leaving a plan out in a project
    /// does not choose what is billed by use.
    #[serde(skip)]
    waiting: Option<BTreeSet<String>>,
    /// [`Store::accounts_with_an_open_notice`], kept for the same time. Empty
    /// for work that a person starts: they are there to answer the tool.
    #[serde(skip)]
    open_notices: Option<BTreeSet<String>>,
    /// The user allowed a speed that is paid on top of the plan (Issue #9052,
    /// launch-resolver FR-023). Nothing else ever turns it on.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub paid_speed_allowed: bool,
    /// The one speed of the Project Manager and of all work here (work-slots
    /// FR-016). Unset where nobody ever chose one: the environments then keep
    /// what was saved with them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<crate::agent_names::TraitSpeed>,
    /// Whether this computer still has to say, once, that agents are no longer
    /// registered (work-slots FR-025). Unset until gwt has looked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registration_notice: Option<bool>,
    /// Kept for the user, never read by a launch: an agent has no tools of
    /// its own.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agent_priorities: BTreeMap<String, AgentEnvironmentPriority>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    deleted_environment_ids: BTreeSet<String>,
}

/// What every such reason says.
pub const WAITS_FOR_A_YES: &str = "so gwt does not start it by itself";

/// Why nothing starts by itself on a tool whose sign-in waits for a yes.
pub(crate) fn waits_for_a_yes_reason(tool: &str) -> String {
    if let Some(reason) = crate::bypass_notice::reason(tool) {
        return reason;
    }
    let why = if keeps_one_account(tool) {
        "was signed in outside gwt"
    } else {
        "is billed for each use"
    };
    format!(
        "{} {why}, {WAITS_FOR_A_YES}. To allow that, turn its account on in Settings, under Accounts",
        tool_name(tool)
    )
}

/// Who pays for the work that gwt starts by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WorkIsPaid {
    Plan,
    /// A plan, and accounts billed by use that the person turned on.
    PlanAndUse,
    Use,
    /// Each use is billed, and the person never said that gwt may do that.
    UseUnasked,
}

/// Whether gwt gives this tool work without a person who starts it.
pub(crate) fn takes_work(tool: &str) -> bool {
    gwt_agent::model_connection::OtherCompany::from_tool(tool).is_some()
        || gwt_agent::resolve_agent_id(tool).is_some_and(|tool| {
            tool.supports_monitor_initial_prompt() && tool.retired_notice().is_none()
        })
}

/// A sign-in that is billed by use without the person having added it to gwt
/// as an API key.
fn paid_by_use(account: &Account) -> bool {
    !account.uses_api_key() && crate::account_homes::is_billed_by_api_key(account)
}

/// The Google account that somebody signed in to in Antigravity CLI itself.
/// Earlier releases of gwt gave it no work, and an update alone changes nothing
/// about that (tools-and-accounts FR-051).
fn found_outside_gwt(account: &Account) -> bool {
    keeps_one_account(&account.tool) && account.origin != Some(AccountOrigin::Added)
}

/// Where the accounts cannot be read: whether the sign-in of the tool itself
/// is billed by use.
pub(crate) fn own_sign_in_is_paid_by_use(tool: &str) -> bool {
    let mut store = Store::default();
    store.register_account(tool);
    store.learn_how_it_is_billed(tool);
    store.accounts.iter().any(paid_by_use)
}

fn schema_version() -> u32 {
    SCHEMA_VERSION
}

impl Default for Store {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            accounts: Vec::new(),
            environments: Vec::new(),
            pm_environment_ids: Vec::new(),
            account_order: Vec::new(),
            accounts_off: BTreeSet::new(),
            paid_use_allowed: BTreeSet::new(),
            running_work_may_take: BTreeSet::new(),
            paid_use_asks: false,
            never_signed_in: BTreeSet::new(),
            was_a_plan: BTreeSet::new(),
            bypass_answers: BTreeMap::new(),
            open_notices: None,
            waiting: None,
            paid_speed_allowed: false,
            speed: None,
            registration_notice: None,
            agent_priorities: BTreeMap::new(),
            deleted_environment_ids: BTreeSet::new(),
        }
    }
}

/// Why an operation was refused. The text is shown next to the disabled
/// control (item 80), so it says what the user can do instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal(pub String);

impl std::fmt::Display for Refusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl From<Refusal> for io::Error {
    fn from(refusal: Refusal) -> Self {
        io::Error::new(io::ErrorKind::InvalidInput, refusal.0)
    }
}

fn tool_command(raw: &str) -> Option<String> {
    gwt_agent::resolve_agent_id(raw).map(|agent| agent.command().to_ascii_lowercase())
}

/// What the person calls `tool`, also where it is another company's key.
pub(crate) fn tool_name(tool: &str) -> String {
    if let Some(company) = gwt_agent::model_connection::OtherCompany::from_tool(tool) {
        return company.full_name();
    }
    gwt_agent::resolve_agent_id(tool).map_or_else(
        || tool.to_string(),
        |agent| agent.display_name().to_string(),
    )
}

/// Tools that take their provider and model from their own settings file
/// (item 81). gwt shows those values and never writes them.
pub fn reads_own_settings(tool: &str) -> bool {
    matches!(
        gwt_agent::resolve_agent_id(tool),
        Some(
            gwt_agent::AgentId::Hermes
                | gwt_agent::AgentId::OpenClaw
                | gwt_agent::AgentId::OpenCode
        )
    )
}

/// Whether `tool` is one gwt no longer works with. What was saved for it stays
/// in the file, but nothing shows it or starts on it.
pub fn is_retired(tool: &str) -> bool {
    gwt_agent::resolve_agent_id(tool).is_some_and(|tool| tool.retired_notice().is_some())
}

/// Tools whose sign-in is their own account (Claude Code, Codex, ...).
pub fn carries_own_account(tool: &str) -> bool {
    matches!(
        gwt_agent::resolve_agent_id(tool),
        Some(
            gwt_agent::AgentId::ClaudeCode
                | gwt_agent::AgentId::Codex
                | gwt_agent::AgentId::GrokBuild
                | gwt_agent::AgentId::Antigravity
                | gwt_agent::AgentId::Copilot
                | gwt_agent::AgentId::MuseCode
                | gwt_agent::AgentId::QwenCode
                | gwt_agent::AgentId::ZCode
        )
    )
}

/// Tools that gwt signs in, but that keep one account at a time
/// (tools-and-accounts FR-048).
pub fn keeps_one_account(tool: &str) -> bool {
    gwt_agent::resolve_agent_id(tool) == Some(gwt_agent::AgentId::Antigravity)
}

/// The service an account of `tool` signs in to, as people know it.
pub fn service_name(tool: &str) -> Option<&'static str> {
    Some(match gwt_agent::resolve_agent_id(tool)? {
        gwt_agent::AgentId::ClaudeCode => "Claude",
        gwt_agent::AgentId::Codex => "ChatGPT",
        gwt_agent::AgentId::GrokBuild => "xAI",
        gwt_agent::AgentId::Antigravity => "Google",
        gwt_agent::AgentId::Copilot => "GitHub Copilot",
        _ => return None,
    })
}

/// Why the plan behind an account of `tool` may not be used through
/// `via_tool`, going by what its provider says in public. An environment
/// saved before this rule stays; only a new pair is refused.
pub fn plan_refusal(tool: &str, via_tool: &str) -> Option<Refusal> {
    use gwt_agent::AgentId::{Codex, Copilot, OpenCode};
    let account = gwt_agent::resolve_agent_id(tool)?;
    let via = gwt_agent::resolve_agent_id(via_tool)?;
    match account {
        Codex => None,
        Copilot if via == OpenCode => None,
        gwt_agent::AgentId::ClaudeCode => Some(Refusal(
            "Anthropic allows a Claude plan only in its own apps.".into(),
        )),
        _ => Some(Refusal(format!(
            "{} has not said that this plan can be used in {}.",
            service_name(tool).unwrap_or("The provider"),
            via.display_name()
        ))),
    }
}

impl Store {
    pub fn account(&self, id: &str) -> Option<&Account> {
        self.accounts.iter().find(|account| account.id == id)
    }

    pub fn environment(&self, id: &str) -> Option<&ExecutionEnvironment> {
        self.environments
            .iter()
            .find(|environment| environment.id == id)
    }

    /// Rename the account. The environment of its own tool carries the same
    /// name while this is the tool's only account.
    pub fn rename_account(&mut self, account_id: &str, name: &str) -> Result<(), Refusal> {
        let name = name.trim();
        if name.is_empty() {
            return Err(Refusal("Enter a name.".into()));
        }
        let account = self
            .accounts
            .iter_mut()
            .find(|account| account.id == account_id)
            .ok_or_else(|| Refusal("This sign-in is no longer registered.".into()))?;
        account.name = name.to_string();
        let tool = account.tool.clone();
        let only = self.accounts.iter().filter(|a| a.tool == tool).count() == 1;
        for environment in &mut self.environments {
            if only && environment.account_id == account_id && environment.via_tool == tool {
                environment.name = name.to_string();
            }
        }
        Ok(())
    }

    pub(crate) fn environment_was_deleted(&self, id: &str) -> bool {
        self.deleted_environment_ids.contains(id) && self.environment(id).is_none()
    }

    pub fn kind(&self, environment: &ExecutionEnvironment) -> EnvironmentKind {
        match self.account(&environment.account_id) {
            Some(account) if account.tool == environment.via_tool => EnvironmentKind::Set,
            _ => EnvironmentKind::Via,
        }
    }

    /// The environment a launch candidate for `tool` runs on.
    pub fn environment_for_tool(&self, tool: &str) -> Option<&ExecutionEnvironment> {
        let tool = tool_command(tool)?;
        self.environments
            .iter()
            .find(|environment| environment.via_tool == tool)
    }

    /// Register the account of a tool that carries its own sign-in. The
    /// account's own environment is created with it (item 78). Registering a
    /// known tool again changes nothing.
    pub fn register_account(&mut self, tool: &str) -> Option<&Account> {
        let tool =
            tool_command(tool).filter(|tool| carries_own_account(tool) && !is_retired(tool))?;
        if !self.accounts.iter().any(|account| account.tool == tool) {
            self.insert_default_account(&tool);
        }
        self.accounts.iter().find(|account| account.tool == tool)
    }

    pub fn pool_add_refusal(tool: &str) -> Option<Refusal> {
        crate::account_homes::pool_login_tool_refusal(tool).map(|reason| Refusal(reason.into()))
    }

    /// Enroll an isolated account without changing the current pool priority.
    /// The caller holds the store lock so concurrent enrollments get distinct IDs.
    pub fn add_pool_account(&mut self, tool: &str) -> io::Result<Account> {
        if let Some(refusal) = Self::pool_add_refusal(tool) {
            return Err(refusal.into());
        }
        let tool = tool_command(tool).expect("supported pool tool");
        if keeps_one_account(&tool) {
            return self.add_only_account(&tool).cloned().map_err(Into::into);
        }
        let mut number = 2u64;
        let id = loop {
            let id = format!("{tool}-{number}");
            if self.account(&id).is_none()
                && !crate::account_homes::managed_home_exists(&tool, &id)?
            {
                break id;
            }
            number = number
                .checked_add(1)
                .ok_or_else(|| io::Error::other("Account IDs exhausted"))?;
        };
        let home = crate::account_homes::prepare(&tool, &id)?;
        let home = home.into_os_string().into_string().map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "Account path is not valid Unicode",
            )
        })?;
        let account = Account {
            id,
            name: format!("{} {number}", tool_name(&tool)),
            tool,
            credential_home: Some(home),
            added_at: Some(gwt_core::timestamp::UtcTimestamp::now()),
            origin: Some(AccountOrigin::Added),
            sign_in_identity: None,
            api_key_end: None,
            added_on_phone: None,
        };
        if self.environment_for_tool(&account.tool).is_none() {
            self.environments.push(ExecutionEnvironment {
                id: account.tool.clone(),
                name: tool_name(&account.tool),
                account_id: account.id.clone(),
                via_tool: account.tool.clone(),
                runtime: RuntimeOptions::default(),
            });
        }
        let slot = self.slot_of_a_new_sign_in(&account.tool);
        self.accounts.insert(slot, account.clone());
        self.add_to_order(&account.id);
        self.never_signed_in.insert(account.id.clone());
        Ok(account)
    }

    /// Register the one account of a tool that keeps no second one.
    fn add_only_account(&mut self, tool: &str) -> Result<&Account, Refusal> {
        if let Some(refusal) = self.only_account_refusal(tool) {
            return Err(refusal);
        }
        let own = |account: &Account| account.tool == tool && account.credential_home.is_none();
        let account = match self.accounts.iter().position(own) {
            Some(index) => &mut self.accounts[index],
            None => self.insert_default_account(tool),
        };
        account.origin = Some(AccountOrigin::Added);
        account
            .added_at
            .get_or_insert_with(gwt_core::timestamp::UtcTimestamp::now);
        Ok(account)
    }

    /// Why no account of `tool` can be added next to the one that is here.
    pub fn only_account_refusal(&self, tool: &str) -> Option<Refusal> {
        let signed_in = |account: &&Account| {
            account.tool == tool && crate::account_homes::pool_sign_in(account).is_some()
        };
        let here = self.accounts.iter().find(signed_in)?;
        keeps_one_account(tool).then(|| {
            Refusal(format!(
                "{} keeps one account at a time. Open {} in the list to sign in with another.",
                tool_name(tool),
                service_name(tool).unwrap_or(&here.name),
            ))
        })
    }

    /// Where a new sign-in of `tool` goes. Until the person ordered the
    /// accounts, the list and the Project Manager have the API keys last, and
    /// so has new work, which goes by the order here. Afterwards it comes last.
    fn slot_of_a_new_sign_in(&self, tool: &str) -> usize {
        if !self.account_order.is_empty() {
            return self.accounts.len();
        }
        let keys_at_the_end = self
            .accounts
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, account)| account.tool == tool)
            .take_while(|(_, account)| account.uses_api_key());
        keys_at_the_end
            .last()
            .map_or(self.accounts.len(), |(index, _)| index)
    }

    /// A new API key goes after the ones that are there.
    fn use_last(&mut self, account_id: &str) {
        if let Some(index) = self.accounts.iter().position(|a| a.id == account_id) {
            let account = self.accounts.remove(index);
            self.accounts.push(account);
        }
    }

    /// A new account comes last in the order across the tools, as the person
    /// sees it in the list.
    fn add_to_order(&mut self, account_id: &str) {
        if !self.account_order.is_empty() {
            self.account_order.push(account_id.to_owned());
        }
    }

    fn pool_account_index(&self, account_id: &str) -> Result<usize, Refusal> {
        let index = self
            .accounts
            .iter()
            .position(|account| account.id == account_id)
            .ok_or_else(|| Refusal("This account is no longer registered.".into()))?;
        let tool = &self.accounts[index].tool;
        if crate::account_homes::home_env_key(tool).is_none() && !keeps_one_account(tool) {
            return Err(Refusal("This provider allows only one account.".into()));
        }
        Ok(index)
    }

    pub fn move_pool_account(
        &mut self,
        account_id: &str,
        toward_front: bool,
    ) -> Result<(), Refusal> {
        let index = self.pool_account_index(account_id)?;
        let tool = &self.accounts[index].tool;
        let neighbor = if toward_front {
            self.accounts[..index]
                .iter()
                .rposition(|account| &account.tool == tool)
        } else {
            self.accounts[index + 1..]
                .iter()
                .position(|account| &account.tool == tool)
                .map(|offset| index + 1 + offset)
        };
        if let Some(neighbor) = neighbor {
            self.accounts.swap(index, neighbor);
            self.reorder_within_tools();
        }
        Ok(())
    }

    pub fn use_pool_account(&mut self, account_id: &str) -> Result<(), Refusal> {
        let mut index = self.pool_account_index(account_id)?;
        if crate::account_homes::pool_sign_in(&self.accounts[index]).is_none() {
            return Err(Refusal("Sign in to this account before using it.".into()));
        }
        while let Some(previous) = self.accounts[..index]
            .iter()
            .rposition(|account| account.tool == self.accounts[index].tool)
        {
            self.accounts.swap(index, previous);
            index = previous;
        }
        self.reorder_within_tools();
        self.chose_first(Some(account_id));
        Ok(())
    }

    /// Every account in the order of use, with the model servers `servers`.
    /// One that was added since the order was saved comes last.
    pub fn account_order(&self, servers: &[String]) -> Vec<String> {
        let mut known: Vec<&String> = self.accounts.iter().map(|account| &account.id).collect();
        known.extend(servers);
        let mut order: Vec<&String> = self.account_order.iter().collect();
        if order.is_empty() {
            for environment in self.pm_list().1 {
                order.extend(
                    self.accounts
                        .iter()
                        .filter(|account| self.runs_in(account, environment))
                        .map(|account| &account.id),
                );
            }
            order.sort_by_key(|id| self.account(id).map(|account| self.billed_last(account)));
        }
        order.extend(&known);
        let mut seen = BTreeSet::new();
        order
            .into_iter()
            .filter(|id| known.contains(id) && seen.insert(*id))
            .cloned()
            .collect()
    }

    /// Before the person ordered the accounts, what is billed comes last.
    fn billed_last(&self, account: &Account) -> (bool, bool) {
        let chosen = !self.pm_environment_ids.is_empty();
        (!chosen && paid_by_use(account), account.uses_api_key())
    }

    /// The accounts of `tool` in the order the list shows them in.
    pub(crate) fn accounts_in_order(&self, tool: &str) -> Vec<&Account> {
        let of_tool = self.accounts.iter().filter(|account| account.tool == tool);
        let mut accounts: Vec<&Account> = of_tool.collect();
        if self.account_order.is_empty() {
            accounts.sort_by_cached_key(|account| self.billed_last(account));
        }
        accounts
    }

    /// Save the order of use. It names every account, so one that was added or
    /// deleted elsewhere meanwhile is not lost unseen.
    pub fn set_account_order(
        &mut self,
        account_ids: &[String],
        servers: &[String],
    ) -> Result<(), Refusal> {
        let sorted = |mut ids: Vec<String>| {
            ids.sort();
            ids
        };
        // The person does not see the ones of a retired tool.
        let mut account_ids = account_ids.to_vec();
        let kept = self.accounts_of_retired_tools();
        let kept = kept.filter(|id| !account_ids.contains(id));
        let kept: Vec<String> = kept.cloned().collect();
        account_ids.extend(kept);
        if sorted(account_ids.clone()) != sorted(self.account_order(servers)) {
            return Err(Refusal(
                "The accounts changed meanwhile. Look at the list again, then move the account."
                    .into(),
            ));
        }
        self.account_order = account_ids.clone();
        self.sort_accounts();
        let first = account_ids.iter().find(|id| self.account(id).is_some());
        self.chose_first(first.map(String::as_str));
        Ok(())
    }

    /// Use an account on this computer, or stop using it. It stays signed in,
    /// and what runs on it goes on. Turning the last one off is refused:
    /// nothing could start any more.
    pub fn set_account_used(
        &mut self,
        account_id: &str,
        on: bool,
        servers: &[String],
    ) -> Result<(), Refusal> {
        let is_server = servers.iter().any(|id| id == account_id);
        if self.account(account_id).is_none() && !is_server {
            return Err(Refusal("This account is no longer registered.".into()));
        }
        if on {
            self.accounts_off.remove(account_id);
            self.let_running_work_take(account_id);
            let asks = |account: &Account| paid_by_use(account) || found_outside_gwt(account);
            if self.account(account_id).is_some_and(asks) {
                self.paid_use_allowed.insert(account_id.to_owned());
            }
            return Ok(());
        }
        // Work starts on a model server, or on a sign-in that is billed by
        // use, only where the user says so.
        let waiting = self.accounts_that_wait_for_paid_use();
        let another = self.accounts.iter().any(|other| {
            other.id != account_id
                && !is_retired(&other.tool)
                && !self.accounts_off.contains(&other.id)
                && !waiting.contains(&other.id)
        });
        if !is_server && !another {
            return Err(Refusal(
                "Keep at least one account on. Nothing could start without it.".into(),
            ));
        }
        self.keep_paid_use_as_it_is();
        self.accounts_off.insert(account_id.to_owned());
        self.paid_use_allowed.remove(account_id);
        self.running_work_may_take.remove(account_id);
        Ok(())
    }

    /// Accounts of tools gwt no longer works with: kept in the file, and shown
    /// nowhere (tools-and-accounts FR-055).
    pub fn accounts_of_retired_tools(&self) -> impl Iterator<Item = &String> {
        let retired = |account: &&Account| is_retired(&account.tool);
        self.accounts
            .iter()
            .filter(retired)
            .map(|account| &account.id)
    }

    /// The sign-ins that gwt found on a key or a cloud provider, each with the
    /// end of its key where that can be read.
    pub fn accounts_found_on_a_key(&self) -> BTreeMap<String, String> {
        let found = self.accounts.iter().filter(|account| paid_by_use(account));
        found
            .map(|account| {
                let end = crate::account_homes::found_key_end(account);
                (account.id.clone(), end.unwrap_or_default())
            })
            .collect()
    }

    /// The person added this account or turned it on, so running work goes on
    /// with it at a limit like with any other.
    pub(crate) fn let_running_work_take(&mut self, account_id: &str) {
        self.running_work_may_take.insert(account_id.to_owned());
    }

    /// Whether work that a limit stopped stays away from this account: it has
    /// no plan, and it was turned on before running work went on with such.
    pub(crate) fn running_work_stays_away(&self, account: &Account) -> bool {
        !self.running_work_may_take.contains(&account.id)
            && crate::account_homes::is_billed_by_api_key(account)
    }

    /// Whether new work takes this account only where nothing else has room: a
    /// key that was in use before gwt drew the tool of each work. The update
    /// alone must not send more to it (tools-and-accounts FR-053).
    pub(crate) fn is_last_resort(&self, account_id: &str) -> bool {
        self.account(account_id)
            .is_some_and(|account| self.running_work_stays_away(account))
    }

    /// Whether `tool` has nothing but such keys to start with.
    pub(crate) fn has_only_last_resorts(&self, tool: &str) -> bool {
        let usable = self.accounts_without_extra_charge(tool);
        !usable.is_empty() && usable.into_iter().all(|id| self.is_last_resort(id))
    }

    /// Those that are used, but not by running work.
    pub fn accounts_only_new_work_takes(&self) -> BTreeSet<String> {
        let off = self.accounts_not_used();
        let only = self
            .accounts
            .iter()
            .filter(|account| !off.contains(&account.id) && self.running_work_stays_away(account));
        only.map(|account| account.id.clone()).collect()
    }

    /// The accounts that nobody signed in to from gwt, where that matters.
    pub fn accounts_found_outside(&self) -> BTreeSet<String> {
        let found = self
            .accounts
            .iter()
            .filter(|account| found_outside_gwt(account));
        found.map(|account| account.id.clone()).collect()
    }

    /// Before an account goes: what may be billed now goes on, and nothing
    /// else becomes the first in the order without a word of the person.
    fn keep_paid_use_as_it_is(&mut self) {
        let waiting = self.accounts_that_wait_for_paid_use();
        if waiting.is_empty() {
            return;
        }
        let first = self.accounts.iter().filter(|account| {
            paid_by_use(account) && !waiting.contains(&account.id) && !self.paid_use_asks
        });
        let first: Vec<String> = first.map(|account| account.id.clone()).collect();
        self.paid_use_allowed.extend(first);
        self.paid_use_asks = true;
    }

    /// The person put this account before the others.
    fn chose_first(&mut self, account_id: Option<&str>) {
        let paid =
            account_id.and_then(|id| self.account(id).filter(|account| paid_by_use(account)));
        if let Some(id) = paid.map(|account| account.id.clone()) {
            self.paid_use_allowed.insert(id);
        }
    }

    /// Who pays for the work that starts by itself here, or `None` where no
    /// account is known to be signed in. A sign-in that is billed by use counts
    /// as asked only after a word of the person, also where it is the only one.
    /// It can ask the tools about their sign-ins.
    pub(crate) fn how_work_is_paid(&self) -> Option<WorkIsPaid> {
        let (mut plan, mut asked, mut unasked) = (false, false, false);
        for account in &self.accounts {
            // An account pays for nothing where no tool in use here starts
            // work on it.
            let mut places = self.environments.iter();
            let works = |place: &ExecutionEnvironment| {
                takes_work(&place.via_tool) && self.runs_in(account, place)
            };
            if !takes_work(&account.tool) || !places.any(works) {
                continue;
            }
            crate::account_homes::learn_how_it_is_billed(account);
            // First: a key in the environment is no sign-in the tool tells of.
            if crate::account_homes::is_billed_by_api_key(account) {
                if !paid_by_use(account) || self.paid_use_is_allowed(&account.id) {
                    asked = true;
                } else {
                    unasked = true;
                }
            } else if crate::account_homes::pool_sign_in(account).is_some()
                && (!found_outside_gwt(account) || self.paid_use_is_allowed(&account.id))
            {
                plan = true;
            }
        }
        match (plan, asked) {
            (true, true) => Some(WorkIsPaid::PlanAndUse),
            (true, false) => Some(WorkIsPaid::Plan),
            (false, true) => Some(WorkIsPaid::Use),
            (false, false) => unasked.then_some(WorkIsPaid::UseUnasked),
        }
    }

    fn paid_use_is_allowed(&self, account_id: &str) -> bool {
        self.paid_use_allowed.contains(account_id)
    }

    /// The sign-ins here that nothing starts on by itself: each use is billed
    /// and nobody chose them (tools-and-accounts FR-008). The one the person
    /// put first, or that is the only kind there ever was, is chosen. What
    /// gwt only found (FR-051) is chosen by turning it on alone.
    pub fn accounts_that_wait_for_paid_use(&self) -> BTreeSet<String> {
        if let Some(waiting) = &self.waiting {
            return waiting.clone();
        }
        let found = self
            .accounts
            .iter()
            .filter(|account| found_outside_gwt(account) && !self.paid_use_is_allowed(&account.id));
        let found: BTreeSet<String> = found.map(|account| account.id.clone()).collect();
        let paid: Vec<&String> = self
            .accounts
            .iter()
            .filter(|account| paid_by_use(account) && !self.paid_use_is_allowed(&account.id))
            .map(|account| &account.id)
            .collect();
        if paid.is_empty() {
            return found;
        }
        let order = self.account_order(&[]);
        let first = order
            .iter()
            .find(|id| {
                // Nothing starts by itself on the others, so they are no plan
                // to wait for.
                self.account(id).is_some_and(|account| {
                    !found.contains(&account.id)
                        && (takes_work(&account.tool)
                            || crate::pm_registry::pm_agent_is_supported(&account.tool))
                        && !self.was_never_signed_in(account)
                })
            })
            .filter(|_| !self.paid_use_asks);
        paid.into_iter()
            .filter(|id| Some(*id) != first || self.was_a_plan.contains(*id))
            .cloned()
            .chain(found.iter().cloned())
            .collect()
    }

    /// An account that is no plan work could wait for: its sign-in was never
    /// finished. The tool's own account is adopted once it is signed in.
    fn was_never_signed_in(&self, account: &Account) -> bool {
        let unseen = match account.credential_home {
            Some(_) => self.never_signed_in.contains(&account.id),
            None => account.origin.is_none(),
        };
        unseen
            && !self.was_a_plan.contains(&account.id)
            && !paid_by_use(account)
            && crate::account_homes::files_show_no_sign_in(account)
    }

    /// The tool's own account as it is once gwt saw it signed in.
    #[cfg(test)]
    pub(crate) fn was_signed_in(&mut self, tool: &str) {
        self.register_account(tool);
        let mut accounts = self.accounts.iter_mut();
        let own =
            accounts.find(|account| account.tool == tool && account.credential_home.is_none());
        own.expect("the tool's own account").origin = Some(AccountOrigin::Adopted);
    }

    /// Keep who finished their first sign-in, and on what, before they can
    /// sign out again or change it. Reads files only.
    fn note_sign_ins(&mut self) {
        let plans = self.accounts.iter().filter(|account| {
            matches!(account.tool.as_str(), "claude" | "codex" | "grok")
                && !account.uses_api_key()
                && !self.was_a_plan.contains(&account.id)
                && !crate::account_homes::files_show_no_sign_in(account)
                && !paid_by_use(account)
        });
        let plans: Vec<String> = plans.map(|account| account.id.clone()).collect();
        self.was_a_plan.extend(plans);
        let mut waiting = std::mem::take(&mut self.never_signed_in);
        waiting.retain(|id| {
            self.account(id)
                .is_some_and(crate::account_homes::files_show_no_sign_in)
        });
        self.never_signed_in = waiting;
    }

    /// The account whose plan the first sign-in of a new one turned out to be.
    /// Both would use up the same limits, so the new one adds nothing. Another
    /// workspace of the same person is a plan of its own.
    pub fn already_added(&self, account_id: &str) -> Option<&Account> {
        let new = self
            .account(account_id)
            .filter(|new| self.never_signed_in.contains(&new.id))?;
        let owner = crate::account_homes::sign_in_owner(new)?;
        self.accounts.iter().find(|account| {
            account.id != new.id
                && account.tool == new.tool
                && crate::account_homes::sign_in_owner(account).as_ref() == Some(&owner)
                && crate::account_homes::pool_sign_in(account).is_some()
        })
    }

    /// What the user turned off, and what waits for that yes.
    pub fn accounts_not_used(&self) -> BTreeSet<String> {
        let mut off = self.accounts_off.clone();
        off.extend(
            self.clone()
                .without_accounts_off()
                .accounts_that_wait_for_paid_use(),
        );
        off
    }

    /// The same store for work that a person starts by hand with `tool`: they
    /// chose it by that.
    pub(crate) fn with_tool_chosen_by_hand(&self, tool: &str) -> Self {
        let mut store = self.clone();
        let own = store.accounts.iter().filter(|account| account.tool == tool);
        let own: Vec<String> = own.map(|account| account.id.clone()).collect();
        let used = self.clone().without_accounts_off();
        if used.tool_waits_for_paid_use(tool) {
            store.paid_use_allowed.extend(own);
        }
        store.without_open_notices()
    }

    /// The accounts of Claude Code whose notice gwt still has to ask about
    /// (agent-management FR-261).
    pub(crate) fn accounts_with_an_open_notice(&self) -> BTreeSet<String> {
        if let Some(open) = &self.open_notices {
            let here = |id: &&String| self.account(id).is_some();
            return open.iter().filter(here).cloned().collect();
        }
        self.accounts
            .iter()
            .filter(|account| crate::bypass_notice::is_open_for(self, account))
            .map(|account| account.id.clone())
            .collect()
    }

    /// Every account that nothing starts on by itself before the person said
    /// yes: to what each use costs, or an answer to the notice.
    pub fn accounts_that_wait_for_a_yes(&self) -> BTreeSet<String> {
        let mut waiting = self.accounts_that_wait_for_paid_use();
        let open = self.accounts_with_an_open_notice();
        if !open.is_empty() {
            // One that is signed out is no way around the question.
            let signed_out = self.accounts.iter().filter(|account| {
                account.tool == "claude" && crate::account_homes::files_show_no_sign_in(account)
            });
            waiting.extend(signed_out.map(|account| account.id.clone()));
            waiting.extend(open);
        }
        waiting
    }

    /// The same store for what shows no notice, or shows it to a person.
    pub(crate) fn without_open_notices(mut self) -> Self {
        self.open_notices = Some(BTreeSet::new());
        self
    }

    /// Whether all that `tool` could sign in with here waits for a word of the
    /// person.
    pub(crate) fn tool_waits_for_a_yes(&self, tool: &str) -> bool {
        self.are_all_of(tool, &self.accounts_that_wait_for_a_yes())
    }

    /// The same for the yes to paid use alone, where no notice is shown.
    pub(crate) fn tool_waits_for_paid_use(&self, tool: &str) -> bool {
        self.are_all_of(tool, &self.accounts_that_wait_for_paid_use())
    }

    fn are_all_of(&self, tool: &str, waiting: &BTreeSet<String>) -> bool {
        !waiting.is_empty()
            && self
                .accounts
                .iter()
                .filter(|account| account.tool == tool)
                .all(|account| waiting.contains(&account.id))
            && self.accounts.iter().any(|account| account.tool == tool)
    }

    /// Whether every account of `tool` is turned off, so that it starts
    /// nothing, not even with the tool's own sign-in.
    pub(crate) fn tool_is_off(&self, tool: &str) -> bool {
        let mut pool = self
            .accounts
            .iter()
            .filter(|account| account.tool == tool)
            .peekable();
        pool.peek().is_some() && pool.all(|account| self.accounts_off.contains(&account.id))
    }

    /// Before what waits for a yes is looked at, where work is about to start.
    pub(crate) fn learn_how_it_is_billed(&self, tool: &str) {
        let of_tool = self.accounts.iter().filter(|account| account.tool == tool);
        of_tool.for_each(crate::account_homes::learn_how_it_is_billed);
    }

    /// Settle what waits for a yes before accounts are left out.
    fn with_what_waits(mut self) -> Self {
        if self.waiting.is_none() {
            let on = self.clone().take_accounts_off();
            self.waiting = Some(on.accounts_that_wait_for_paid_use());
        }
        if self.open_notices.is_none() {
            self.open_notices = Some(self.accounts_with_an_open_notice());
        }
        self
    }

    /// What starts something: nothing here is turned off.
    pub(crate) fn without_accounts_off(self) -> Self {
        self.with_what_waits().take_accounts_off()
    }

    fn take_accounts_off(mut self) -> Self {
        if self.accounts_off.is_empty() {
            return self;
        }
        let off_tools: Vec<String> = self
            .environments
            .iter()
            .map(|environment| environment.via_tool.clone())
            .filter(|tool| self.tool_is_off(tool))
            .collect();
        self.environments
            .retain(|environment| !off_tools.contains(&environment.via_tool));
        let off = std::mem::take(&mut self.accounts_off);
        self.accounts.retain(|account| !off.contains(&account.id));
        self
    }

    /// Whether a session of `environment` may sign in with `account`.
    pub(crate) fn runs_in(&self, account: &Account, environment: &ExecutionEnvironment) -> bool {
        account.tool == environment.via_tool || account.id == environment.account_id
    }

    /// The accounts of one tool are tried in the order they are kept in.
    fn sort_accounts(&mut self) {
        if self.account_order.is_empty() {
            return;
        }
        let order = &self.account_order;
        self.accounts.sort_by_key(|account| {
            let place = order.iter().position(|id| *id == account.id);
            place.unwrap_or(usize::MAX)
        });
    }

    /// Carry a new order of one tool's accounts over to the saved order: the
    /// tool keeps its places there.
    fn reorder_within_tools(&mut self) {
        let accounts = &self.accounts;
        let mut taken = BTreeSet::new();
        for place in &mut self.account_order {
            let Some(tool) = accounts.iter().find(|a| a.id == *place).map(|a| &a.tool) else {
                continue;
            };
            let next = accounts
                .iter()
                .find(|account| account.tool == *tool && !taken.contains(&account.id));
            if let Some(next) = next {
                taken.insert(next.id.clone());
                place.clone_from(&next.id);
            }
        }
    }

    /// Where the accounts of `tool`, or one of them, stand in the saved order.
    /// `None` while none was saved.
    pub(crate) fn place_in_order(&self, tool: &str, account_id: Option<&str>) -> Option<usize> {
        if self.account_order.is_empty() {
            return None;
        }
        let through = self
            .environment_for_tool(tool)
            .map(|environment| &environment.account_id);
        let place = self.accounts.iter().position(|account| match account_id {
            Some(id) => account.id == id,
            None => account.tool == tool || Some(&account.id) == through,
        });
        Some(place.unwrap_or(usize::MAX))
    }

    pub fn pool_delete_refusal(&self, account_id: &str) -> Option<Refusal> {
        match self.account(account_id) {
            None => Some(Refusal("This account is no longer registered.".into())),
            Some(account)
                if keeps_one_account(&account.tool)
                    && crate::account_homes::pool_sign_in(account).is_none() =>
            {
                None
            }
            Some(account) if account.credential_home.is_none() => Some(Refusal(
                "This is the tool's own sign-in. Sign out in the tool itself to remove it.".into(),
            )),
            Some(_) => None,
        }
    }

    fn insert_default_account(&mut self, tool: &str) -> &mut Account {
        let name = format!("{} 1", tool_name(tool));
        let account = Account {
            id: tool.to_owned(),
            tool: tool.to_owned(),
            name: name.clone(),
            credential_home: None,
            added_at: None,
            origin: None,
            sign_in_identity: None,
            api_key_end: None,
            added_on_phone: None,
        };
        let slot = self.slot_of_a_new_sign_in(tool);
        self.accounts.insert(slot, account);
        self.add_to_order(tool);
        if self.environment_for_tool(tool).is_none() {
            self.environments.push(ExecutionEnvironment {
                id: tool.to_owned(),
                name,
                account_id: tool.to_owned(),
                via_tool: tool.to_owned(),
                runtime: RuntimeOptions::default(),
            });
        }
        &mut self.accounts[slot]
    }

    fn adopt_defaults(&mut self, mut probe: impl FnMut(&str) -> Option<Option<String>>) {
        for tool in ADOPTABLE_TOOLS {
            let Some(identity) = probe(tool) else {
                continue;
            };
            let existing = self
                .accounts
                .iter()
                .position(|account| account.tool == tool && account.credential_home.is_none());
            let account = match existing {
                Some(index) => &mut self.accounts[index],
                None => self.insert_default_account(tool),
            };
            if account.origin.is_none() {
                account.origin = Some(AccountOrigin::Adopted);
                account.added_at = Some(gwt_core::timestamp::UtcTimestamp::now());
                account.sign_in_identity = identity;
            }
        }
    }

    /// Try the pool in priority order, starting with the recorded account on
    /// resume. If it is gone, the current pool order supplies the fallback.
    pub fn select_pool_account<T>(
        &self,
        tool: &str,
        preferred: Option<&str>,
        mut usable: impl FnMut(&Account) -> Option<T>,
    ) -> Option<(&Account, T)> {
        let pool = self.accounts_in_order(tool);
        let start = preferred
            .and_then(|id| pool.iter().position(|account| account.id == id))
            .unwrap_or(0);
        pool[start..]
            .iter()
            .chain(&pool[..start])
            .find_map(|&account| usable(account).map(|launch| (account, launch)))
    }

    /// The accounts of `tool` gwt may choose by itself, in their order. An API
    /// key the person added in gwt is one of them: adding it was the consent
    /// (runtime-environment-model FR-031). Another sign-in that is billed by
    /// use is among them only when the person chose it: running out of a plan
    /// is no permission to pay more.
    pub(crate) fn accounts_without_extra_charge(&self, tool: &str) -> Vec<&str> {
        let waiting = self.accounts_that_wait_for_a_yes();
        self.accounts_in_order(tool)
            .into_iter()
            .filter(|account| !waiting.contains(&account.id))
            .map(|account| account.id.as_str())
            .collect()
    }

    pub fn for_project(self, root: &Path) -> io::Result<Self> {
        let prefs = crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(root))?;
        Ok(self.with_accounts_of(&prefs))
    }

    pub(crate) fn with_accounts_of(self, prefs: &crate::SchedulerPrefs) -> Self {
        let mut used = self.with_what_waits();
        used.accounts
            .retain(|account| prefs.uses_sign_in(&account.id));
        used.without_accounts_off()
    }

    /// What a project uses of this computer: nothing starts on the rest.
    pub(crate) fn used_by(&self, prefs: &crate::SchedulerPrefs) -> Self {
        let mut used = self.clone().with_what_waits();
        used.accounts
            .retain(|account| prefs.uses_sign_in(&account.id));
        used.environments
            .retain(|environment| prefs.uses_environment(self, environment));
        used.without_accounts_off()
    }

    /// The accounts a project uses, in this computer's order, also ones that
    /// are turned off or signed out now (tools-and-accounts FR-031).
    pub fn accounts_of_project(&self, prefs: &crate::SchedulerPrefs) -> Vec<String> {
        let (_, list) = project_list(self, prefs);
        let all = prefs.uses_same_accounts();
        let used = |account: &Account| {
            prefs.uses_sign_in(&account.id)
                && !is_retired(&account.tool)
                && (all
                    || list.iter().any(|entry| {
                        self.environment(&entry.environment_id)
                            .is_some_and(|environment| self.runs_in(account, environment))
                    }))
        };
        let companies = companies::keys();
        account_order(self)
            .into_iter()
            .filter(|id| match self.account(id) {
                Some(account) if !companies.contains(id) => used(account),
                _ => companies.contains(id) && prefs.uses_sign_in(id),
            })
            .collect()
    }

    /// Whether `tool` has accounts here and the project uses none of them.
    /// It must not start on the tool's own sign-in then.
    pub(crate) fn project_leaves_out(&self, prefs: &crate::SchedulerPrefs, tool: &str) -> bool {
        let mut accounts = self
            .accounts
            .iter()
            .filter(|account| {
                account.tool == tool
                    || self
                        .environments
                        .iter()
                        .any(|item| item.via_tool == tool && item.account_id == account.id)
            })
            .peekable();
        accounts.peek().is_some() && !accounts.any(|account| prefs.uses_sign_in(&account.id))
    }

    /// A managed account can provide credentials even when the CLI's default
    /// account is signed out.
    pub fn has_signed_in_managed_account(&self, tool: &str) -> bool {
        self.select_pool_account(tool, None, |account| {
            account.credential_home.as_ref()?;
            crate::account_homes::pool_sign_in(account)
        })
        .is_some()
    }

    /// Keep a pool's own environment while it still has an account. Returns
    /// the ids of the deleted environments for removal from project lists.
    pub fn delete_account(&mut self, account_id: &str) -> Vec<String> {
        let Some(index) = self
            .accounts
            .iter()
            .position(|account| account.id == account_id)
        else {
            return Vec::new();
        };
        self.keep_paid_use_as_it_is();
        let removed = self.accounts.remove(index);
        self.account_order.retain(|id| id != account_id);
        self.accounts_off.remove(account_id);
        self.paid_use_allowed.remove(account_id);
        self.running_work_may_take.remove(account_id);
        self.never_signed_in.remove(account_id);
        self.was_a_plan.remove(account_id);
        self.bypass_answers.remove(account_id);
        if let Some(next) = self
            .accounts
            .iter()
            .find(|account| account.tool == removed.tool)
        {
            for environment in &mut self.environments {
                if environment.account_id == account_id && environment.via_tool == removed.tool {
                    environment.account_id.clone_from(&next.id);
                }
            }
        }
        let (deleted, kept) = std::mem::take(&mut self.environments)
            .into_iter()
            .partition(|environment| environment.account_id == account_id);
        self.environments = kept;
        let deleted: Vec<String> = deleted
            .into_iter()
            .map(|environment: ExecutionEnvironment| environment.id)
            .collect();
        self.pm_environment_ids.retain(|id| !deleted.contains(id));
        self.record_environment_deletions(&deleted);
        deleted
    }

    /// Why `account_id` cannot be registered through `via_tool`, if it cannot.
    pub fn via_refusal(&self, account_id: &str, via_tool: &str) -> Option<Refusal> {
        let Some(account) = self.account(account_id) else {
            return Some(Refusal("This account is no longer registered.".into()));
        };
        let Some(tool) = tool_command(via_tool) else {
            return Some(Refusal("Choose the tool to go through.".into()));
        };
        if tool == account.tool {
            return Some(Refusal(format!(
                "{} already has its own environment. It was created with the account.",
                account.name
            )));
        }
        if !reads_own_settings(&tool) {
            return Some(Refusal(format!(
                "{} signs in to its own account, so another account cannot be used through it.",
                tool_name(&tool)
            )));
        }
        // A tool that reads its own settings file uses the one provider that
        // file names, so two accounts through it could not be told apart.
        self.environment_for_tool(&tool).map(|existing| {
            Refusal(format!(
                "{} is already registered as \"{}\". It uses the provider set in its own settings.",
                tool_name(&tool),
                existing.name
            ))
        })
    }

    /// Register `account_id` reached through `via_tool` (item 78 (2)).
    pub fn register_via(
        &mut self,
        account_id: &str,
        via_tool: &str,
        name: Option<&str>,
    ) -> Result<&ExecutionEnvironment, Refusal> {
        if let Some(refusal) = self.via_refusal(account_id, via_tool) {
            return Err(refusal);
        }
        let tool = tool_command(via_tool).expect("validated by via_refusal");
        let account = self.account(account_id).expect("validated by via_refusal");
        let name = name
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map_or_else(
                || format!("{} (via {})", account.name, tool_name(&tool)),
                str::to_string,
            );
        self.environments.push(ExecutionEnvironment {
            id: format!("{account_id}:{tool}"),
            name,
            account_id: account_id.to_string(),
            via_tool: tool,
            runtime: RuntimeOptions::default(),
        });
        Ok(self.environments.last().expect("just pushed"))
    }

    /// Why `environment_id` cannot be deleted on its own, if it cannot.
    pub fn delete_refusal(&self, environment_id: &str) -> Option<Refusal> {
        let environment = self.environment(environment_id)?;
        (self.kind(environment) == EnvironmentKind::Set).then(|| {
            Refusal("Created with the account. It is deleted when the account is deleted.".into())
        })
    }

    /// Delete one environment registered through a tool. The account and its
    /// other environments stay.
    pub fn delete_environment(&mut self, environment_id: &str) -> Result<(), Refusal> {
        if let Some(refusal) = self.delete_refusal(environment_id) {
            return Err(refusal);
        }
        let before = self.environments.len();
        self.environments
            .retain(|environment| environment.id != environment_id);
        if self.environments.len() == before {
            return Err(Refusal(
                "This tool and account no longer exist here.".into(),
            ));
        }
        self.pm_environment_ids.retain(|id| id != environment_id);
        self.record_environment_deletions(&[environment_id.to_owned()]);
        Ok(())
    }

    pub fn set_agent_list(
        &mut self,
        member_id: &str,
        environment_ids: &[String],
    ) -> Result<(), Refusal> {
        self.set_agent_list_with_downgrades(member_id, environment_ids, &[])
    }

    pub fn set_agent_list_with_downgrades(
        &mut self,
        member_id: &str,
        environment_ids: &[String],
        downgrade_environment_ids: &[String],
    ) -> Result<(), Refusal> {
        self.validate_priority_ids(environment_ids)?;
        self.validate_priority_ids(downgrade_environment_ids)?;
        if downgrade_environment_ids
            .iter()
            .any(|id| !environment_ids.contains(id))
        {
            return Err(Refusal(
                "Allow a downgrade only for an environment on this agent's list.".into(),
            ));
        }
        if environment_ids.is_empty() {
            self.agent_priorities.remove(member_id);
        } else {
            self.agent_priorities.insert(
                member_id.to_owned(),
                AgentEnvironmentPriority {
                    environment_ids: environment_ids.to_vec(),
                    downgrade_environment_ids: downgrade_environment_ids.to_vec(),
                    reverted_to_project: false,
                },
            );
        }
        Ok(())
    }

    /// Put `list` in the machine's order.
    pub(crate) fn order_environments(
        &self,
        list: &mut [crate::scheduler::ProjectExecutionEnvironment],
    ) {
        let registered = self.environments.iter().map(|environment| &environment.id);
        let listed = self.pm_list();
        let first = listed.0.then_some(listed.1).into_iter().flatten();
        let order: Vec<_> = first.map(|e| &e.id).chain(registered).collect();
        list.sort_by_key(|entry| {
            order
                .iter()
                .position(|id| **id == entry.environment_id)
                .unwrap_or(usize::MAX)
        });
    }

    fn record_environment_deletions(&mut self, deleted: &[String]) {
        self.deleted_environment_ids.extend(deleted.iter().cloned());
        for priority in self.agent_priorities.values_mut() {
            let before = priority.environment_ids.len();
            priority.environment_ids.retain(|id| !deleted.contains(id));
            priority
                .downgrade_environment_ids
                .retain(|id| !deleted.contains(id));
            if before > 0 && priority.environment_ids.is_empty() {
                priority.reverted_to_project = true;
            }
        }
    }

    /// The Project Manager's execution environments in priority order, and
    /// whether that list was saved (item 194). A machine that never saved
    /// one shows each account's own environment, in the order registered.
    ///
    /// Once the accounts have one order, the list is made from it and leaves
    /// none out.
    pub fn pm_list(&self) -> (bool, Vec<&ExecutionEnvironment>) {
        if !self.account_order.is_empty() {
            let mut all: Vec<_> = self.environments.iter().collect();
            all.sort_by_key(|environment| self.place_in_order(&environment.via_tool, None));
            return (true, all);
        }
        let saved: Vec<_> = self
            .pm_environment_ids
            .iter()
            .filter_map(|id| self.environment(id))
            .collect();
        if !saved.is_empty() {
            return (true, saved);
        }
        // The account a tool was set up with can be left out here (turned off,
        // not used by this project) while the tool's others are not.
        let another = |environment: &ExecutionEnvironment| {
            self.account(&environment.account_id).is_none()
                && self
                    .accounts
                    .iter()
                    .any(|account| account.tool == environment.via_tool)
        };
        let own = self
            .environments
            .iter()
            .filter(|environment| {
                self.kind(environment) == EnvironmentKind::Set || another(environment)
            })
            .collect();
        (false, own)
    }

    /// Replace the Project Manager's list. The last entry cannot be removed
    /// (items 220 and 233): an empty list is refused here, whatever the
    /// screen allowed.
    pub fn set_pm_list(&mut self, environment_ids: &[String]) -> Result<(), Refusal> {
        if environment_ids.is_empty() {
            return Err(Refusal(
                "Keep at least one tool. The Project Manager cannot start a session without one."
                    .into(),
            ));
        }
        self.validate_priority_ids(environment_ids)?;
        self.pm_environment_ids = environment_ids.to_vec();
        let place = |id: &String| {
            let account = self.account(id)?;
            environment_ids.iter().position(|environment| {
                self.environment(environment)
                    .is_some_and(|environment| self.runs_in(account, environment))
            })
        };
        let mut order = self.account_order.clone();
        order.sort_by_key(|id| place(id).unwrap_or(usize::MAX));
        self.account_order = order;
        self.sort_accounts();
        Ok(())
    }

    fn validate_priority_ids(&self, environment_ids: &[String]) -> Result<(), Refusal> {
        for (index, id) in environment_ids.iter().enumerate() {
            if self.environment(id).is_none() {
                return Err(Refusal(
                    "A tool on the list no longer exists. Reload and try again.".into(),
                ));
            }
            if environment_ids[..index].contains(id) {
                return Err(Refusal(
                    "A tool is on the list more than once. Keep one of them.".into(),
                ));
            }
        }
        Ok(())
    }

    /// Why the model and mode of `environment_id` cannot be edited here. Where
    /// it runs is gwt's own option and stays editable (Issue #4777).
    pub fn runtime_edit_refusal(&self, environment_id: &str) -> Option<Refusal> {
        let environment = self.environment(environment_id)?;
        reads_own_settings(&environment.via_tool).then(|| {
            Refusal(format!(
                "{} reads these from its own settings file. Change them there.",
                tool_name(&environment.via_tool)
            ))
        })
    }

    /// Rename an environment and, where the tool allows it, change its
    /// runtime options. The account and the tool never change (item 78 (3)).
    pub fn update_environment(
        &mut self,
        environment_id: &str,
        name: Option<&str>,
        runtime: Option<RuntimeOptions>,
    ) -> Result<&ExecutionEnvironment, Refusal> {
        if let (Some(runtime), Some(environment)) = (&runtime, self.environment(environment_id)) {
            let saved = &environment.runtime;
            let own_settings = |options: &RuntimeOptions| {
                (
                    options.model.clone(),
                    options.skip_permissions,
                    options.fast_mode,
                )
            };
            if own_settings(runtime) != own_settings(saved) {
                if let Some(refusal) = self.runtime_edit_refusal(environment_id) {
                    return Err(refusal);
                }
            }
        }
        let environment = self
            .environments
            .iter_mut()
            .find(|environment| environment.id == environment_id)
            .ok_or_else(|| Refusal("This tool and account no longer exist here.".into()))?;
        if let Some(name) = name.map(str::trim).filter(|name| !name.is_empty()) {
            environment.name = name.to_string();
        }
        if let Some(mut runtime) = runtime {
            let saved = &environment.runtime;
            runtime.model = runtime
                .model
                .map(|model| model.trim().to_string())
                .filter(|model| !model.is_empty());
            if (runtime.model.is_some() && runtime.model != saved.model)
                || (runtime.skip_permissions && !saved.skip_permissions)
                || (runtime.fast_mode && !saved.fast_mode)
            {
                return Err(Refusal(
                    "Model, Skip permissions and Fast mode cannot be set here. Model and Fast mode are set on each agent: open Agents and choose Model and Speed.".into(),
                ));
            }
            environment.runtime = runtime;
        }
        Ok(environment)
    }
}

pub fn path() -> PathBuf {
    gwt_core::paths::gwt_home().join("machine-state/execution-environments.json")
}

/// Read the saved definitions. A machine that has none yet reads as empty.
pub fn load() -> io::Result<Store> {
    load_from(&path())
}

/// The same with the keys of other companies as tools of their own, for what
/// decides where work starts. It is never saved.
pub fn load_for_work() -> io::Result<Store> {
    Ok(load()?.with_companies())
}

fn load_from(path: &Path) -> io::Result<Store> {
    let content = match fs::read_to_string(path) {
        Ok(content) => content,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Store::default()),
        Err(error) => return Err(error),
    };
    let mut store: Store = serde_json::from_str(&content)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    if store.schema_version > SCHEMA_VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "execution environments were saved by a newer gwt",
        ));
    }
    store.sort_accounts();
    Ok(store)
}

fn lock() -> io::Result<gwt_core::operation_deadline::NamedFileLock> {
    let path = path();
    let lock_path = path.with_extension("lock");
    gwt_config::home::assert_test_path(&path);
    gwt_config::home::assert_test_path(&lock_path);
    fs::create_dir_all(path.parent().expect("machine state parent"))?;
    gwt_core::operation_deadline::NamedFileLock::acquire(&lock_path, "execution environments")
}

/// Change the saved definitions under the cross-process lock. Nothing is
/// written when the change is refused or leaves the definitions as they were.
pub fn mutate<T>(change: impl FnOnce(&mut Store) -> io::Result<T>) -> io::Result<(Store, T)> {
    let _lock = lock()?;
    let mut store = load()?;
    let before = store.clone();
    let result = change(&mut store)?;
    store.note_sign_ins();
    if store != before {
        let bytes = serde_json::to_vec_pretty(&store).map_err(io::Error::other)?;
        crate::scheduler::durable_atomic_write(&path(), &bytes)?;
    }
    Ok((store, result))
}

fn model_server_ids() -> io::Result<Vec<String>> {
    let servers = model_servers::list().map_err(|error| io::Error::other(error.to_string()))?;
    Ok(servers.into_iter().map(|server| server.id).collect())
}

/// Every account of this computer in the order of use.
pub fn account_order(store: &Store) -> Vec<String> {
    let servers = model_server_ids().unwrap_or_else(|error| {
        tracing::warn!(%error, "the saved model servers could not be read");
        Vec::new()
    });
    store.account_order(&servers)
}

/// Save the order the accounts of this computer are used in.
pub fn set_account_order(account_ids: &[String]) -> io::Result<()> {
    mutate(|store| Ok(store.set_account_order(account_ids, &model_server_ids()?)?)).map(|_| ())
}

/// Use an account on this computer, or stop using it. The first-run setup
/// allows a tool's own sign-in here before gwt has registered it.
pub fn set_account_used(account_id: &str, on: bool) -> io::Result<()> {
    mutate(|store| {
        let servers = model_server_ids()?;
        if on && store.account(account_id).is_none() && !servers.iter().any(|id| id == account_id) {
            store.register_account(account_id);
        }
        store.set_account_used(account_id, on, &servers)?;
        Ok(on && servers.iter().any(|id| id == account_id))
    })
    .and_then(|(_, turned_on)| {
        if turned_on {
            model_servers::turn_on(account_id)
                .map_err(|error| io::Error::other(error.to_string()))?;
        }
        Ok(())
    })
}

/// Register the account of every tool in `tools` that carries its own
/// sign-in. Run with the tools a project already launches and the tools
/// installed on this machine, this is the one-time carry-over of an existing
/// setup: afterwards each of them has its environment.
pub fn ensure_accounts(tools: &[String]) -> io::Result<Store> {
    let current = load()?;
    let missing = |store: &Store| {
        tools.iter().any(|tool| {
            tool_command(tool).is_some_and(|tool| {
                carries_own_account(&tool)
                    && !is_retired(&tool)
                    && !store.accounts.iter().any(|a| a.tool == tool)
            })
        })
    };
    if !missing(&current) {
        return Ok(current);
    }
    mutate(|store| {
        for tool in tools {
            store.register_account(tool);
        }
        Ok(())
    })
    .map(|(store, ())| store)
}

/// Import accounts whose native sign-in is present under the default home.
/// Probe outside the store lock so slower providers cannot block writers.
pub fn adopt_signed_in_accounts() -> io::Result<Store> {
    adopt_default_accounts(&ADOPTABLE_TOOLS)
}

/// The definitions as the project at `root` uses them: without the sign-ins it
/// turned off. Nothing is removed from this computer.
impl Store {
    /// The accounts a person can have a conversation go on with: the others of
    /// the same tool that are signed in.
    pub fn accounts_to_go_on_with(
        &self,
        current: &str,
        signed_in: impl Fn(&Account) -> bool,
    ) -> Vec<String> {
        let Some(account) = self.accounts.iter().find(|item| item.id == current) else {
            return Vec::new();
        };
        self.accounts_in_order(&account.tool)
            .into_iter()
            .filter(|item| item.id != current && signed_in(item))
            .map(|item| item.id.clone())
            .collect()
    }
}

pub fn load_for_project(root: &Path) -> io::Result<Store> {
    load()?.for_project(root)
}

/// The same with the keys of other companies, see [`load_for_work`].
pub fn load_for_work_of_project(root: &Path) -> io::Result<Store> {
    load_for_work()?.for_project(root)
}

/// Discover a native sign-in before registering the isolated account so its
/// priority does not depend on whether the Accounts view finished loading.
pub fn enroll_pool_account(tool: &str) -> io::Result<Account> {
    if let Some(refusal) = Store::pool_add_refusal(tool) {
        return Err(refusal.into());
    }
    let tool = tool_command(tool).expect("supported pool tool");
    if tool == "gh" {
        return Err(io::Error::other(
            "Enter a fine-grained token in Accounts to add a Copilot sign-in.",
        ));
    }
    adopt_default_accounts(&[&tool])?;
    mutate(|store| store.add_pool_account(&tool)).map(|(_, account)| account)
}

/// Keep with the account that it came from the phone of that name.
pub fn note_phone(account_id: &str, phone: &str) -> io::Result<Account> {
    mutate(|store| {
        let mut accounts = store.accounts.iter_mut();
        let account = accounts.find(|account| account.id == account_id);
        let account = account.ok_or_else(|| io::Error::other("Account not found."))?;
        account.added_on_phone = Some(AddedOnPhone::now(phone));
        Ok(account.clone())
    })
    .map(|(_, account)| account)
}

/// The account to open the sign-in of. The one of a tool that keeps a single
/// account is signed out first, so that the next one can be another
/// (tools-and-accounts FR-048).
pub fn account_to_sign_in(account_id: &str) -> Result<Account, String> {
    let account = load().map_err(|error| error.to_string())?;
    let account = account.account(account_id).cloned();
    let account = account.ok_or("Account not found.")?;
    if !keeps_one_account(&account.tool) {
        return Ok(account);
    }
    if crate::account_homes::pool_sign_in(&account).is_some() {
        crate::antigravity_cli::sign_out()?;
    }
    // Whoever signs in now does it for gwt.
    let added = mutate(|store| {
        let mut accounts = store.accounts.iter_mut();
        let account = accounts.find(|account| account.id == account_id);
        let account = account.ok_or_else(|| io::Error::other("Account not found."))?;
        account.origin = Some(AccountOrigin::Added);
        Ok(account.clone())
    });
    added
        .map(|(_, account)| account)
        .map_err(|error| error.to_string())
}

/// Look again who is signed in, after the sign-in of `tool` closed, and keep
/// that somebody did before they can sign out again.
pub fn note_sign_in(tool: &str) {
    if keeps_one_account(tool) {
        crate::antigravity_cli::refresh(true);
    }
    if let Err(error) = mutate(|_| Ok(())) {
        tracing::warn!(%error, "the new sign-in could not be noted");
    }
}

/// Returns the id of the account it added, or nothing for one that was here.
pub fn save_copilot_account(
    account_id: Option<&str>,
    login: &str,
    token: &str,
) -> io::Result<Option<String>> {
    if let Some(refusal) = Store::pool_add_refusal("gh") {
        return Err(refusal.into());
    }
    let identity = crate::account_homes::verify_copilot_enrollment(login, token)?;
    if account_id.is_none() {
        adopt_default_accounts(&["gh"])?;
    }
    save_verified_copilot_account(
        account_id,
        &identity,
        token,
        crate::account_homes::save_copilot_token,
        crate::account_homes::remove_copilot_token,
    )
}

fn save_verified_copilot_account(
    account_id: Option<&str>,
    identity: &str,
    token: &str,
    save_token: impl FnOnce(&str, &str, bool) -> io::Result<()>,
    remove_token: impl FnOnce(&str),
) -> io::Result<Option<String>> {
    let mut created = None;
    let result = mutate(|store| {
        if let Some(id) = account_id {
            let account = store
                .account(id)
                .filter(|account| account.tool == "gh" && account.credential_home.is_some())
                .ok_or_else(|| io::Error::other("The managed Copilot account was not found."))?;
            if account
                .sign_in_identity
                .as_deref()
                .is_none_or(|expected| !expected.eq_ignore_ascii_case(identity))
            {
                return Err(io::Error::other(
                    "Copilot authentication belongs to a different account.",
                ));
            }
            return save_token(id, token, true);
        }
        if store.accounts.iter().any(|account| {
            account.tool == "gh"
                && account
                    .sign_in_identity
                    .as_deref()
                    .is_some_and(|existing| existing.eq_ignore_ascii_case(identity))
        }) {
            return Err(io::Error::other(
                "This Copilot account is already registered.",
            ));
        }
        let account = store.add_pool_account("gh")?;
        created = Some((account.id.clone(), false));
        save_token(&account.id, token, false)?;
        created = Some((account.id.clone(), true));
        store
            .accounts
            .iter_mut()
            .find(|added| added.id == account.id)
            .expect("just added account")
            .sign_in_identity = Some(identity.to_owned());
        Ok(())
    });
    if let (Err(_), Some((id, saved))) = (&result, &created) {
        if *saved {
            remove_token(id);
        }
        let _ = crate::account_homes::remove("gh", id);
    }
    result.map(|_| created.map(|(id, _)| id))
}

pub(crate) fn adopt_default_accounts(tools: &[&str]) -> io::Result<Store> {
    if tools.contains(&"agy") {
        crate::antigravity_cli::refresh(false);
    }
    let current = load()?;
    let signed_in: Vec<_> = tools
        .iter()
        .filter(|&&tool| {
            !current.accounts.iter().any(|account| {
                account.tool == tool
                    && account.credential_home.is_none()
                    && account.origin.is_some()
            })
        })
        .filter_map(|&tool| {
            crate::account_homes::sign_in_state(tool, None).map(|state| (tool, state.identity))
        })
        .collect();
    let mut noted = current.clone();
    noted.note_sign_ins();
    if signed_in.is_empty() && noted == current {
        return Ok(current);
    }
    mutate(|store| {
        store.adopt_defaults(|tool| {
            signed_in
                .iter()
                .find(|(candidate, _)| *candidate == tool)
                .map(|(_, identity)| identity.clone())
        });
        Ok(())
    })
    .map(|(store, ())| store)
}

/// Apply an environment's runtime options to the candidate about to start a
/// session (item 78 (3): a change takes effect from the next session).
///
/// A value set on the environment wins. An unset one keeps the candidate's
/// own value, so an environment nobody edited changes no launch. A model
/// that the Issue's level chose is not replaced.
pub fn apply_runtime(
    profile: &mut crate::scheduler::SchedulerLaunchProfile,
    runtime: &RuntimeOptions,
    model_is_chosen: bool,
) {
    if !model_is_chosen {
        if let Some(model) = &runtime.model {
            profile.model = Some(model.clone());
        }
    }
    if let Some(runtime_target) = runtime.runtime_target {
        profile.runtime_target = runtime_target;
    }
    if runtime.windows_shell.is_some() {
        profile.windows_shell = runtime.windows_shell;
    }
    profile.skip_permissions |= runtime.skip_permissions;
    if runtime.fast_mode {
        // Codex starts from its own speed setting and ignores `fast_mode`
        // (Issue #4777 AC-046). An explicit Ultrafast is already faster.
        if tool_command(&profile.agent_id).as_deref() == Some("codex") {
            if profile.codex_speed == gwt_agent::CodexSpeed::Off {
                profile.codex_speed = gwt_agent::CodexSpeed::Fast;
            }
        } else {
            profile.fast_mode = true;
        }
    }
}

/// Why `tool` gives `model` no faster speed within the plan, or `None` when it
/// does. Claude Code's Fast mode is paid from usage credits even while the plan
/// has room, and it answers with an older model where the requested one has no
/// fast version; of the series only Fable has one now.
pub(crate) fn paid_speed(tool: &str, model: Option<&str>, allowed: bool) -> Option<&'static str> {
    if tool_command(tool).as_deref() != Some("claude") {
        return None;
    }
    if !allowed {
        return Some("Fast mode in Claude Code is paid from usage credits, and that is turned off");
    }
    (!model.is_some_and(|model| model.to_ascii_lowercase().contains("fable")))
        .then_some("Claude Code has no Fast mode for the model this work needs")
}

/// Keep a saved or chosen Fast mode off where [`paid_speed`] forbids it.
pub(crate) fn hold_paid_speed(
    profile: &mut crate::scheduler::SchedulerLaunchProfile,
    allowed: bool,
) {
    profile.fast_mode &= paid_speed(&profile.agent_id, profile.model.as_deref(), allowed).is_none();
}

/// A launch candidate as its session starts: the model and reasoning of the
/// Issue's own level (Issue #9052), then the runtime options of the execution
/// environment it runs on and the project's own Docker values for it. The
/// agent's own Runtime wins over what that environment saved (Issue #4777).
///
/// The level and reasoning saved on the agent are not read, only its speed. A
/// model saved on an environment is kept for the user and not read either:
/// nobody chooses a model.
/// Work without an Issue starts at the values nobody decided. A candidate that
/// names no agent keeps its saved model until someone decides the Issue's
/// level. Definitions that cannot be read change nothing, so a damaged file
/// never stops a launch.
pub fn candidate_as_started(
    prefs: &crate::scheduler::SchedulerPrefs,
    mut profile: crate::scheduler::SchedulerLaunchProfile,
    issue_number: Option<u64>,
) -> crate::scheduler::SchedulerLaunchProfile {
    let store = load_for_work();
    let work = prefs.work_to_start(
        store.as_ref().ok(),
        issue_number.unwrap_or_default(),
        Some(&profile.agent_id),
    );
    let is_agent = profile.agent_member_id.is_some();
    let model_is_chosen = is_agent || work.level_decided;
    if model_is_chosen {
        profile.model = match model_for(&profile.agent_id, work.level) {
            RankedModel::Model(model) => Some(model),
            // Selection skips an environment without the level's model, so only
            // a list that changed since then ends here, and the launch check
            // refuses it as stale.
            RankedModel::ToolChooses | RankedModel::Unavailable { .. } => None,
        };
    }
    // From here on it is the tool that runs on the key of another company. Its
    // model says whose key that is (tools-and-accounts FR-046).
    let of_company = gwt_agent::model_connection::OtherCompany::from_tool(&profile.agent_id);
    if of_company.is_some() {
        profile.agent_id = store
            .as_ref()
            .map_or("claude", companies::runner)
            .to_owned();
    }
    if is_agent || work.reasoning_decided || work.kind.is_some() {
        crate::launch_wizard::apply_reasoning(&mut profile, work.reasoning);
    }
    crate::agent_names::apply_speed(prefs, store.as_ref().ok(), &mut profile);
    let member_id = profile.agent_member_id.as_deref();
    let own_runtime = member_id
        .and_then(|id| prefs.agent_registry_profiles.get(id))
        .and_then(|core| core.runtime_target);
    let computer_speed = store.as_ref().is_ok_and(|store| store.speed.is_some());
    let own_speed = computer_speed
        || prefs.agent_roster.iter().any(|roster| {
            roster.members.iter().any(|member| {
                Some(member.agent_member_id.as_str()) == member_id
                    && prefs.project_crew.traits(member).speed.is_some()
            })
        });
    let paid_speed_allowed = store.as_ref().is_ok_and(|store| store.paid_speed_allowed);
    match store {
        Ok(store) => {
            // Issue #4777: Docker services differ by project, so these come
            // from the project's own list and not from the environment.
            let tool = tool_command(&profile.agent_id);
            let list = prefs
                .followed_environments(&store)
                .unwrap_or_else(|| prefs.execution_environments.clone());
            if let Some((entry, service)) = list
                .iter()
                .find(|entry| Some(&entry.tool) == tool.as_ref())
                .filter(|entry| !store.environment_was_deleted(&entry.environment_id))
                .and_then(|entry| Some((entry, entry.docker_service.clone()?)))
            {
                profile.docker_service = Some(service);
                if let Some(lifecycle) = entry.docker_lifecycle_intent {
                    profile.docker_lifecycle_intent = lifecycle;
                }
            }
            if let Some(environment) = environment_for_candidate(&store, &list, &profile.agent_id) {
                let mut runtime = environment.runtime.clone();
                runtime.fast_mode &= !own_speed;
                runtime.runtime_target = runtime
                    .runtime_target
                    .map(|environment| own_runtime.unwrap_or(environment));
                apply_runtime(&mut profile, &runtime, model_is_chosen);
            }
        }
        Err(error) => tracing::warn!(
            error = %error,
            "execution environments are unreadable; the launch candidate keeps its own options"
        ),
    }
    if let Some(target) = prefs.runs_on {
        profile.runtime_target = target;
    }
    if of_company.is_some() {
        // Its model has no faster speed of Claude Code or Codex.
        profile.fast_mode = false;
        profile.codex_speed = Default::default();
    }
    if model_is_chosen {
        hold_paid_speed(&mut profile, paid_speed_allowed);
    }
    profile
}

/// The environment a project's candidate for `tool` runs on: the one the
/// project's saved list names, else the one registered for the tool.
pub fn environment_for_candidate<'store>(
    store: &'store Store,
    project_list: &[crate::scheduler::ProjectExecutionEnvironment],
    tool: &str,
) -> Option<&'store ExecutionEnvironment> {
    let tool = tool_command(tool)?;
    match project_list.iter().find(|entry| entry.tool == tool) {
        Some(entry) => store.environment(&entry.environment_id),
        None => store.environment_for_tool(&tool),
    }
}

/// The project's available execution environments as its settings show
/// them, and whether that list was ever saved.
///
/// A project that never saved one shows the tools it launches today, each as
/// the environment registered for it. A tool with no registered environment
/// keeps its place under its own id, so saving the list never drops a tool
/// the project was already using.
pub fn project_list(
    store: &Store,
    prefs: &crate::scheduler::SchedulerPrefs,
) -> (bool, Vec<crate::scheduler::ProjectExecutionEnvironment>) {
    if let Some(followed) = prefs.followed_environments(store) {
        return (true, followed);
    }
    let saved = crate::scheduler::normalize_project_execution_environments(
        prefs.execution_environments.clone(),
    );
    if !saved.is_empty() {
        return (
            true,
            saved
                .into_iter()
                .filter(|entry| !store.environment_was_deleted(&entry.environment_id))
                .collect(),
        );
    }
    let derived = prefs
        .current_launch_tools()
        .into_iter()
        .map(|tool| crate::scheduler::ProjectExecutionEnvironment {
            environment_id: store
                .environment_for_tool(&tool)
                .map_or_else(|| tool.clone(), |environment| environment.id.clone()),
            tool,
            ..Default::default()
        })
        .filter(|entry| !store.environment_was_deleted(&entry.environment_id))
        .collect();
    (false, derived)
}

/// One value a tool reports from its own settings file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolSetting {
    pub label: String,
    pub value: String,
}

/// What a tool that reads its own settings is currently set to (item 81).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolSettings {
    /// The file the values were read from, shown so the user can edit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub values: Vec<ToolSetting>,
}

fn home_dir() -> Option<PathBuf> {
    gwt_core::env::var_os("HOME")
        .or_else(|| gwt_core::env::var_os("USERPROFILE"))
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
}

fn tool_settings_path(tool: &str, home: &Path) -> Option<PathBuf> {
    match gwt_agent::resolve_agent_id(tool)? {
        gwt_agent::AgentId::Hermes => Some(home.join(".hermes/config.yaml")),
        gwt_agent::AgentId::OpenCode => Some(home.join(".config/opencode/opencode.json")),
        gwt_agent::AgentId::OpenClaw => Some(home.join(".openclaw/openclaw.json")),
        _ => None,
    }
}

fn setting(values: &mut Vec<ToolSetting>, label: &str, value: Option<&str>) {
    if let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) {
        values.push(ToolSetting {
            label: label.to_string(),
            value: value.to_string(),
        });
    }
}

/// A `provider/model` reference as OpenCode and OpenClaw write it.
fn provider_and_model(values: &mut Vec<ToolSetting>, reference: Option<&str>) {
    let Some(reference) = reference.map(str::trim).filter(|value| !value.is_empty()) else {
        return;
    };
    match reference.split_once('/') {
        Some((provider, model)) => {
            setting(values, "Provider", Some(provider));
            setting(values, "Model", Some(model));
        }
        None => setting(values, "Model", Some(reference)),
    }
}

/// Read what `tool` is set to from its settings file under `home`. Only the
/// values the file states are returned; nothing is guessed for a missing or
/// unreadable file.
pub fn read_tool_settings(tool: &str, home: &Path) -> ToolSettings {
    let Some(path) = tool_settings_path(tool, home) else {
        return ToolSettings::default();
    };
    let mut values = Vec::new();
    if let Ok(text) = fs::read_to_string(&path) {
        if path
            .extension()
            .is_some_and(|extension| extension == "yaml")
        {
            if let Ok(root) = serde_yaml::from_str::<serde_yaml::Value>(&text) {
                let model = root.get("model");
                let text_at = |key: &str| model?.get(key)?.as_str();
                setting(&mut values, "Provider", text_at("provider"));
                setting(&mut values, "Model", text_at("default"));
            }
        } else if let Ok(root) = serde_json::from_str::<serde_json::Value>(&text) {
            let reference = root
                .get("model")
                .and_then(serde_json::Value::as_str)
                .or_else(|| root.pointer("/agents/defaults/model/primary")?.as_str())
                .or_else(|| root.pointer("/agents/defaults/model")?.as_str());
            provider_and_model(&mut values, reference);
        }
    }
    ToolSettings {
        path: Some(path.display().to_string()),
        values,
    }
}

/// A mistake that stops a tool from reading its own settings file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ToolSettingsProblem {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    /// What is wrong, without any text of the file: it can hold a key.
    pub reason: String,
}

/// The mistake in the settings file of `tool` under `home`, if there is one.
/// Only files whose format is strict are checked: OpenCode and OpenClaw also
/// accept comments, so gwt cannot tell a mistake there.
pub fn read_tool_settings_problem(tool: &str, home: &Path) -> Option<ToolSettingsProblem> {
    let agent = gwt_agent::resolve_agent_id(tool)?;
    let path = home.join(match agent {
        gwt_agent::AgentId::Codex => ".codex/config.toml",
        gwt_agent::AgentId::ClaudeCode => ".claude/settings.json",
        gwt_agent::AgentId::Hermes => ".hermes/config.yaml",
        _ => return None,
    });
    let text = match fs::read(&path) {
        Ok(bytes) => String::from_utf8(bytes).ok(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return None,
        Err(_) => {
            return Some(ToolSettingsProblem {
                path: path.display().to_string(),
                line: None,
                reason: "gwt could not open it. Check who may read it.".into(),
            })
        }
    };
    let (line, reason) = match text.as_deref() {
        None => (None, "It is not saved as UTF-8 text."),
        Some(text) => {
            let text = text.trim_start_matches('\u{feff}');
            let line = match agent {
                gwt_agent::AgentId::Codex => text.parse::<toml::Table>().err().map(|error| {
                    error
                        .span()
                        .and_then(|span| text.get(..span.start))
                        .map(|before| before.matches('\n').count() + 1)
                }),
                gwt_agent::AgentId::Hermes => serde_yaml::from_str::<serde_yaml::Value>(text)
                    .err()
                    .map(|error| error.location().map(|place| place.line())),
                // An empty file is no settings at all, not a mistake.
                _ if text.trim().is_empty() => None,
                _ => serde_json::from_str::<serde_json::Value>(text)
                    .err()
                    .map(|error| Some(error.line())),
            }?;
            let reason = match agent {
                gwt_agent::AgentId::Codex => "It does not follow the TOML format.",
                gwt_agent::AgentId::Hermes => "It does not follow the YAML format.",
                _ => "It does not follow the JSON format.",
            };
            (line, reason)
        }
    };
    Some(ToolSettingsProblem {
        path: path.display().to_string(),
        line,
        reason: reason.into(),
    })
}

/// [`read_tool_settings_problem`] for the signed-in user's home directory.
pub fn tool_settings_problem(tool: &str) -> Option<ToolSettingsProblem> {
    read_tool_settings_problem(tool, &home_dir()?)
}

/// [`read_tool_settings`] for the signed-in user's home directory.
pub fn tool_settings(tool: &str) -> ToolSettings {
    home_dir().map_or_else(ToolSettings::default, |home| {
        read_tool_settings(tool, &home)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store_with(tools: &[&str]) -> Store {
        let mut store = Store::default();
        for tool in tools {
            store.register_account(tool);
        }
        store
    }

    /// tools-and-accounts FR-042 and FR-055: the key of another company takes
    /// work, and a tool gwt no longer works with does not.
    #[test]
    fn work_goes_to_other_companies_and_not_to_retired_tools() {
        let zai = gwt_agent::model_connection::OtherCompany::ZAi.tool();
        for tool in ["claude", "codex", "grok", "agy", zai] {
            assert!(takes_work(tool), "{tool}");
        }
        for tool in ["hermes", "openclaw", "opencode", "qwen", "zcode", "gh"] {
            assert!(!takes_work(tool), "{tool}");
        }
    }

    /// tools-and-accounts FR-055 (AC-061): what is saved for a tool gwt no
    /// longer works with stays, and nothing the person does here trips on it.
    #[test]
    fn an_account_of_a_tool_gwt_no_longer_works_with_stays_out_of_the_way() {
        for tool in ["qwen", "zcode"] {
            let mut store = store_with(&["claude", "codex", tool]);
            assert!(store.account(tool).is_none(), "none is added any more");
            store.insert_default_account(tool);
            let saved = store.account(tool).cloned().unwrap();
            let ids =
                |ids: &[&str]| -> Vec<String> { ids.iter().map(|id| id.to_string()).collect() };

            // The screen does not show it, so what it sends does not name it.
            store
                .set_account_order(&ids(&["codex", "claude"]), &[])
                .unwrap();
            assert_eq!(store.account_order(&[]), ids(&["codex", "claude", tool]));
            assert!(store.set_account_order(&ids(&["codex"]), &[]).is_err());

            // Nothing starts on it, so it is not the one that is kept on.
            store.set_account_used("claude", false, &[]).unwrap();
            assert!(store.set_account_used("codex", false, &[]).is_err());

            let prefs = crate::SchedulerPrefs::default();
            assert!(!store
                .accounts_of_project(&prefs)
                .contains(&tool.to_string()));
            assert_eq!(store.account(tool), Some(&saved));
        }
    }

    /// runtime-environment-model FR-020: a project uses every sign-in but the
    /// ones it turned off, and at least one per tool.
    #[test]
    fn a_project_does_not_use_the_sign_ins_it_turned_off() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let root = home.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let mut ids = Vec::new();
        mutate(|store| {
            store.register_account("codex");
            ids.push("codex".to_string());
            ids.push(store.add_pool_account("codex")?.id);
            Ok(())
        })
        .unwrap();
        let used = |root: &Path| {
            let store = load_for_project(root).unwrap();
            store
                .accounts
                .iter()
                .map(|account| account.id.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(used(&root), ids);
        let path = crate::scheduler_prefs_path_for_repo_path(&root);
        let off = BTreeSet::from([ids[0].clone()]);
        crate::mutate_scheduler_prefs(&path, |prefs| prefs.sign_ins_off = off.clone()).unwrap();
        assert_eq!(used(&root), ids[1..]);
        let store = load().unwrap();
        assert_eq!(store.accounts.len(), 2, "this computer keeps both");
        // A sign-in added later is used without asking.
        mutate(|store| store.add_pool_account("codex").map(|_| ())).unwrap();
        assert_eq!(used(&root).len(), 2);
        // Unless the project takes nothing new.
        crate::mutate_scheduler_prefs(&path, |prefs| {
            prefs.environments_known = Some(ids.iter().cloned().collect());
        })
        .unwrap();
        assert_eq!(used(&root), ids[1..]);
    }

    #[test]
    fn registering_an_account_creates_its_own_environment_once() {
        let mut store = Store::default();
        store.register_account("Claude Code").expect("known tool");
        store.register_account("claude").expect("same tool");

        assert_eq!(store.accounts.len(), 1);
        assert_eq!(store.environments.len(), 1);
        let environment = &store.environments[0];
        assert_eq!(environment.name, "Claude Code 1");
        assert_eq!(environment.via_tool, "claude");
        assert_eq!(store.kind(environment), EnvironmentKind::Set);
        assert_eq!(environment.runtime, RuntimeOptions::default());
    }

    #[test]
    fn a_plan_is_offered_only_where_its_provider_allows_it() {
        let allowed = |tool, via| plan_refusal(tool, via).is_none();
        for via in ["hermes", "openclaw", "opencode"] {
            assert!(!allowed("claude", via), "{via}");
            assert!(allowed("codex", via), "{via}");
            assert!(!allowed("grok", via), "{via}");
            assert_eq!(allowed("gh", via), via == "opencode", "{via}");
        }
    }

    #[test]
    fn renaming_a_sign_in_renames_the_environment_only_while_it_is_the_only_one() {
        let mut store = store_with(&["claude", "codex"]);
        store.rename_account("claude", "  Work  ").unwrap();
        assert_eq!(store.account("claude").unwrap().name, "Work");
        assert_eq!(store.environment("claude").unwrap().name, "Work");
        assert!(store.rename_account("claude", " ").is_err());
        assert!(store.rename_account("gone", "x").is_err());

        let mut second = store.account("claude").unwrap().clone();
        second.id = "claude-2".into();
        store.accounts.push(second);
        store.rename_account("claude", "Home").unwrap();
        assert_eq!(store.account("claude").unwrap().name, "Home");
        assert_eq!(store.environment("claude").unwrap().name, "Work");
    }

    #[test]
    fn adding_and_reordering_accounts_preserves_the_pool_environment() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let mut store = store_with(&["grok", "codex"]);
        let environment = store.environment("grok").unwrap().clone();
        let second = store.add_pool_account("Grok Build").unwrap();
        let third = store.add_pool_account("grok").unwrap();
        assert_eq!(second.id, "grok-2");
        assert_eq!(third.id, "grok-3");
        assert_eq!(store.environment("grok"), Some(&environment));
        assert!(store.use_pool_account(&third.id).is_err());

        let credential_home = Path::new(third.credential_home.as_deref().unwrap());
        fs::write(
            credential_home.join("auth.json"),
            r#"{"profile":{"key":"fixture"}}"#,
        )
        .unwrap();
        store.use_pool_account(&third.id).unwrap();
        assert_eq!(store.accounts[0].id, third.id);
        store.move_pool_account(&third.id, false).unwrap();
        assert_eq!(
            store
                .accounts
                .iter()
                .map(|a| a.id.as_str())
                .collect::<Vec<_>>(),
            ["grok", "codex", "grok-3", "grok-2"]
        );
        assert!(store.delete_account(&third.id).is_empty());
        assert_eq!(store.add_pool_account("grok").unwrap().id, "grok-4");
    }

    #[test]
    fn refused_pool_tools_leave_the_store_unchanged() {
        let mut store = store_with(&["agy"]);
        let before = store.clone();
        for tool in ["qwen", "hermes", "muse", "zcode"] {
            assert!(Store::pool_add_refusal(tool).is_some());
            assert!(store.add_pool_account(tool).is_err());
        }
        assert_eq!(store, before);
    }

    /// tools-and-accounts FR-048.
    #[test]
    fn antigravity_has_one_account_that_can_be_added_and_signed_in_again() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let mut store = store_with(&["claude"]);
        let added = store.add_pool_account("agy").unwrap();
        assert_eq!((added.id.as_str(), added.credential_home), ("agy", None));
        assert_eq!(added.origin, Some(AccountOrigin::Added));
        assert!(store.environment_for_tool("agy").is_some());
        // Left before the sign-in was finished: it goes on, or it goes away.
        assert_eq!(store.add_pool_account("agy").unwrap().id, "agy");
        assert_eq!(store.accounts.len(), 2);
        assert_eq!(store.pool_delete_refusal("agy"), None);

        crate::antigravity_cli::tests::signed_in_with(&["gemini-4-neon-high"]);
        let refusal = store.only_account_refusal("agy").unwrap().0;
        assert!(refusal.contains("one account at a time"), "{refusal}");
        assert!(store.add_pool_account("agy").is_err());
        assert!(store.pool_delete_refusal("agy").is_some());
        assert!(store.use_pool_account("agy").is_ok());
        assert_eq!(store.only_account_refusal("claude"), None);
        let email = crate::account_homes::account_email("agy", None);
        assert_eq!(email.as_deref(), Some("dev@example.com"));
        // A sign-in made in the tool itself is found too.
        let mut found = Store::default();
        found.adopt_defaults(|tool| {
            crate::account_homes::sign_in_state(tool, None).map(|state| state.identity)
        });
        assert_eq!(found.accounts.len(), 1);
        assert_eq!(found.accounts[0].origin, Some(AccountOrigin::Adopted));
    }

    #[cfg(any(target_os = "macos", windows))]
    #[test]
    fn copilot_enrollment_stores_only_the_verified_identity_in_definitions() {
        const TOKEN: &str = "github_pat_FIXTURE_ONLY";
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        save_verified_copilot_account(
            None,
            "github.com/fixture-user",
            TOKEN,
            |id, token, replace| {
                assert_eq!((id, token, replace), ("gh-2", TOKEN, false));
                Ok(())
            },
            |_| panic!("successful enrollment must keep the Keychain item"),
        )
        .unwrap();
        let store = load().unwrap();
        assert_eq!(
            store.accounts[0].sign_in_identity.as_deref(),
            Some("github.com/fixture-user")
        );
        assert!(!fs::read_to_string(path()).unwrap().contains(TOKEN));
        assert!(save_verified_copilot_account(
            Some("gh-2"),
            "github.com/different-user",
            TOKEN,
            |_, _, _| panic!("a different login must not replace the Keychain item"),
            |_| panic!("a different login must not remove the Keychain item"),
        )
        .is_err());
    }

    #[test]
    fn enrolling_before_refresh_keeps_an_existing_native_account_first() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let native = home.path().join(".grok");
        fs::create_dir(&native).unwrap();
        fs::write(native.join("auth.json"), r#"{"profile":{"key":"fixture"}}"#).unwrap();

        let added = enroll_pool_account("grok").unwrap();
        let store = load().unwrap();
        assert_eq!(store.accounts[0].id, "grok");
        assert_eq!(store.accounts[0].origin, Some(AccountOrigin::Adopted));
        assert_eq!(store.accounts[1], added);
        assert!(store.pool_delete_refusal("grok").is_some());
        assert!(store.pool_delete_refusal(&added.id).is_none());
    }

    fn ids(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| id.to_string()).collect()
    }

    fn pm_ids(store: &Store) -> (bool, Vec<&str>) {
        let (saved, list) = store.pm_list();
        (saved, list.iter().map(|e| e.id.as_str()).collect())
    }

    #[test]
    fn the_project_manager_list_starts_from_the_accounts_and_keeps_its_saved_order() {
        let mut store = store_with(&["claude", "codex"]);
        store.register_via("claude", "hermes", None).unwrap();
        // Never saved: each account's own environment, in the order registered.
        assert_eq!(pm_ids(&store), (false, vec!["claude", "codex"]));

        store
            .set_pm_list(&ids(&["codex", "claude:hermes"]))
            .unwrap();
        assert_eq!(pm_ids(&store), (true, vec!["codex", "claude:hermes"]));

        // A machine that saved no list writes none, and an older file reads as "never saved".
        let saved = serde_json::to_string(&store).unwrap();
        assert_eq!(serde_json::from_str::<Store>(&saved).unwrap(), store);
        let never = serde_json::to_string(&store_with(&["claude"])).unwrap();
        assert!(!never.contains("pm_environment_ids"), "{never}");
        assert!(serde_json::from_str::<Store>(&never)
            .unwrap()
            .pm_environment_ids
            .is_empty());
    }

    fn with_accounts(store: &mut Store, added: &[(&str, &str)]) {
        for (id, tool) in added {
            store.accounts.push(Account {
                id: id.to_string(),
                tool: tool.to_string(),
                name: id.to_string(),
                credential_home: Some(format!("/accounts/{id}")),
                added_at: None,
                origin: None,
                sign_in_identity: None,
                api_key_end: None,
                added_on_phone: None,
            });
        }
    }

    /// tools-and-accounts FR-020 and AC-015.
    #[test]
    fn the_accounts_have_one_order_made_from_the_two_saved_before() {
        let mut store = store_with(&["claude", "codex", "grok"]);
        with_accounts(&mut store, &[("claude-2", "claude"), ("codex-2", "codex")]);
        store.set_pm_list(&ids(&["codex", "claude"])).unwrap();
        let servers = ids(&["model-server-1"]);
        let before = store.clone();
        assert_eq!(
            store.account_order(&servers),
            ids(&[
                "codex",
                "codex-2",
                "claude",
                "claude-2",
                "grok",
                "model-server-1"
            ])
        );
        assert_eq!(store, before, "looking at the order saves nothing");
        assert_eq!(pm_ids(&store), (true, vec!["codex", "claude"]));

        // Accounts of different tools can stand between each other.
        let moved = ids(&[
            "claude-2",
            "codex",
            "model-server-1",
            "claude",
            "grok",
            "codex-2",
        ]);
        store.set_account_order(&moved, &servers).unwrap();
        assert_eq!(store.account_order(&servers), moved);
        assert_eq!(
            store.pm_environment_ids, before.pm_environment_ids,
            "what was saved before stays"
        );
        assert_eq!(pm_ids(&store), (true, vec!["claude", "codex", "grok"]));
        assert_eq!(
            store.accounts_without_extra_charge("claude"),
            ["claude-2", "claude"]
        );
        let content = serde_json::to_string(&store).unwrap();
        assert_eq!(serde_json::from_str::<Store>(&content).unwrap(), store);

        // One added later comes last, and one deleted leaves no hole.
        with_accounts(&mut store, &[("grok-2", "grok")]);
        store.delete_account("codex");
        assert_eq!(
            store.account_order(&[]),
            ids(&["claude-2", "claude", "grok", "codex-2", "grok-2"])
        );
    }

    #[test]
    fn the_project_manager_uses_the_accounts_from_the_top_across_tools() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let mut store = store_with(&["claude", "codex"]);
        with_accounts(&mut store, &[("claude-2", "claude")]);
        let places = |store: &Store| -> Vec<String> {
            crate::pm_registry::project_manager_places(store, "claude", &BTreeMap::new())
                .into_iter()
                .filter_map(|place| place.account)
                .collect()
        };
        assert_eq!(places(&store), ["claude", "claude-2", "codex"]);
        let moved = ids(&["claude-2", "codex", "claude"]);
        store.set_account_order(&moved, &[]).unwrap();
        assert_eq!(places(&store), moved);
    }

    /// tools-and-accounts FR-021 and AC-016.
    #[test]
    fn an_account_that_is_turned_off_starts_nothing_and_keeps_its_place() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let mut store = store_with(&["claude", "codex"]);
        with_accounts(&mut store, &[("claude-2", "claude")]);
        let servers = ids(&["model-server-1"]);
        let order = ids(&["codex", "claude", "claude-2", "model-server-1"]);
        store.set_account_order(&order, &servers).unwrap();
        let places = |store: &Store| -> Vec<String> {
            let used = store.used_by(&Default::default());
            crate::pm_registry::project_manager_places(&used, "claude", &BTreeMap::new())
                .into_iter()
                .filter_map(|place| place.account)
                .collect()
        };

        store.set_account_used("claude", false, &servers).unwrap();
        assert_eq!(places(&store), ["codex", "claude-2"]);
        assert!(!store.tool_is_off("claude"));
        store.set_account_used("claude-2", false, &servers).unwrap();
        assert!(store.tool_is_off("claude") && !store.tool_is_off("codex"));
        assert_eq!(places(&store), ["codex"]);
        let last = store.set_account_used("codex", false, &servers);
        assert!(last.unwrap_err().0.contains("Keep at least one"));
        store
            .set_account_used("model-server-1", false, &servers)
            .unwrap();
        assert!(store.set_account_used("gone", false, &servers).is_err());

        let content = serde_json::to_string(&store).unwrap();
        let mut store = serde_json::from_str::<Store>(&content).unwrap();
        assert_eq!(store.accounts_off.len(), 3);
        store.set_account_used("claude", true, &servers).unwrap();
        assert_eq!(places(&store), ["codex", "claude"]);
        assert_eq!(store.account_order(&servers), order);
    }

    /// The same before the person ever moved a row, which is when the Project
    /// Manager's list is made from the tools.
    #[test]
    fn turning_off_the_first_account_of_a_tool_leaves_its_others_to_the_project_manager() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let mut store = store_with(&["claude", "codex"]);
        with_accounts(&mut store, &[("claude-2", "claude"), ("codex-2", "codex")]);
        let places = |used: &Store| -> Vec<String> {
            crate::pm_registry::project_manager_places(used, "claude", &BTreeMap::new())
                .into_iter()
                .filter_map(|place| place.account)
                .collect()
        };
        store.set_account_used("claude", false, &[]).unwrap();
        assert_eq!(
            places(&store.used_by(&Default::default())),
            ["claude-2", "codex", "codex-2"]
        );

        // A project that uses only the second one of each.
        store.set_account_used("claude", true, &[]).unwrap();
        let prefs = crate::SchedulerPrefs {
            environments_off: Some(Default::default()),
            environments_known: Some(ids(&["claude-2", "codex-2"]).into_iter().collect()),
            ..Default::default()
        };
        assert_eq!(places(&store.used_by(&prefs)), ["claude-2", "codex-2"]);
    }

    /// tools-and-accounts FR-020 and FR-023: what is billed comes last, also
    /// for the Project Manager and before the accounts were ordered.
    #[test]
    fn an_api_key_comes_after_every_plan_until_the_person_moves_it() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        crate::bypass_notice::accept_in_claude_code(home.path());
        let mut store = store_with(&["claude", "codex"]);
        with_accounts(&mut store, &[("claude-2", "claude")]);
        let key = store
            .accounts
            .iter_mut()
            .find(|account| account.id == "claude-2")
            .unwrap();
        key.api_key_end = Some("1234".into());
        let shared = home.path().join(".claude");
        key.credential_home = Some(shared.to_string_lossy().into_owned());
        let places = |store: &Store| -> Vec<String> {
            crate::pm_registry::project_manager_places(store, "claude", &BTreeMap::new())
                .into_iter()
                .filter_map(|place| place.account)
                .collect()
        };
        assert_eq!(places(&store), ["claude", "codex", "claude-2"]);
        assert_eq!(places(&store), store.account_order(&[]));
        let moved = ids(&["claude", "claude-2", "codex"]);
        store.set_account_order(&moved, &[]).unwrap();
        assert_eq!(places(&store), moved);
    }

    /// tools-and-accounts FR-008 and AC-008.
    #[test]
    fn a_sign_in_that_is_billed_by_use_waits_until_the_person_chooses_it() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let sign_in = |by_key: bool| {
            let codex = home.path().join(".codex");
            std::fs::create_dir_all(&codex).unwrap();
            let auth = if by_key {
                r#"{"auth_mode":"apikey","OPENAI_API_KEY":"fixture"}"#
            } else {
                r#"{"tokens":{"refresh_token":"fixture"}}"#
            };
            std::fs::write(codex.join("auth.json"), auth).unwrap();
        };
        let waits = |store: &Store| !store.accounts_that_wait_for_paid_use().is_empty();
        let with_plan = |tools: &[&str]| {
            let mut store = store_with(tools);
            store.was_signed_in("claude");
            store
        };
        sign_in(true);

        // Alone it is the first in the order, and work starts on it as before.
        assert!(!waits(&store_with(&["codex"])));
        // So it is beside a tool nobody ever signed in to.
        assert!(!waits(&store_with(&["claude", "codex"])));
        // Beside a plan it is not, whichever was registered first.
        for tools in [["codex", "claude"], ["claude", "codex"]] {
            let mut store = with_plan(&tools);
            assert!(waits(&store) && store.tool_waits_for_a_yes("codex"));
            assert_eq!(store.account_order(&[]), ["claude", "codex"]);
            assert!(store.accounts_without_extra_charge("codex").is_empty());
            assert_eq!(store.accounts_not_used(), ["codex".to_string()].into());
            let only = store.set_account_used("claude", false, &[]).unwrap_err();
            assert!(only.0.contains("Keep at least one"), "it does not count");

            store.set_account_used("codex", true, &[]).unwrap();
            assert_eq!(store.accounts_without_extra_charge("codex"), ["codex"]);
            let content = serde_json::to_string(&store).unwrap();
            assert!(!waits(&serde_json::from_str(&content).unwrap()));
            store.set_account_used("codex", false, &[]).unwrap();
            store.accounts_off.clear();
            assert!(waits(&store), "turning it off takes the yes back");
        }

        // Put first by the person.
        let mut store = with_plan(&["claude", "codex"]);
        store
            .set_account_order(&ids(&["codex", "claude"]), &[])
            .unwrap();
        assert!(!waits(&store));

        // What is left after the plan is deleted was not chosen by that.
        let mut store = with_plan(&["claude", "codex"]);
        store.delete_account("claude");
        assert!(store.tool_waits_for_a_yes("codex"));
        assert_eq!(store.how_work_is_paid(), Some(WorkIsPaid::UseUnasked));
        store.set_account_used("codex", true, &[]).unwrap();
        assert!(!waits(&store));
        assert_eq!(store.how_work_is_paid(), Some(WorkIsPaid::Use));

        // A tool that takes no work by itself is no plan to wait for.
        assert!(!waits(&store_with(&["gh", "codex"])));
        let unasked = store_with(&["gh", "codex"]).how_work_is_paid();
        assert_eq!(unasked, Some(WorkIsPaid::UseUnasked));
        // Nor does one pay for the work that no tool in use here runs on.
        let mut unused = store_with(&["codex"]);
        unused.environments.clear();
        assert_eq!(unused.how_work_is_paid(), None);

        // Nor by leaving the plan out in one project.
        let mut store = with_plan(&["claude", "codex"]);
        let prefs = crate::SchedulerPrefs {
            environments_off: Some(Default::default()),
            sign_ins_off: ["claude".to_string()].into(),
            ..Default::default()
        };
        for used in [
            store.used_by(&prefs),
            store.clone().with_accounts_of(&prefs),
        ] {
            assert_eq!(used.accounts.len(), 1);
            assert!(used.tool_waits_for_a_yes("codex"));
        }
        // One turned off before gwt asked: the person left only this one on.
        store.accounts_off.insert("claude".into());
        assert!(!store.used_by(&prefs).tool_waits_for_a_yes("codex"));

        // Adding a plan and giving up changes nothing. Signed in, it is there.
        let mut store = store_with(&["codex"]);
        let plan = home.path().join("accounts/codex-2");
        std::fs::create_dir_all(&plan).unwrap();
        with_accounts(&mut store, &[("codex-2", "codex")]);
        store.accounts[1].credential_home = Some(plan.to_str().unwrap().into());
        assert!(
            waits(&store),
            "from before gwt kept it: it may have been one"
        );
        store.never_signed_in.insert("codex-2".into());
        assert!(!waits(&store));
        std::fs::write(
            plan.join("auth.json"),
            r#"{"tokens":{"refresh_token":"fixture"}}"#,
        )
        .unwrap();

        // An account of the same tool with a plan does not open it either.
        assert_eq!(store.accounts_without_extra_charge("codex"), ["codex-2"]);
        assert!(!store.tool_waits_for_a_yes("codex"));

        sign_in(false);
        assert!(!waits(&with_plan(&["claude", "codex"])));
        assert_eq!(
            store_with(&["codex"]).how_work_is_paid(),
            Some(WorkIsPaid::Plan)
        );
    }

    /// tools-and-accounts FR-051 and AC-057: an update alone gives no work to
    /// a Google account that was signed in before.
    #[test]
    fn a_google_account_found_outside_gwt_waits_until_the_person_turns_it_on() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        crate::antigravity_cli::tests::signed_in_with(&["gemini-4-hydrogen-high"]);
        // From before gwt looked who is signed in, and after it did.
        let unseen = store_with(&["agy"]);
        let mut found = unseen.clone();
        found.was_signed_in("agy");
        for mut store in [unseen, found] {
            assert!(store.tool_waits_for_a_yes("agy"), "also as the only one");
            assert_eq!(store.accounts_not_used(), ["agy".to_string()].into());
            assert_eq!(store.how_work_is_paid(), None);
            let by_hand = store.with_tool_chosen_by_hand("agy");
            assert!(!by_hand.tool_waits_for_a_yes("agy"));
            store
                .set_account_order(&ids(&["agy"]), &[])
                .expect("its own order");
            assert!(store.tool_waits_for_a_yes("agy"));

            store.set_account_used("agy", true, &[]).unwrap();
            assert!(!store.tool_waits_for_a_yes("agy"));
            assert_eq!(store.how_work_is_paid(), Some(WorkIsPaid::Plan));
        }
        // It keeps no other account waiting.
        let mut both = store_with(&["agy", "claude"]);
        both.was_signed_in("claude");
        assert_eq!(both.accounts_not_used(), ["agy".to_string()].into());

        // Signed in from gwt.
        assert!(waits_for_a_yes_reason("agy").contains("outside gwt"));
        mutate(|store| {
            store.was_signed_in("agy");
            Ok(())
        })
        .unwrap();
        let signed_out = gwt_agent::AntigravityAccount {
            signed_in: false,
            ..(*gwt_agent::antigravity_account().unwrap()).clone()
        };
        gwt_agent::save_antigravity_account(&signed_out).unwrap();
        account_to_sign_in("agy").unwrap();
        let store = load().unwrap();
        assert!(!store.tool_waits_for_a_yes("agy"));
        assert!(store.accounts_found_outside().is_empty());
    }

    #[test]
    fn an_order_that_misses_or_invents_an_account_is_refused() {
        let mut store = store_with(&["claude", "codex"]);
        let before = store.clone();
        for order in [
            ids(&["codex"]),
            ids(&["codex", "claude", "gone"]),
            ids(&["codex", "codex"]),
            ids(&[]),
        ] {
            let refused = store.set_account_order(&order, &[]).unwrap_err();
            assert!(refused.0.contains("changed meanwhile"), "{refused}");
        }
        assert_eq!(store, before);
    }

    #[test]
    fn the_screens_of_before_move_the_same_one_order() {
        let mut store = store_with(&["claude", "codex"]);
        with_accounts(&mut store, &[("claude-2", "claude")]);
        store
            .set_account_order(&ids(&["claude", "codex", "claude-2"]), &[])
            .unwrap();
        store.move_pool_account("claude-2", true).unwrap();
        assert_eq!(
            store.account_order(&[]),
            ids(&["claude-2", "codex", "claude"])
        );
        store.set_pm_list(&ids(&["codex", "claude"])).unwrap();
        assert_eq!(
            store.account_order(&[]),
            ids(&["codex", "claude-2", "claude"])
        );
        assert_eq!(pm_ids(&store), (true, vec!["codex", "claude"]));
    }

    #[test]
    fn the_last_project_manager_environment_cannot_be_removed() {
        let mut store = store_with(&["claude", "codex"]);
        store.set_pm_list(&ids(&["codex"])).unwrap();
        let before = store.clone();

        let empty = store.set_pm_list(&[]).unwrap_err();
        assert!(empty.0.contains("Keep at least one"), "{empty}");
        let gone = store.set_pm_list(&ids(&["codex", "gone"])).unwrap_err();
        assert!(gone.0.contains("no longer exists"), "{gone}");
        let twice = store.set_pm_list(&ids(&["codex", "codex"])).unwrap_err();
        assert!(twice.0.contains("more than once"), "{twice}");
        assert_eq!(store, before, "a refused save changes nothing");
    }

    #[test]
    fn deleting_an_account_or_environment_takes_it_off_the_project_manager_list() {
        let mut store = store_with(&["claude", "codex"]);
        store.register_via("claude", "hermes", None).unwrap();
        store
            .set_pm_list(&ids(&["claude:hermes", "codex"]))
            .unwrap();

        store.delete_environment("claude:hermes").unwrap();
        assert_eq!(pm_ids(&store), (true, vec!["codex"]));
        // Deleting the account behind the last entry is not stopped. The
        // list goes back to the one made from the remaining accounts.
        store.delete_account("codex");
        assert!(store.pm_environment_ids.is_empty());
        assert_eq!(pm_ids(&store), (false, vec!["claude"]));
    }

    #[test]
    fn downgrade_consent_belongs_to_one_member_and_one_environment() {
        let mut store = store_with(&["claude", "codex"]);
        let priority = serde_json::json!({
            "environment_ids": ["claude", "codex"],
            "downgrade_environment_ids": ["codex"],
            "reverted_to_project": false,
        });
        store
            .set_agent_list_with_downgrades("one", &ids(&["claude", "codex"]), &ids(&["codex"]))
            .unwrap();
        assert!(store
            .set_agent_list_with_downgrades("one", &ids(&["claude"]), &ids(&["codex"]))
            .is_err());
        store.set_agent_list("two", &ids(&["codex"])).unwrap();
        assert!(store.agent_priorities["two"]
            .downgrade_environment_ids
            .is_empty());
        assert_eq!(
            serde_json::to_value(&store.agent_priorities["one"]).unwrap(),
            priority
        );
        store.delete_account("codex");
        let saved = serde_json::to_value(&store.agent_priorities["one"]).unwrap();
        assert_eq!(saved["environment_ids"], serde_json::json!(["claude"]));
        assert!(saved.get("downgrade_environment_ids").is_none());
    }

    #[test]
    fn deleting_an_environment_updates_every_agent_and_marks_only_newly_empty_lists() {
        let mut store = store_with(&["claude", "codex"]);
        let via = store
            .register_via("claude", "hermes", None)
            .unwrap()
            .id
            .clone();
        store.set_agent_list("one", &ids(&[&via])).unwrap();
        store.set_agent_list("two", &ids(&["codex", &via])).unwrap();
        store.delete_environment(&via).unwrap();
        assert!(store.agent_priorities["one"].environment_ids.is_empty());
        assert!(store.agent_priorities["one"].reverted_to_project);
        assert_eq!(store.agent_priorities["two"].environment_ids, ["codex"]);
        assert!(!store.agent_priorities["two"].reverted_to_project);
        assert!(store.set_agent_list("one", &ids(&[&via])).is_err());

        store.delete_account("codex");
        assert!(store.agent_priorities["two"].environment_ids.is_empty());
        assert!(store.agent_priorities["two"].reverted_to_project);
        assert!(store.agent_priorities["one"].reverted_to_project);
        store.set_agent_list("one", &[]).unwrap();
        assert!(!store.agent_priorities.contains_key("one"));
    }

    #[test]
    fn a_tool_without_its_own_account_registers_nothing() {
        let mut store = Store::default();
        assert!(store.register_account("hermes").is_none());
        assert!(store.register_account("my-custom-agent").is_none());
        assert_eq!(store, Store::default());
    }

    #[test]
    fn an_account_can_be_registered_through_a_tool_that_reads_its_own_settings() {
        let mut store = store_with(&["claude"]);
        let environment = store
            .register_via("claude", "Hermes Agent", None)
            .expect("registers")
            .clone();

        assert_eq!(environment.name, "Claude Code 1 (via Hermes Agent)");
        assert_eq!(environment.via_tool, "hermes");
        assert_eq!(store.kind(&environment), EnvironmentKind::Via);
        // A different tool is a different environment of the same account.
        store
            .register_via("claude", "opencode", Some("  Claude on OpenCode "))
            .expect("second tool");
        assert_eq!(store.environments.len(), 3);
        assert_eq!(store.environments[2].name, "Claude on OpenCode");
    }

    #[test]
    fn registering_through_a_tool_is_refused_with_a_reason() {
        let mut store = store_with(&["claude", "codex"]);
        store.register_via("claude", "hermes", None).unwrap();

        let own = store.register_via("claude", "claude", None).unwrap_err();
        assert!(own.0.contains("already has its own environment"), "{own}");
        let other_account = store.register_via("claude", "codex", None).unwrap_err();
        assert!(other_account.0.contains("signs in to its own account"));
        let taken = store.register_via("codex", "hermes", None).unwrap_err();
        assert!(taken.0.contains("already registered"), "{taken}");
        let unknown = store.register_via("gone", "hermes", None).unwrap_err();
        assert!(unknown.0.contains("no longer registered"));
        assert_eq!(store.environments.len(), 3);
    }

    #[test]
    fn only_an_environment_registered_through_a_tool_can_be_deleted_on_its_own() {
        let mut store = store_with(&["claude"]);
        store.register_via("claude", "hermes", None).unwrap();

        let refusal = store.delete_environment("claude").unwrap_err();
        assert!(refusal.0.contains("deleted when the account is deleted"));
        store.delete_environment("claude:hermes").expect("deletes");
        assert_eq!(store.environments.len(), 1);
        assert_eq!(store.accounts.len(), 1, "the account stays");
        assert!(store.delete_environment("claude:hermes").is_err());
    }

    #[test]
    fn deleting_an_account_deletes_every_environment_that_uses_it() {
        let mut store = store_with(&["claude", "codex"]);
        store.register_via("claude", "hermes", None).unwrap();

        let deleted = store.delete_account("claude");
        assert_eq!(deleted, vec!["claude".to_string(), "claude:hermes".into()]);
        assert_eq!(store.accounts.len(), 1);
        assert_eq!(store.environments.len(), 1);
        assert_eq!(store.environments[0].id, "codex");
        assert!(store.delete_account("claude").is_empty());
    }

    #[test]
    fn runtime_options_are_editable_only_where_gwt_owns_them() {
        let mut store = store_with(&["claude"]);
        store.register_via("claude", "hermes", None).unwrap();
        let runtime = RuntimeOptions {
            model: Some("opus".into()),
            ..RuntimeOptions::default()
        };

        let saved = store
            .update_environment("claude", Some("Work"), Some(RuntimeOptions::default()))
            .expect("the account's own tool is editable");
        assert_eq!(saved.name, "Work");

        let refusal = store
            .update_environment("claude:hermes", None, Some(runtime))
            .unwrap_err();
        assert!(refusal.0.contains("its own settings file"), "{refusal}");
        // Renaming does not touch the tool's settings, so it is allowed.
        store
            .update_environment("claude:hermes", Some("Hermes"), None)
            .expect("rename");
        assert_eq!(store.environment("claude:hermes").unwrap().name, "Hermes");
        assert_eq!(
            store.environment("claude:hermes").unwrap().runtime,
            RuntimeOptions::default()
        );
    }

    #[test]
    fn an_empty_model_means_the_tool_default() {
        let mut store = store_with(&["codex"]);
        store.environments[0].runtime.model = Some("gpt-5.5".into());
        let runtime = RuntimeOptions {
            model: Some("   ".into()),
            ..RuntimeOptions::default()
        };
        let saved = store
            .update_environment("codex", None, Some(runtime))
            .unwrap();
        assert_eq!(saved.runtime.model, None);
    }

    #[test]
    fn old_account_definitions_and_pool_metadata_round_trip() {
        let mut account: Account =
            serde_json::from_str(r#"{"id":"codex","tool":"codex","name":"Codex 1"}"#).unwrap();
        assert_eq!(account.credential_home, None);
        assert_eq!(account.origin, None);
        assert_eq!(account.added_at, None);
        account.credential_home = Some("/accounts/codex/second".into());
        account.origin = Some(AccountOrigin::Added);
        account.added_at = Some(gwt_core::timestamp::UtcTimestamp::now());
        assert_eq!(
            serde_json::from_str::<Account>(&serde_json::to_string(&account).unwrap()).unwrap(),
            account
        );
    }

    #[test]
    fn adoption_uses_sign_in_evidence_and_keeps_one_environment_per_tool() {
        let mut store = Store::default();
        let probe = |tool: &str| match tool {
            "claude" | "codex" | "grok" => Some(None),
            "gh" => Some(Some("existing-user".to_string())),
            _ => None,
        };
        store.adopt_defaults(probe);
        store.adopt_defaults(probe);
        assert_eq!(store.accounts.len(), 4);
        assert_eq!(store.environments.len(), 4);
        assert_eq!(
            store.account("grok").unwrap().origin,
            Some(AccountOrigin::Adopted)
        );
        assert_eq!(
            store.account("gh").unwrap().sign_in_identity.as_deref(),
            Some("existing-user")
        );
        assert!(store.environment_for_tool("agy").is_none());
    }

    #[test]
    fn a_pool_keeps_its_environment_and_prefers_the_recorded_usable_account() {
        let mut store = store_with(&["codex"]);
        store.pm_environment_ids.push("codex".into());
        for id in ["second", "third"] {
            let mut account = store.account("codex").unwrap().clone();
            account.id = id.into();
            account.credential_home = Some(format!("/accounts/codex/{id}"));
            store.accounts.push(account);
        }
        let select = |store: &Store, previous, unavailable| {
            store
                .select_pool_account("codex", previous, |account| {
                    (account.id != unavailable).then(|| account.id.clone())
                })
                .map(|(_, id)| id)
        };
        assert_eq!(select(&store, None, "codex").as_deref(), Some("second"));
        assert_eq!(select(&store, Some("third"), "").as_deref(), Some("third"));
        assert_eq!(
            select(&store, Some("second"), "second").as_deref(),
            Some("third")
        );
        assert!(store.delete_account("codex").is_empty());
        assert_eq!(store.environment("codex").unwrap().account_id, "second");
        assert_eq!(store.pm_list().1.len(), 1);
        assert_eq!(select(&store, Some("codex"), "").as_deref(), Some("second"));
    }

    #[test]
    fn saved_definitions_round_trip_and_a_missing_file_reads_as_empty() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());

        assert_eq!(load().unwrap(), Store::default());
        assert!(!path().exists(), "reading creates nothing");

        let store = ensure_accounts(&["claude".into(), "hermes".into(), "Codex".into()]).unwrap();
        assert_eq!(store.accounts.len(), 2);
        assert_eq!(load().unwrap(), store);

        let (saved, ()) = mutate(|store| {
            store.register_via("codex", "opencode", None)?;
            Ok(())
        })
        .unwrap();
        assert_eq!(load().unwrap(), saved);
        // A refused change writes nothing.
        let before = fs::read(path()).unwrap();
        assert!(mutate(|store| Ok(store.delete_environment("codex")?)).is_err());
        assert_eq!(fs::read(path()).unwrap(), before);
        // Carrying over an already known setup rewrites nothing either.
        ensure_accounts(&["claude".into()]).unwrap();
        assert_eq!(fs::read(path()).unwrap(), before);
    }

    #[test]
    fn definitions_from_a_newer_gwt_are_not_overwritten() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        fs::create_dir_all(path().parent().unwrap()).unwrap();
        fs::write(
            path(),
            r#"{"schema_version":2,"accounts":[],"environments":[]}"#,
        )
        .unwrap();

        assert_eq!(load().unwrap_err().kind(), io::ErrorKind::InvalidData);
        assert!(ensure_accounts(&["claude".into()]).is_err());
    }
    #[test]
    fn an_environment_changes_only_what_it_sets() {
        let mut profile: crate::scheduler::SchedulerLaunchProfile =
            serde_json::from_value(serde_json::json!({"agent_id": "claude", "model": "opus"}))
                .unwrap();
        let untouched = profile.clone();

        apply_runtime(&mut profile, &RuntimeOptions::default(), false);
        assert_eq!(
            profile, untouched,
            "an unedited environment changes nothing"
        );

        let runtime = RuntimeOptions {
            model: Some("sonnet".into()),
            skip_permissions: true,
            fast_mode: true,
            ..RuntimeOptions::default()
        };
        apply_runtime(&mut profile, &runtime, false);
        assert_eq!(profile.model.as_deref(), Some("sonnet"));
        assert!(profile.skip_permissions && profile.fast_mode);

        let mut chosen = untouched.clone();
        apply_runtime(&mut chosen, &runtime, true);
        assert_eq!(chosen.model.as_deref(), Some("opus"), "the level chose it");
        assert!(chosen.skip_permissions && chosen.fast_mode);
    }

    /// Issue #9052 (model-capability-mapping AC-001, AC-003, AC-004): the
    /// Issue's level chooses the model, the reasoning step fits that model,
    /// and a model saved on the environment earlier changes nothing.
    #[test]
    fn an_issue_starts_with_the_model_of_its_level() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        mutate(|store| {
            for tool in ["claude", "codex", "grok"] {
                store.register_account(tool);
            }
            Ok(())
        })
        .unwrap();
        let start = |tool: &str, member: Option<&str>, work: serde_json::Value| {
            let mut prefs = crate::SchedulerPrefs::default();
            if work != serde_json::json!({}) {
                prefs
                    .set_issue_work_settings(
                        42,
                        serde_json::from_value(work).unwrap(),
                        crate::scheduler::WorkSettingsAuthor::Pm,
                    )
                    .unwrap();
            }
            let candidate = serde_json::from_value(serde_json::json!({
                "agent_id": tool, "agent_member_id": member, "model": "saved",
            }))
            .unwrap();
            let profile = candidate_as_started(&prefs, candidate, Some(42));
            (profile.model, profile.reasoning)
        };
        let started = |tool: &str, work: serde_json::Value| start(tool, Some("m"), work);
        let of =
            |model: &str, reasoning: &str| (Some(model.to_string()), Some(reasoning.to_string()));

        for (level, claude, codex) in [
            ("level_1", "sonnet", "gpt-6.1-terra"),
            ("level_2", "opus", "gpt-6.1-sol"),
            ("level_3", "fable", "gpt-6.3-astra"),
        ] {
            for (kind, reasoning) in [("implementation", "medium"), ("design", "high")] {
                let work = serde_json::json!({"level": level, "kind": kind});
                assert_eq!(
                    start("claude", Some("m"), work.clone()),
                    of(claude, reasoning)
                );
                assert_eq!(
                    start("codex", None, work),
                    of(codex, reasoning),
                    "a decided level holds for any candidate"
                );
            }
        }
        let max = |level: &str| serde_json::json!({"level": level, "reasoning": "max"});
        assert_eq!(started("claude", max("level_3")), of("fable", "max"));
        assert_eq!(
            started("claude", max("level_1")),
            of("sonnet", "high"),
            "the step fits the chosen model, not the saved one"
        );
        assert_eq!(
            started("grok", max("level_1")).0.as_deref(),
            Some("grok-4.7")
        );
        // Never chosen for work it has no model for, so it gets none.
        assert_eq!(started("grok", max("level_3")).0, None);
        // Nobody decided: an agent starts at the first values, and a saved
        // candidate that names no agent starts as it was saved.
        let nobody = || serde_json::json!({});
        assert_eq!(started("claude", nobody()), of("opus", "medium"));
        assert_eq!(
            start("claude", None, nobody()),
            (Some("saved".to_string()), None)
        );

        mutate(|store| {
            for environment in &mut store.environments {
                environment.runtime.model = Some("sonnet".into());
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(started("claude", max("level_3")), of("fable", "max"));
    }

    /// Issue #4777, agent-registry FR-042 / AC-028: two agents on one environment
    /// each start with their own speed; what the environment saved earlier
    /// reaches only an agent that has none. Permissions are not an agent's
    /// setting, so one an earlier version saved changes nothing.
    #[test]
    fn an_agents_own_speed_wins_over_its_environment_and_permissions_are_not_its_own() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        mutate(|store| {
            store.register_account("claude");
            store.environments[0].runtime = RuntimeOptions {
                model: None,
                skip_permissions: true,
                fast_mode: true,
                ..RuntimeOptions::default()
            };
            Ok(())
        })
        .unwrap();
        let member = |id: &str, traits: serde_json::Value| {
            serde_json::json!({
                "agent_member_id": id, "agent_id": "claude", "name": id, "enabled": true,
                "created_at": "2026-12-24T00:00:00Z", "traits": traits,
            })
        };
        let core = |skip: Option<bool>| -> crate::agent_registry::AgentProfileCore {
            serde_json::from_value(serde_json::json!({
                "agent_id": "claude", "model": null, "reasoning": null, "version": null,
                "fast_mode": false, "skip_permissions": skip,
            }))
            .unwrap()
        };
        let mut prefs = crate::SchedulerPrefs {
            agent_roster: Some(
                serde_json::from_value(serde_json::json!({
                    "schema_version": 1, "revision": 1, "members": [
                        member("own", serde_json::json!({"speed": "normal"})),
                        member("fast", serde_json::json!({"speed": "fast"})),
                        member("skips", serde_json::json!({})),
                        member("unset", serde_json::json!({})),
                    ],
                }))
                .unwrap(),
            ),
            agent_registry_profiles: [
                ("own".to_string(), core(Some(false))),
                ("skips".to_string(), core(Some(true))),
                ("unset".to_string(), core(None)),
            ]
            .into(),
            ..Default::default()
        };
        let level_3 = serde_json::from_value(serde_json::json!({"level": "level_3"})).unwrap();
        prefs
            .set_issue_work_settings(4777, level_3, crate::WorkSettingsAuthor::Pm)
            .unwrap();
        let started = |member: &str| {
            let profile = serde_json::from_value(
                serde_json::json!({"agent_id": "claude", "agent_member_id": member}),
            )
            .unwrap();
            let started = candidate_as_started(&prefs, profile, None);
            (started.skip_permissions, started.fast_mode)
        };

        assert_eq!(started("own"), (true, false), "the agent's speed wins");
        assert_eq!(
            started("unset"),
            (true, false),
            "a saved Fast mode is paid, so it waits for the user's word"
        );

        // What the launch really carries, not the profile on the way to it.
        let launch = |member: &str, issue: Option<u64>, row_skips: bool| {
            let row = serde_json::from_value(serde_json::json!({
                "agent_id": "claude", "agent_member_id": member,
                "skip_permissions": row_skips,
            }))
            .unwrap();
            let started = candidate_as_started(&prefs, row, issue);
            let mut wizard = crate::LaunchWizardState::open_with_previous_profile(
                crate::LaunchWizardContext {
                    selected_branch: crate::BranchListEntry {
                        name: "work/fixture".into(),
                        scope: crate::BranchScope::Local,
                        is_head: false,
                        upstream: None,
                        ahead: 0,
                        behind: 0,
                        last_commit_date: None,
                        cleanup_ready: true,
                        cleanup: Default::default(),
                        resume: crate::BranchResumeInfo::unavailable(),
                        start_work_eligibility: None,
                    },
                    normalized_branch_name: "work/fixture".into(),
                    worktree_path: Some(home.path().to_path_buf()),
                    quick_start_root: home.path().to_path_buf(),
                    live_sessions: vec![],
                    docker_context: None,
                    docker_service_status: gwt_docker::ComposeServiceStatus::NotFound,
                    linked_issue_number: issue,
                    linked_issue_kind: issue.map(|_| crate::LinkedIssueKind::Issue),
                    ultracode_supported: false,
                    claude_workflows_enabled: false,
                },
                vec![crate::AgentOption {
                    id: "claude".into(),
                    name: "Claude Code".into(),
                    available: true,
                    installed_version: None,
                    custom_agent: None,
                }],
                vec![],
                Some(started.into()),
            );
            wizard.use_profile_launch_preferences();
            let config = wizard.build_launch_config().unwrap();
            assert_eq!(config.linked_issue_number, issue);
            config
        };
        let skips = |member: &str, issue: Option<u64>, row_skips: bool| {
            launch(member, issue, row_skips)
                .args
                .contains(&"--dangerously-skip-permissions".to_string())
        };
        for environment_skips in [true, false] {
            mutate(|store| {
                store.environments[0].runtime.skip_permissions = environment_skips;
                Ok(())
            })
            .unwrap();
            for row_skips in [true, false] {
                for member in ["own", "skips", "unset"] {
                    assert_eq!(
                        skips(member, None, row_skips),
                        environment_skips || row_skips,
                        "{member}: {row_skips:?}"
                    );
                    // issue-auto-improve-monitor FR-029: work on an Issue never
                    // waits at a permission prompt.
                    assert!(
                        skips(member, Some(4777), row_skips),
                        "{member}: {row_skips:?}"
                    );
                }
            }
        }

        // Speed holds with and without a linked Issue. What the environment
        // saved earlier reaches only the agent that chose no speed.
        let is_fast = |member: &str, issue: Option<u64>| {
            let config = launch(member, issue, false);
            assert_eq!(
                config.fast_mode,
                config.args.iter().any(|arg| arg == "--settings"),
                "the launch arguments carry it: {:?}",
                config.args
            );
            config.fast_mode
        };
        // Fast mode is paid, so it also needs the user's word, and a model that
        // has it: Issue 4777 is Level 3, work without an Issue is not.
        for (environment_is_fast, allowed) in
            [(true, true), (false, true), (true, false), (false, false)]
        {
            mutate(|store| {
                store.environments[0].runtime.fast_mode = environment_is_fast;
                store.paid_speed_allowed = allowed;
                Ok(())
            })
            .unwrap();
            assert_eq!(is_fast("fast", Some(4777)), allowed);
            assert_eq!(is_fast("unset", Some(4777)), environment_is_fast && allowed);
            assert!(!is_fast("own", Some(4777)));
            for member in ["fast", "own", "unset"] {
                assert!(!is_fast(member, None), "{member}");
            }
        }
    }

    /// Issue #4777, runtime-environment-model FR-008: an environment no longer
    /// takes these three. A value saved earlier can only be cleared.
    #[test]
    fn an_environment_refuses_new_agent_settings_and_can_clear_saved_ones() {
        let mut store = store_with(&["claude"]);
        let on = RuntimeOptions {
            model: Some("opus".into()),
            skip_permissions: true,
            fast_mode: true,
            ..RuntimeOptions::default()
        };
        let model_only = |model: &str| RuntimeOptions {
            model: Some(model.into()),
            ..RuntimeOptions::default()
        };
        for new in [on.clone(), model_only("opus")] {
            let refusal = store
                .update_environment("claude", None, Some(new))
                .unwrap_err();
            assert!(refusal.0.contains("choose Model and Speed"), "{refusal}");
            // Agents offer no Permissions (agent-registry FR-042).
            assert!(!refusal.0.contains("choose Permissions"), "{refusal}");
            assert_eq!(
                store.environment("claude").unwrap().runtime,
                RuntimeOptions::default()
            );
        }

        store.environments[0].runtime = on.clone();
        store
            .update_environment("claude", None, Some(model_only("sonnet")))
            .expect_err("a saved model cannot be replaced");
        let docker = RuntimeOptions {
            runtime_target: Some(gwt_agent::LaunchRuntimeTarget::Docker),
            ..on
        };
        let saved = store
            .update_environment("claude", None, Some(docker.clone()))
            .expect("changing where it runs keeps what was saved");
        assert_eq!(saved.runtime, docker);
        let cleared = store
            .update_environment("claude", None, Some(RuntimeOptions::default()))
            .unwrap();
        assert_eq!(cleared.runtime, RuntimeOptions::default());
    }

    /// Issue #4777, runtime-environment-model FR-024: where a session runs and
    /// the Windows shell belong to the environment. The agent's own Runtime wins
    /// over it, and an environment nobody edited changes no launch.
    #[test]
    fn where_an_environment_runs_reaches_the_launch_arguments() {
        use gwt_agent::{LaunchRuntimeTarget::*, WindowsShellKind::*};
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        mutate(|store| {
            store.register_account("claude");
            Ok(())
        })
        .unwrap();
        let save = |runtime: serde_json::Value| {
            let runtime = serde_json::from_value(runtime).unwrap();
            mutate(|store| {
                store.update_environment("claude", None, Some(runtime))?;
                Ok(())
            })
            .unwrap();
        };
        let prefs = crate::SchedulerPrefs {
            agent_registry_profiles: [(
                "own".to_string(),
                serde_json::from_value(serde_json::json!({
                    "agent_id": "claude", "model": null, "reasoning": null, "version": null,
                    "fast_mode": false, "runtime_target": "Host",
                }))
                .unwrap(),
            )]
            .into(),
            ..Default::default()
        };
        let started = |member: &str, saved: &str| {
            let candidate = serde_json::from_value(serde_json::json!({
                "agent_id": "claude", "agent_member_id": member, "runtime_target": saved,
                "docker_service": "app", "windows_shell": "command_prompt",
            }))
            .unwrap();
            let started = candidate_as_started(&prefs, candidate, None);
            assert_eq!(started.docker_service.as_deref(), Some("app"));
            (started.runtime_target, started.windows_shell)
        };

        save(serde_json::json!({}));
        assert_eq!(
            started("unset", "Docker"),
            (Docker, Some(CommandPrompt)),
            "nothing set on the environment"
        );
        save(serde_json::json!({"runtime_target": "Docker", "windows_shell": "power_shell_7"}));
        assert_eq!(
            started("unset", "Host"),
            (Docker, Some(PowerShell7)),
            "the environment decides"
        );
        assert_eq!(
            started("own", "Host").0,
            Host,
            "the agent's own Runtime wins"
        );
        // FR-042: what the project chose wins over both, and is what its
        // settings show.
        let list = [crate::scheduler::ProjectExecutionEnvironment {
            environment_id: "claude".into(),
            tool: "claude".into(),
            ..Default::default()
        }];
        let store = load().unwrap();
        assert_eq!(prefs.where_tasks_run(&store, &list), Some(Docker));
        let prefs = crate::SchedulerPrefs {
            runs_on: Some(Host),
            ..prefs.clone()
        };
        assert_eq!(prefs.where_tasks_run(&store, &list), Some(Host));
        let candidate = serde_json::from_value(serde_json::json!({
            "agent_id": "claude", "runtime_target": "Docker",
        }))
        .unwrap();
        assert_eq!(
            candidate_as_started(&prefs, candidate, None).runtime_target,
            Host
        );
    }

    /// Issue #4777: a tool that reads its own settings still runs where gwt
    /// starts it, so only its model and mode stay in its own file.
    #[test]
    fn where_it_runs_is_editable_for_a_tool_that_reads_its_own_settings() {
        let mut store = store_with(&["claude"]);
        store.register_via("claude", "hermes", None).unwrap();
        let docker: RuntimeOptions =
            serde_json::from_value(serde_json::json!({"runtime_target": "Docker"})).unwrap();
        let saved = store
            .update_environment("claude:hermes", None, Some(docker.clone()))
            .expect("where it runs is gwt's own option");
        assert_eq!(saved.runtime, docker);
        let with_model = RuntimeOptions {
            model: Some("opus".into()),
            ..docker.clone()
        };
        let refusal = store
            .update_environment("claude:hermes", None, Some(with_model))
            .unwrap_err();
        assert!(refusal.0.contains("its own settings file"), "{refusal}");
        assert_eq!(store.environment("claude:hermes").unwrap().runtime, docker);
    }

    /// Issue #4777 AC-046 (2026-11-09): Fast mode saved on an environment has to
    /// reach the arguments of the tool that runs there, and only that tool's.
    #[test]
    fn environment_fast_mode_reaches_each_tools_launch_arguments() {
        let started = |agent_id: &str, speed: &str| {
            let mut profile: crate::scheduler::SchedulerLaunchProfile = serde_json::from_value(
                serde_json::json!({"agent_id": agent_id, "codex_speed": speed}),
            )
            .unwrap();
            let runtime = RuntimeOptions {
                fast_mode: true,
                ..RuntimeOptions::default()
            };
            apply_runtime(&mut profile, &runtime, false);
            gwt_agent::AgentLaunchBuilder::new(gwt_agent::resolve_agent_id(agent_id).unwrap())
                .fast_mode(profile.fast_mode)
                .codex_speed(profile.codex_speed)
                .build()
        };

        let codex = started("codex", "off");
        assert!(
            codex.args.iter().any(|arg| arg == "service_tier=fast"),
            "Codex must start with the saved Fast mode: {:?}",
            codex.args
        );
        let ultrafast = started("codex", "ultrafast");
        assert!(ultrafast
            .args
            .iter()
            .any(|arg| arg == "service_tier=ultrafast"));

        let claude = started("claude", "off");
        assert!(claude.fast_mode);
        assert_eq!(claude.codex_speed, gwt_agent::CodexSpeed::Off);
        assert!(!claude
            .args
            .iter()
            .any(|arg| arg.starts_with("service_tier=")));
    }

    #[test]
    fn a_candidate_runs_on_the_environment_its_project_lists() {
        let mut store = store_with(&["claude"]);
        store.register_via("claude", "hermes", None).unwrap();
        let list = vec![crate::scheduler::ProjectExecutionEnvironment {
            environment_id: "gone".into(),
            tool: "hermes".into(),
            ..Default::default()
        }];

        let unsaved = environment_for_candidate(&store, &[], "Hermes Agent").unwrap();
        assert_eq!(unsaved.id, "claude:hermes");
        assert!(
            environment_for_candidate(&store, &list, "hermes").is_none(),
            "a listed environment that was deleted applies nothing"
        );
        assert_eq!(
            environment_for_candidate(&store, &list, "claude")
                .unwrap()
                .id,
            "claude"
        );
        assert!(environment_for_candidate(&store, &[], "codex").is_none());
    }

    /// launch-profile-candidate-pool FR-4153: the file, the line and what is
    /// wrong are named, and never what the file says.
    #[test]
    fn a_mistake_in_a_tools_settings_file_is_named_without_its_text() {
        let home = tempfile::tempdir().unwrap();
        let write = |file: &str, text: &str| {
            let path = home.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        let problem = |tool: &str| read_tool_settings_problem(tool, home.path());
        assert_eq!(problem("codex"), None, "no file is no mistake");
        write(".codex/config.toml", "model = \"x\"\n");
        write(".claude/settings.json", "{}");
        write(".hermes/config.yaml", "model:\n  default: x\n");
        for tool in ["codex", "claude", "hermes", "opencode"] {
            assert_eq!(problem(tool), None, "{tool}");
        }
        write(".codex/config.toml", "model = \"x\"\nkey = secret-value\n");
        write(".claude/settings.json", "{\n\"a\": 1,\n}");
        write(".hermes/config.yaml", "model: x\nkey: [secret-value\n");
        for (tool, file) in [
            ("codex", ".codex/config.toml"),
            ("claude", ".claude/settings.json"),
            ("hermes", ".hermes/config.yaml"),
        ] {
            let found = problem(tool).expect(tool);
            assert!(found.path.ends_with(file), "{found:?}");
            assert!(found.line.is_some_and(|line| line >= 2), "{found:?}");
            assert!(!found.reason.contains("secret-value"));
        }
        assert_eq!(problem("codex").unwrap().line, Some(2));
        write(".claude/settings.json", "\n");
        assert_eq!(problem("claude"), None);
    }

    #[test]
    fn tool_settings_are_read_from_the_tools_own_file() {
        let home = tempfile::tempdir().unwrap();
        let write = |relative: &str, body: &str| {
            let path = home.path().join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, body).unwrap();
        };
        let values = |tool: &str| -> Vec<(String, String)> {
            read_tool_settings(tool, home.path())
                .values
                .into_iter()
                .map(|setting| (setting.label, setting.value))
                .collect()
        };
        let pair = |provider: &str, model: &str| {
            vec![
                ("Provider".to_string(), provider.to_string()),
                ("Model".to_string(), model.to_string()),
            ]
        };

        // Nothing is guessed before the tool has a settings file.
        let missing = read_tool_settings("hermes", home.path());
        assert!(missing.values.is_empty());
        assert!(missing.path.unwrap().ends_with("config.yaml"));

        write(
            ".hermes/config.yaml",
            "model:\n  provider: zai\n  default: glm-4.6\n",
        );
        assert_eq!(values("hermes"), pair("zai", "glm-4.6"));
        write(
            ".config/opencode/opencode.json",
            r#"{"model":"anthropic/claude-sonnet"}"#,
        );
        assert_eq!(values("opencode"), pair("anthropic", "claude-sonnet"));
        write(
            ".openclaw/openclaw.json",
            r#"{"agents":{"defaults":{"model":{"primary":"openai/gpt-6"}}}}"#,
        );
        assert_eq!(values("openclaw"), pair("openai", "gpt-6"));

        write(".config/opencode/opencode.json", "not json");
        assert!(values("opencode").is_empty());
        assert_eq!(
            read_tool_settings("claude", home.path()),
            ToolSettings::default()
        );
    }

    #[test]
    fn an_unsaved_project_list_is_what_the_project_launches_today() {
        let mut store = store_with(&["claude"]);
        store.register_via("claude", "hermes", None).unwrap();
        let candidate = |agent: &str| -> crate::scheduler::SchedulerLaunchProfile {
            serde_json::from_value(serde_json::json!({ "agent_id": agent })).unwrap()
        };
        let mut prefs = crate::scheduler::SchedulerPrefs::default();
        prefs.set_launch_profile_pool(vec![
            candidate("hermes"),
            candidate("claude"),
            candidate("my-custom-agent"),
        ]);
        let ids = |prefs: &crate::scheduler::SchedulerPrefs| {
            let (saved, list) = project_list(&store, prefs);
            let ids: Vec<_> = list.into_iter().map(|entry| entry.environment_id).collect();
            (saved, ids)
        };

        // The custom tool has no environment yet and keeps its place.
        assert_eq!(
            ids(&prefs),
            (
                false,
                vec![
                    "claude:hermes".to_string(),
                    "claude".into(),
                    "my-custom-agent".into()
                ]
            )
        );
        prefs.execution_environments = vec![crate::scheduler::ProjectExecutionEnvironment {
            environment_id: "claude".into(),
            tool: "claude".into(),
            ..Default::default()
        }];
        assert_eq!(ids(&prefs), (true, vec!["claude".to_string()]));
    }

    #[test]
    fn a_second_sign_in_of_the_same_account_is_known_until_it_was_used() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let signed_in = |account: &Account, workspace: &str| {
            let folder = std::path::Path::new(account.credential_home.as_deref().unwrap());
            let auth = serde_json::json!({
                "tokens": {"account_id": workspace, "refresh_token": account.id}
            });
            std::fs::write(folder.join("auth.json"), auth.to_string()).unwrap();
        };
        let (store, [first, same, other]) = mutate(|store| {
            store.register_account("codex");
            Ok([
                store.add_pool_account("codex")?,
                store.add_pool_account("codex")?,
                store.add_pool_account("codex")?,
            ])
        })
        .unwrap();
        assert_eq!(store.already_added(&same.id), None, "nobody signed in yet");
        signed_in(&first, "workspace-a");
        mutate(|_| Ok(())).unwrap();
        signed_in(&same, "workspace-a");
        signed_in(&other, "workspace-b");
        let store = load().unwrap();
        let kept = |id: &str| store.already_added(id).map(|account| account.id.as_str());
        assert_eq!(kept(&same.id), Some(first.id.as_str()));
        assert_eq!(
            kept(&other.id),
            None,
            "another workspace has its own limits"
        );
        assert_eq!(kept(&first.id), None, "it was here before");
        // Who has two rows of one account from before keeps both.
        let (store, ()) = mutate(|_| Ok(())).unwrap();
        assert_eq!(store.already_added(&same.id), None);
    }
}
