//! The keys of other companies where work goes to one tool or the next
//! (tools-and-accounts FR-042 to FR-046).
//!
//! Claude Code or Codex runs on such a key, but its models, its limits and who
//! gets the work differ. So each company counts as a tool of its own there,
//! named by [`OtherCompany::tool`]. Nothing of this is saved: it is read from
//! the keys each time.

use std::path::Path;

use gwt_agent::{model_connection::OtherCompany, AgentId, Session};
use gwt_core::timestamp::UtcTimestamp;

use super::{
    local_models,
    model_servers::{self, ModelServer},
    Account, AccountOrigin, ExecutionEnvironment, RuntimeOptions, Store,
};
use crate::agent_names::Proficiency;

impl ModelServer {
    /// The model gwt starts work of `level` with: the one the person chose
    /// where it is of that level, else the first the company lists that is.
    pub(crate) fn model_at(&self, level: Proficiency) -> Option<&str> {
        let listed = self.models.iter().flatten();
        at_level(self.model.iter().chain(listed), level)
    }

    /// The models gwt starts work with by itself, weakest first. None for a
    /// key whose models are all unknown to the table, and for a local model
    /// that the person keeps for what they start themselves.
    pub fn models_by_itself(&self) -> Vec<String> {
        if self.is_local() {
            let ready = self.takes_work_by_itself() && self.not_ready().is_none();
            return self.model.iter().filter(|_| ready).cloned().collect();
        }
        if self.other_company().is_none() {
            return Vec::new();
        }
        models_by_itself(self.model.iter().chain(self.models.iter().flatten()))
    }

    /// Whether it lists `model`, or the person chose it.
    fn offers(&self, model: &str) -> bool {
        self.model.as_deref() == Some(model)
            || self.models.iter().flatten().any(|listed| listed == model)
    }
}

fn at_level<'a>(
    mut models: impl Iterator<Item = &'a String>,
    level: Proficiency,
) -> Option<&'a str> {
    let level_of = crate::launch_wizard::model_ranks::level_of_model;
    let found = models.find(|model| level_of(model) == Some(level));
    found.map(String::as_str)
}

/// Those of `models` that gwt starts work with by itself, weakest first.
pub fn models_by_itself<'a>(models: impl Iterator<Item = &'a String> + Clone) -> Vec<String> {
    let levels = [
        Proficiency::Level1,
        Proficiency::Level2,
        Proficiency::Level3,
    ];
    let found = levels
        .into_iter()
        .filter_map(|level| at_level(models.clone(), level));
    found.map(Into::into).collect()
}

/// The keys and local models work can start with by itself, in the order they
/// were added.
fn in_use() -> Vec<ModelServer> {
    let servers = model_servers::list().unwrap_or_else(|error| {
        tracing::warn!(%error, "the keys of other companies could not be read");
        Vec::new()
    });
    let usable =
        |server: &ModelServer| server.takes_work_by_itself() && server.not_ready().is_none();
    servers.into_iter().filter(usable).collect()
}

/// The ids of what a project can choose next to the accounts of the tools:
/// every key of another company, also one that waits for the person's word
/// before it takes work, and the local models that take work by themselves.
pub fn keys() -> Vec<String> {
    let servers = model_servers::list().unwrap_or_default();
    let offered = servers.into_iter().filter(|server| {
        server.other_company().is_some() || (server.is_local() && server.takes_work_by_itself())
    });
    offered.map(|server| server.id).collect()
}

/// The model of `company` for work of `level`, on any key of it.
pub(crate) fn model_for(company: OtherCompany, level: Proficiency) -> Option<String> {
    let servers = in_use();
    let mut own = servers
        .iter()
        .filter(|server| server.other_company() == Some(company));
    own.find_map(|server| server.model_at(level))
        .map(Into::into)
}

/// The tool Claude Code or Codex works for when it starts with `model`, a name
/// only another company has or the id of a local model. Every other launch is
/// of the tool itself.
pub fn tool_of(agent_id: &str, model: Option<&str>) -> String {
    if let Some(local) = model.filter(|model| local_models::is_local_model(model)) {
        return local.to_owned();
    }
    company_of(agent_id, model)
        .map_or_else(|| agent_id.to_owned(), |company| company.tool().to_owned())
}

/// The same for work of the past, whatever became of its key. It asks no file,
/// so whole histories can be read through it.
pub(crate) fn tool_that_worked(agent_id: &str, model: Option<&str>) -> String {
    by_name(agent_id, model)
        .map_or_else(|| agent_id.to_owned(), |company| company.tool().to_owned())
}

/// The company whose models are named like `model`, where Claude Code or Codex
/// ran with it: their own makers have none of these.
fn by_name(agent_id: &str, model: Option<&str>) -> Option<OtherCompany> {
    let agent = gwt_agent::resolve_agent_id(agent_id)?;
    if !matches!(agent, AgentId::ClaudeCode | AgentId::Codex) {
        return None;
    }
    let model = model?.trim().to_ascii_lowercase();
    OtherCompany::ALL.into_iter().find(|company| {
        let series: &[&str] = match company {
            OtherCompany::ZAi => &["glm-"],
            OtherCompany::DeepSeek => &["deepseek-"],
            OtherCompany::Moonshot => &["kimi-", "moonshot-"],
        };
        series.iter().any(|name| model.starts_with(name))
    })
}

/// The company whose key a launch of `agent_id` with `model` needs.
pub(crate) fn company_of(agent_id: &str, model: Option<&str>) -> Option<OtherCompany> {
    company_among(&in_use(), agent_id, model)
}

/// The same, also where no key of the company is in use, or none is left.
pub(crate) fn registered_for(agent_id: &str, model: Option<&str>) -> Option<OtherCompany> {
    let servers = model_servers::list().unwrap_or_default();
    company_among(&servers, agent_id, model).or_else(|| by_name(agent_id, model))
}

fn company_among(
    servers: &[ModelServer],
    agent_id: &str,
    model: Option<&str>,
) -> Option<OtherCompany> {
    let model = model?;
    let agent = gwt_agent::resolve_agent_id(agent_id)?;
    let runs = |server: &&ModelServer| {
        let mut tools = server.tools().into_iter();
        tools.any(|tool| gwt_agent::resolve_agent_id(tool).as_ref() == Some(&agent))
    };
    servers
        .iter()
        .filter(|server| server.other_company().is_some())
        .filter(runs)
        .find(|server| server.offers(model))
        .and_then(ModelServer::other_company)
}

/// The company whose key `session` runs on.
pub fn company_of_session(session: &Session) -> Option<OtherCompany> {
    let account = session.execution_account.as_ref()?;
    if !account.is_model_server() {
        return None;
    }
    let servers = model_servers::list().ok()?;
    let server = servers
        .iter()
        .find(|server| server.id == account.account_id);
    server.and_then(ModelServer::other_company)
}

/// The tool whose limits `session` uses, and which its work leaves when it
/// goes on elsewhere.
pub fn tool_of_session(session: &Session) -> String {
    let account = session.execution_account.as_ref();
    let own = || session.agent_id.command().to_owned();
    let Some(account) = account.filter(|account| account.is_model_server()) else {
        return own();
    };
    let servers = model_servers::list().unwrap_or_default();
    let server = servers
        .iter()
        .find(|server| server.id == account.account_id);
    match server {
        Some(server) if server.is_local() => server.id.clone(),
        server => server
            .and_then(ModelServer::other_company)
            .map_or_else(own, |company| company.tool().to_owned()),
    }
}

/// The key or the local model a launch that nobody started by hand takes for
/// `model`, or `None` where that is a model of the tool's own maker.
pub(crate) fn key_for_launch(
    agent_id: &str,
    model: Option<&str>,
    project_root: Option<&Path>,
) -> Option<String> {
    let local = model.filter(|model| local_models::is_local_model(model));
    let company = match local {
        Some(_) => None,
        None => Some(company_of(agent_id, model)?),
    };
    let store = super::load_for_work().ok()?;
    let store = match project_root {
        Some(root) => store.for_project(root).ok()?,
        None => store.without_accounts_off(),
    };
    let Some(company) = company else {
        return store.account(local?).map(|account| account.id.clone());
    };
    let kept = crate::usage_reading::kept_for_project_managers(company.tool());
    let (id, ()) = crate::account_turns::take(company.tool(), |last| {
        let next = crate::usage_reading::account_for_work(
            &crate::usage_reading::accounts(),
            &store,
            company.tool(),
            model.unwrap_or_default(),
            &kept,
            last,
            UtcTimestamp::now(),
        );
        (next.id.to_owned(), ())
    });
    store.account(&id).map(|account| account.id.clone())
}

/// Says that work went on with another tool. A model of another company is
/// named with whose it is: from here on the work is sent there.
pub(crate) fn switch_notice(before: &str, now: &str) -> String {
    let name = |tool: &str| match OtherCompany::from_tool(tool) {
        Some(company) => company.full_name(),
        None if local_models::is_local_model(tool) => local_models::name(tool),
        None => tool.to_owned(),
    };
    let notice = format!(
        "gwt switched the tool from {} to {}",
        name(before),
        name(now)
    );
    match OtherCompany::from_tool(now) {
        Some(company) => format!(
            "{notice}. The work goes on in a new conversation with a model of {}, which receives what this task sends",
            company.name()
        ),
        None => notice,
    }
}

/// The tool that runs on the keys of other companies here: the first of
/// Claude Code and Codex this computer has.
pub fn runner(store: &Store) -> &'static str {
    let has = |tool: &&str| store.accounts.iter().any(|account| account.tool == *tool);
    ["claude", "codex"]
        .into_iter()
        .find(has)
        .unwrap_or("claude")
}

/// What has to be installed and set up for `tool` to start: itself, or what
/// runs on the key of a company or on a local model.
pub fn started_tool<'a>(store: &Store, tool: &'a str) -> &'a str {
    match OtherCompany::from_tool(tool) {
        Some(_) => runner(store),
        None if local_models::is_local_model(tool) => local_models::runner(store, tool),
        None => tool,
    }
}

/// [`started_tool`] by the accounts this computer has now.
pub(crate) fn started_now(tool: &str) -> String {
    if !local_models::runs_on_a_server(tool) {
        return tool.to_owned();
    }
    let store = super::load().unwrap_or_default();
    started_tool(&store, tool).to_owned()
}

/// When the person last did something for a key of the company `tool` stands
/// for, `None` for a tool of its own and where nobody knows.
pub(crate) fn changed_at(tool: &str) -> Option<UtcTimestamp> {
    let company = OtherCompany::from_tool(tool)?;
    let servers = model_servers::list().ok()?;
    let own = servers
        .iter()
        .filter(|server| server.other_company() == Some(company));
    own.filter_map(|server| UtcTimestamp::parse_rfc3339(server.changed_at.as_deref()?))
        .max()
}

impl Store {
    /// The same accounts, and the keys of other companies and the local models
    /// that take work.
    pub(super) fn with_companies(mut self) -> Self {
        for server in in_use() {
            let (tool, name) = match server.other_company() {
                Some(company) => (company.tool().to_owned(), company.full_name()),
                None => (server.id.clone(), local_models::name(&server.id)),
            };
            if self.environment_for_tool(&tool).is_none() {
                self.environments.push(ExecutionEnvironment {
                    id: tool.clone(),
                    name,
                    account_id: server.id.clone(),
                    via_tool: tool.clone(),
                    runtime: RuntimeOptions::default(),
                });
            }
            self.accounts.push(Account {
                // The key is that of the server, not one of a tool's maker.
                api_key_end: None,
                id: server.id,
                tool,
                name: server.name,
                credential_home: None,
                added_at: None,
                origin: Some(AccountOrigin::Added),
                sign_in_identity: None,
            });
        }
        self.sort_accounts();
        self
    }
}

#[cfg(test)]
pub(crate) mod tests;
