//! Local models where work goes to one tool or the next (tools-and-accounts
//! FR-057 to FR-059).
//!
//! Claude Code or Codex runs on them, but the model, its strength and who gets
//! the work differ. So each local model counts as a tool of its own there, like
//! the key of another company. The tool is named by the id of the server.
//!
//! A server can offer any name, also one that Claude Code or Codex has itself.
//! Therefore a launch that waits for its account carries the id of the server
//! where its model goes, and the model takes that place when it is connected.

use super::{
    model_servers::{self, ModelServer},
    Store,
};
use crate::{agent_names::Proficiency, scheduler::SchedulerPrefs, work_results::last_starts};
use std::path::Path;

/// Whether `tool` is a local model, also one that was deleted since.
pub fn is_local_model(tool: &str) -> bool {
    model_servers::is_server(tool.trim())
}

/// Whether Claude Code or Codex works for `tool` on a server that is not their
/// maker's: a local model or the key of another company.
pub fn runs_on_a_server(tool: &str) -> bool {
    is_local_model(tool) || gwt_agent::model_connection::OtherCompany::from_tool(tool).is_some()
}

/// Whether `id` is a local model of this computer now, also one that starts
/// nothing by itself. The key of a company has an id of the same kind.
pub(crate) fn is_here(id: &str) -> bool {
    is_local_model(id) && server(id).is_some()
}

/// Whether `session` runs on a local model. What was said there is told to no
/// one else. One on the key of a company that was deleted since counts too:
/// nothing says any more that it is not one.
pub fn runs(session: &gwt_agent::Session) -> bool {
    let account = session.execution_account.as_ref();
    account.is_some_and(|account| account.is_model_server())
        && super::companies::company_of_session(session).is_none()
}

/// Whether interrupted work goes on in its conversation on a local model,
/// whatever was drawn for its next start (tools-and-accounts FR-059). What the
/// person gave it stays there. What gwt gave it stays while the model takes such
/// work; one that is stopped or turned off must not keep the work waiting.
pub fn goes_on(
    session: &gwt_agent::Session,
    project_root: &Path,
    issue_number: u64,
    prefs: &SchedulerPrefs,
) -> bool {
    if !runs(session) {
        return false;
    }
    let Some(tool) = (session.execution_account.as_ref()).map(|on| on.account_id.as_str()) else {
        return false;
    };
    match last_starts(project_root, issue_number) {
        Some(last) if last.tool == tool && last.by_hand => {
            !named_another(prefs, issue_number, tool, &last.at)
        }
        Some(last) if last.tool == tool => {
            let work = prefs.issue_work_settings(issue_number);
            work.tool.is_none_or(|named| named == tool)
                && matches!(offer_in(prefs, tool, work.level), Offer::Model(_))
        }
        // It went on with another tool since.
        Some(last) if last.before.iter().any(|before| before == tool) => false,
        // Earlier releases wrote such a start, always one by hand, down as one
        // of the tool that ran on it.
        _ => {
            let since = session.created_at.to_rfc3339();
            is_here(tool) && !named_another(prefs, issue_number, tool, &since)
        }
    }
}

/// Whether somebody named another tool than `tool` for an Issue after `since`.
fn named_another(prefs: &SchedulerPrefs, issue_number: u64, tool: &str, since: &str) -> bool {
    use gwt_core::timestamp::UtcTimestamp;
    let view = prefs.issue_work_view(issue_number);
    let named = view.settings.tool.is_some_and(|named| named != tool);
    named
        && view
            .decided_at
            .is_some_and(|at| UtcTimestamp::parse_rfc3339(&at) > UtcTimestamp::parse_rfc3339(since))
}

/// What a local model has for a project's work of one level.
fn offer_in(prefs: &SchedulerPrefs, tool: &str, level: Proficiency) -> Offer {
    use gwt_agent::LaunchRuntimeTarget::Docker;
    let takes = |store: Store| {
        !store.accounts_off.contains(tool)
            && prefs.where_tasks_run(&store, &prefs.execution_environments) != Some(Docker)
    };
    if prefs.uses_sign_in(tool) && super::load().is_ok_and(takes) {
        offer(tool, level)
    } else {
        Offer::Nothing
    }
}

/// The local model where the person put the work of an Issue. gwt starts it
/// nowhere else by itself, also not in a new conversation (tools-and-accounts
/// FR-059), until somebody names another tool for the Issue.
pub fn kept_on(project_root: &Path, issue_number: u64, prefs: &SchedulerPrefs) -> Option<String> {
    // Most computers never had one, and the records of a project can be long.
    if !model_servers::path().exists() {
        return None;
    }
    let last = last_starts(project_root, issue_number)
        .filter(|last| last.by_hand && is_local_model(&last.tool))?;
    (!named_another(prefs, issue_number, &last.tool, &last.at)).then_some(last.tool)
}

/// The local model whose conversation asked the person something and is still to
/// get the answer. That goes nowhere else, whoever started the work.
pub fn answer_goes_to(issue_number: u64, prefs: &SchedulerPrefs) -> Option<String> {
    let sessions = gwt_core::paths::gwt_sessions_dir();
    let mut waiting = prefs.autonomous_handoffs.iter().filter(|handoff| {
        handoff.issue_number == issue_number
            && handoff.state == crate::autonomous_handoff::AutonomousHandoffState::Resumed
            && handoff.delivered_at.is_none()
    });
    waiting.find_map(|handoff| {
        let file = sessions.join(format!("{}.toml", handoff.session_id));
        let session = gwt_agent::Session::load(&file).ok()?;
        runs(&session).then(|| session.execution_account.map(|on| on.account_id))?
    })
}

/// How gwt starts work that the person put on a local model.
#[derive(Debug, PartialEq, Eq)]
pub enum KeptWork {
    /// By itself, on that local model.
    StartsThere,
    /// Once the model can take work again. The text says so.
    Waits(String),
    /// gwt gives that model no such work. It goes on in its conversation, or
    /// the person starts it. The text says so.
    IsThePersons(String),
}

pub fn kept_work(tool: &str, issue_number: u64, prefs: &SchedulerPrefs) -> KeptWork {
    let level = prefs.issue_work_settings(issue_number).level;
    match offer_in(prefs, tool, level) {
        Offer::Model(_) => KeptWork::StartsThere,
        Offer::Stopped(why) => KeptWork::Waits(kept_wait_reason(&why)),
        Offer::Nothing => {
            let model = server(tool).map_or_else(
                || "a local model that was deleted".into(),
                |server| format!("the local model {}", server.name),
            );
            KeptWork::IsThePersons(format!(
                "You gave this task to {model}, so gwt starts it nowhere else. Start it yourself, or choose a tool for the task."
            ))
        }
    }
}

/// `why` for work that the person put on a local model.
pub fn kept_wait_reason(why: &str) -> String {
    format!("{why} {STARTS_AFTER} To have another tool do it, choose a tool for the task.")
}

/// `why` for a conversation that can go on nowhere else.
pub fn answer_wait_reason(why: &str) -> String {
    format!("{why} {STARTS_AFTER}")
}

/// Asks a local model now why it could not start work. One that takes none by
/// itself is asked at no other time.
pub fn why_stopped_now(
    keys: &dyn crate::github_apps::keys::SecretStore,
    tool: &str,
) -> Option<String> {
    let server = server(tool)?;
    let why = model_servers::why_stopped(keys, &server);
    model_servers::note_answer(&server, why.clone());
    why
}

fn server(tool: &str) -> Option<ModelServer> {
    let id = tool.trim();
    let servers = model_servers::list().unwrap_or_else(|error| {
        tracing::warn!(%error, "the local models could not be read");
        Vec::new()
    });
    let found = |server: &ModelServer| server.is_local() && server.id.eq_ignore_ascii_case(id);
    servers.into_iter().find(found)
}

/// What the reason of a start says that waits for a stopped local model.
pub(crate) const STARTS_AFTER: &str = "Work starts there by itself once it can.";

/// `why` for work that starts by itself, with the way out where the model stays
/// away for good.
pub(crate) fn wait_reason(why: &str) -> String {
    format!("{why} {STARTS_AFTER} To send it elsewhere, turn the local model off in Tools and accounts.")
}

/// What a local model has for work of one level.
pub(crate) enum Offer {
    /// Nothing, or the person keeps it for easier work.
    Nothing,
    Model(String),
    /// Its server is stopped. The text says so.
    Stopped(String),
}

pub(crate) fn offer(tool: &str, level: Proficiency) -> Offer {
    let Some(server) = server(tool).filter(|server| server.takes_level(level)) else {
        return Offer::Nothing;
    };
    if let Some(why) = &server.stopped {
        model_servers::look_again(&server);
        return Offer::Stopped(why.clone());
    }
    server.model.map_or(Offer::Nothing, Offer::Model)
}

/// Whether one of the local models `among` would take work of `level` and does
/// not answer. That work goes to no account then where each use is billed:
/// nobody asked for that payment (tools-and-accounts FR-058).
pub(crate) fn one_is_stopped(level: Proficiency, among: impl Fn(&str) -> bool) -> bool {
    let servers = model_servers::list().unwrap_or_default();
    let mut takes = servers.iter().filter(|server| server.takes_level(level));
    takes.any(|server| server.stopped.is_some() && server.has_answered && among(&server.id))
}

/// What the person calls it.
pub(crate) fn name(tool: &str) -> String {
    server(tool).map_or_else(
        || "A local model that was deleted".into(),
        |server| format!("Local model {}", server.name),
    )
}

/// The model behind the id that a launch carries until it is connected. Any
/// other name is one already.
pub fn model_name(model: &str) -> String {
    if !is_local_model(model) {
        return model.to_owned();
    }
    server(model)
        .and_then(|server| server.model)
        .unwrap_or_else(|| "local model".into())
}

/// The tool that runs on it here: the first it can serve that this computer
/// has an account of.
pub(super) fn runner(store: &Store, tool: &str) -> &'static str {
    let tools = server(tool).map_or_else(Vec::new, |server| server.tools());
    let has = |tool: &&&str| store.accounts.iter().any(|account| account.tool == **tool);
    let first = tools.iter().find(has).or(tools.first());
    first.copied().unwrap_or("claude")
}

#[cfg(test)]
pub(crate) mod tests;
