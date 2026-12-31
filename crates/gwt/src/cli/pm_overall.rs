//! `pm.*` operations between the overall PM and the projects' PMs (#8152).

use std::{path::Path, sync::mpsc, thread, time::Duration};

use gwt_github::{ApiError, SpecOpsError};
use serde::Serialize;
use serde_json::json;

use super::{env::CliEnv, pm::ambient_session_id};
use crate::overall_pm::{self, conversation, record::Sent, OpenProject, Role};

/// One project that does not answer must not hold up the others (FR-027).
const SUMMARY_BUDGET: Duration = Duration::from_secs(2);
const PAGE_LIMIT: usize = 50;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverallPmCommand {
    /// `pm.projects`: every open project and where it stands.
    Projects,
    /// `pm.overall.status`: the switch and what still waits for a PM.
    Status,
    /// `pm.overall.set`: use the overall PM, or stop it.
    Set { enabled: bool },
    /// `pm.forward`: pass the owner's message on to projects' PMs.
    Forward {
        messages: Vec<String>,
        projects: Vec<(String, Option<String>)>,
    },
    /// `pm.forward.offer`: let the owner choose the project on Home.
    Offer {
        messages: Vec<String>,
        projects: Vec<String>,
    },
    /// `pm.conversation.list`: the conversation on Home, or what one project's
    /// PM answered, newest page first.
    Conversation {
        project: Option<String>,
        before: Option<String>,
        limit: Option<u64>,
    },
    /// `pm.summary.set`: where this project, or one of its themes, stands.
    Summary { theme: Option<u64>, text: String },
    /// `pm.outcome.report`: tell the overall PM what came of something.
    Outcome { messages: Vec<String>, text: String },
}

/// The short summary the overall PM works from (FR-020).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProjectSummary {
    #[serde(flatten)]
    pub project: OpenProject,
    /// What its PM wrote about it and its themes.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub summaries: Vec<ProjectSummaryText>,
    pub waiting_decisions: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scheduler: Option<SchedulerSummary>,
    /// What could not be read. The rest of the row is still current.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unavailable: Vec<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProjectSummaryText {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme: Option<u64>,
    pub text: String,
    pub written_at: String,
    /// The project's PM answered something after writing it.
    pub stale: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SchedulerSummary {
    pub enabled: bool,
    pub running: usize,
    pub queued: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub needs_human: Option<usize>,
}

fn scheduler_summary(root: &Path) -> Option<SchedulerSummary> {
    let status = crate::daemon_publisher::read_scheduler_status(root).ok()??;
    let count = |key: &str| status.get(key).and_then(serde_json::Value::as_u64);
    Some(SchedulerSummary {
        enabled: status.get("enabled")?.as_bool()?,
        running: count("active_count")? as usize,
        queued: count("terminal_queue_len").unwrap_or_default() as usize,
        needs_human: count("needs_human_count").map(|count| count as usize),
    })
}

/// Read every open project at once, each on its own thread.
pub fn project_summaries() -> std::io::Result<Vec<ProjectSummary>> {
    let projects = overall_pm::open_projects()?;
    let conversation = overall_pm::record::conversation()?;
    let (sender, receiver) = mpsc::channel();
    #[cfg(test)]
    let home = gwt_core::test_support::gwt_home_override();
    for project in &projects {
        let (sender, key, root) = (sender.clone(), project.key.clone(), project.root.clone());
        #[cfg(test)]
        let home = home.clone();
        let _ = thread::Builder::new()
            .name("pm-project-summary".into())
            .spawn(move || {
                #[cfg(test)]
                let _home = home.map(gwt_core::test_support::ScopedGwtHome::set);
                let decisions =
                    crate::pm_current::load_decisions(&root).map(|queue| queue.waiting_count);
                let _ = sender.send((key, decisions, scheduler_summary(&root)));
            });
    }
    drop(sender);
    let deadline = std::time::Instant::now() + SUMMARY_BUDGET;
    let mut answers = std::collections::HashMap::new();
    while let Ok((key, decisions, scheduler)) =
        receiver.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
    {
        answers.insert(key, (decisions, scheduler));
    }
    Ok(projects
        .into_iter()
        .map(|project| {
            let (waiting_decisions, scheduler) = answers.remove(&project.key).unwrap_or_default();
            let mut unavailable = Vec::new();
            if waiting_decisions.is_none() {
                unavailable.push("decisions");
            }
            if scheduler.is_none() {
                unavailable.push("scheduler");
            }
            ProjectSummary {
                summaries: conversation
                    .summaries
                    .values()
                    .filter(|summary| summary.project == project.key)
                    .map(|summary| ProjectSummaryText {
                        theme: summary.theme,
                        text: summary.text.clone(),
                        written_at: summary.at.clone(),
                        stale: conversation.is_stale(summary),
                    })
                    .collect(),
                waiting_decisions,
                scheduler,
                unavailable,
                project,
            }
        })
        .collect())
}

fn failure(operation: &str, error: std::io::Error) -> SpecOpsError {
    let message = format!("{operation}: {error}");
    match error.kind() {
        std::io::ErrorKind::PermissionDenied => ApiError::PermissionDenied { message }.into(),
        _ => ApiError::Unexpected(message).into(),
    }
}

fn refusal(message: String) -> SpecOpsError {
    ApiError::PermissionDenied { message }.into()
}

/// Which PM the caller is. Nobody else may speak for a PM.
fn caller<E: CliEnv>(env: &E, operation: &str) -> Result<Role, SpecOpsError> {
    let role = overall_pm::role(env.repo_path())
        .map_err(|error| failure(operation, error))?
        .ok_or_else(|| {
            refusal(format!(
                "{operation} needs the overall PM, which is off on this machine; the owner turns \
                 it on with pm.overall.set"
            ))
        })?;
    if !super::pm::caller_is_registered_pm(env.repo_path()) {
        return Err(refusal(format!(
            "{operation} is for this project's registered PM session"
        )));
    }
    Ok(role)
}

/// Whose view the caller gets. A person at a terminal sees what the overall PM
/// sees.
fn reader<E: CliEnv>(env: &E, operation: &str) -> Result<Role, SpecOpsError> {
    if ambient_session_id().is_none() {
        return Ok(Role::Overall);
    }
    caller(env, operation)
}

fn overall_caller<E: CliEnv>(env: &E, operation: &str) -> Result<(), SpecOpsError> {
    match caller(env, operation)? {
        Role::Overall => Ok(()),
        Role::Project(_) => Err(refusal(format!("{operation} is for the overall PM"))),
    }
}

fn project_caller<E: CliEnv>(env: &E, operation: &str) -> Result<String, SpecOpsError> {
    match caller(env, operation)? {
        Role::Project(key) => Ok(key),
        Role::Overall => Err(refusal(format!("{operation} is for a project's own PM"))),
    }
}

pub(super) fn run<E: CliEnv>(
    env: &mut E,
    command: OverallPmCommand,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let mut value = match command {
        OverallPmCommand::Projects => {
            reader(env, "pm.projects")?;
            let projects = project_summaries().map_err(|error| failure("pm.projects", error))?;
            json!({"projects": projects})
        }
        OverallPmCommand::Status => {
            let failed = |error| failure("pm.overall.status", error);
            let state = overall_pm::load().map_err(failed)?;
            let mut value = json!({"enabled": state.enabled, "revision": state.revision});
            // What waits holds the owner's words, so not everyone may see it.
            if state.enabled && reader(env, "pm.overall.status").is_ok() {
                value["waiting"] = json!(overall_pm::delivery::waiting().map_err(failed)?);
            }
            value
        }
        OverallPmCommand::Set { enabled } => {
            authorize_switch(env)?;
            let state = overall_pm::set_enabled(enabled)
                .map_err(|error| failure("pm.overall.set", error))?;
            json!({"enabled": state.enabled, "revision": state.revision})
        }
        OverallPmCommand::Forward { messages, projects } => {
            overall_caller(env, "pm.forward")?;
            let messages = projects
                .into_iter()
                .map(|(project, part)| {
                    Ok(Sent {
                        project: overall_pm::resolve_project(&project)?.key,
                        part,
                        theme: None,
                    })
                })
                .collect::<std::io::Result<Vec<_>>>()
                .and_then(|to| conversation::forward(messages, to, written_by_a_person))
                .map_err(|error| failure("pm.forward", error))?;
            let sent: Vec<_> = messages
                .iter()
                .map(|message| json!({"id": message.id, "sent_to": message.sent_to}))
                .collect();
            json!({"messages": sent})
        }
        OverallPmCommand::Offer { messages, projects } => {
            overall_caller(env, "pm.forward.offer")?;
            projects
                .iter()
                .map(|project| Ok(overall_pm::resolve_project(project)?.key))
                .collect::<std::io::Result<Vec<_>>>()
                .and_then(|projects| conversation::offer(messages, projects))
                .map_err(|error| failure("pm.forward.offer", error))?;
            json!({})
        }
        OverallPmCommand::Conversation {
            project,
            before,
            limit,
        } => {
            let failed = |error| failure("pm.conversation.list", error);
            let limit = limit
                .map_or(20, |limit| limit as usize)
                .clamp(1, PAGE_LIMIT);
            let project = project
                .map(|project| overall_pm::resolve_project(&project).map(|project| project.key))
                .transpose()
                .map_err(failed)?;
            // A project's PM reads its own part: other projects' talk and the
            // chat on Home stay out of its session (FR-014).
            let project = match reader(env, "pm.conversation.list")? {
                Role::Overall => project,
                Role::Project(own) if project.as_ref().is_none_or(|key| *key == own) => Some(own),
                Role::Project(_) => {
                    return Err(refusal(
                        "pm.conversation.list: a project's PM reads only its own project".into(),
                    ))
                }
            };
            match project {
                Some(project) => {
                    let page = conversation::read_project_page(&project, before.as_deref(), limit)
                        .map_err(failed)?;
                    let mut value = serde_json::to_value(page)
                        .map_err(|error| failed(std::io::Error::other(error)))?;
                    value["project"] = project.into();
                    value
                }
                None => {
                    let page = conversation::read_page(before.as_deref(), limit).map_err(failed)?;
                    serde_json::to_value(page)
                        .map_err(|error| failed(std::io::Error::other(error)))?
                }
            }
        }
        OverallPmCommand::Summary { theme, text } => {
            let key = project_caller(env, "pm.summary.set")?;
            conversation::summarize(&key, theme, &text)
                .map_err(|error| failure("pm.summary.set", error))?;
            json!({})
        }
        OverallPmCommand::Outcome { messages, text } => {
            let key = project_caller(env, "pm.outcome.report")?;
            conversation::report_outcome(&key, messages, &text)
                .map_err(|error| failure("pm.outcome.report", error))?;
            json!({})
        }
    };
    value["schema_version"] = 1.into();
    value["ok"] = true.into();
    out.push_str(&value.to_string());
    out.push('\n');
    Ok(0)
}

/// Whether the caller's provider has `text` as a message a person wrote. The
/// provider keeps that record itself, so an agent cannot add to it.
fn written_by_a_person(text: &str) -> bool {
    let Some(session) = ambient_session_id() else {
        return false;
    };
    if gwt_agent::validate_session_id_path_component(&session).is_err() {
        return false;
    }
    let Ok(session) = gwt_agent::Session::load_and_migrate(
        &gwt_core::paths::gwt_sessions_dir().join(format!("{session}.toml")),
    ) else {
        return false;
    };
    crate::pm_conversation::read_for_session(&session)
        .messages
        .iter()
        .rev()
        .filter(|message| message.role == crate::pm_conversation::PmConversationRole::User)
        .any(|message| {
            !crate::pm_conversation::internal_prompt(&message.text)
                && conversation::same_words(&message.text, text)
        })
}

/// Only a person switches: at a terminal, or by telling a PM in the turn it is
/// working on now (FR-015).
fn authorize_switch<E: CliEnv>(env: &E) -> Result<(), SpecOpsError> {
    if ambient_session_id().is_none() {
        return Ok(());
    }
    let asked_by_owner = super::pm::caller_is_registered_pm(env.repo_path())
        && super::hook::pm_reporting::owner_started_this_turn(env.repo_path());
    if asked_by_owner {
        return Ok(());
    }
    Err(refusal(
        "pm.overall.set needs the owner: a registered PM may run it only in a turn the owner's \
         own message started"
            .into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        cli::env::TestEnv,
        pm_registry::{self, PmPrefs, PmRegistration},
    };
    use gwt_core::test_support::{ScopedEnvOverride, ScopedGwtHome};

    fn register(root: &Path, session: &str) {
        pm_registry::save_pm_prefs(
            &pm_registry::pm_prefs_path_for_repo_path(root),
            &PmPrefs {
                registration: Some(PmRegistration {
                    session_id: session.into(),
                    agent_id: "codex".into(),
                    worktree_path: String::new(),
                    created_at: None,
                    consecutive_crashes: 0,
                    next_not_before: None,
                }),
                ..Default::default()
            },
        )
        .unwrap();
    }

    fn call(root: &Path, command: OverallPmCommand) -> Result<serde_json::Value, String> {
        let mut env = TestEnv::new(root.to_path_buf());
        let mut out = String::new();
        run(&mut env, command, &mut out)
            .map(|_| serde_json::from_str(&out).unwrap())
            .map_err(|error| error.to_string())
    }

    #[test]
    fn each_operation_is_for_one_kind_of_pm() {
        let _env = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let project = temp.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        register(&project, "project-pm");
        let summary = || OverallPmCommand::Summary {
            theme: None,
            text: "Quiet".into(),
        };
        let forward = || OverallPmCommand::Forward {
            messages: Vec::new(),
            projects: vec![("project".into(), None)],
        };

        {
            let _nobody = ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_ID_ENV);
            let on = call(&project, OverallPmCommand::Set { enabled: true }).unwrap();
            assert_eq!(on["enabled"], true, "a person at a terminal may switch");
        }
        let home = overall_pm::prepare_home().unwrap();
        register(&home, "overall-pm");
        {
            let _pm = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "project-pm");
            call(&project, summary()).unwrap();
            let refused = call(&project, forward()).unwrap_err();
            assert!(refused.contains("is for the overall PM"), "{refused}");
            let project_root = project.clone();
            let read = || {
                let command = OverallPmCommand::Conversation {
                    project: None,
                    before: None,
                    limit: None,
                };
                call(&project_root, command)
            };
            let own = read().unwrap();
            assert_eq!(
                own["project"],
                overall_pm::project_key(&project_root).as_str()
            );
            assert!(own.get("answers").is_some(), "not the chat on Home: {own}");
            let refused = call(&project, OverallPmCommand::Set { enabled: false }).unwrap_err();
            assert!(refused.contains("needs the owner"), "{refused}");
        }
        {
            let _pm = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "overall-pm");
            let refused = call(&home, summary()).unwrap_err();
            assert!(refused.contains("a project's own PM"), "{refused}");
            let refused = call(&home, forward()).unwrap_err();
            assert!(refused.contains("not an open project"), "{refused}");
        }
        let _other = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "someone-else");
        let refused = call(&project, OverallPmCommand::Projects).unwrap_err();
        assert!(refused.contains("registered PM session"), "{refused}");
        let status = call(&project, OverallPmCommand::Status).unwrap();
        assert!(status.get("waiting").is_none(), "{status}");
        let refused = call(&home, forward()).unwrap_err();
        assert!(refused.contains("registered PM session"), "{refused}");
    }

    #[test]
    fn projects_come_with_their_summaries_and_what_cannot_be_read() {
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let root = temp.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        crate::persistence::save_session_state(
            &gwt_core::paths::gwt_session_state_path(),
            &crate::persistence::PersistedSessionState {
                tabs: vec![crate::persistence::PersistedSessionTabState {
                    id: "tab".into(),
                    title: "Project".into(),
                    project_root: root.clone(),
                    kind: crate::persistence::ProjectKind::Git,
                    migration_pending: false,
                }],
                legacy_active_tab_id: None,
                recent_projects: Vec::new(),
            },
        )
        .unwrap();
        conversation::summarize(&overall_pm::project_key(&root), Some(3), "Half done").unwrap();
        let projects = project_summaries().unwrap();
        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0].summaries[0].text, "Half done");
        assert_eq!(projects[0].summaries[0].theme, Some(3));
        assert_eq!(projects[0].waiting_decisions, Some(0));
        assert_eq!(projects[0].unavailable, ["scheduler"]);
    }
}
