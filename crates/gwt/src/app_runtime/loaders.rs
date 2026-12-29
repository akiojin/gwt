//! Branch / Logs window loaders split out of `app_runtime/mod.rs` for
//! SPEC-3064 Phase 1 (Pass 1).
//!
//! Owns:
//! - [`AppRuntime::load_branches_events`] — Branches/Work surface async
//!   branch list load via `crate::repo_browser::spawn_branch_load_async`
//! - [`AppRuntime::load_logs_events`] — Logs surface load through the
//!   SPEC-1924 FR-035 reader ([`load_log_entries_from_dir`]) with the
//!   FR-036 skipped-lines warning ([`skipped_lines_warning`])
//!
//! Behavior-preserving move: the Board window loaders live in `board.rs`,
//! Knowledge loaders in `knowledge.rs`.

use std::path::{Path, PathBuf};

use gwt::log_export::LogSource;

use super::{
    spawn_branch_load_async, spawn_remote_start_work_branches_async, AppRuntime, BackendEvent,
    OutboundEvent, UserEvent, WindowPreset,
};

/// Entries a Logs window retains (`maxLogEntries` in `logs-surface.js`).
/// Sending more only blocks the GUI event loop and is dropped on receipt.
const LOG_SNAPSHOT_ENTRIES: usize = 1000;

/// Read the latest entries of the active canonical log file via the SPEC-1924
/// FR-035 reader.
///
/// Returns the decoded snapshot together with `ReadDiagnostics` so the caller
/// can surface a non-blocking warning when malformed lines were skipped
/// (FR-036 / SC-010). IO errors other than `NotFound` are forwarded as a
/// human-readable message so the Logs window can switch to an error state
/// without crashing the agent.
pub(super) fn load_log_entries_from_dir(
    log_dir: &Path,
) -> Result<gwt_core::logging::ReadOutcome, String> {
    let path = gwt_core::logging::current_log_file(log_dir);
    gwt_core::logging::read_log_file_tail(&path, LOG_SNAPSHOT_ENTRIES)
        .map_err(|error| format!("Failed to read log file {}: {error}", path.display()))
}

/// gwt's own log with what the updater recorded in its place by time. The
/// updater writes a file of its own, because it also runs without gwt.
fn with_update_records(
    mut outcome: gwt_core::logging::ReadOutcome,
) -> gwt_core::logging::ReadOutcome {
    outcome
        .entries
        .extend(gwt_core::update::update_log_records(LOG_SNAPSHOT_ENTRIES));
    outcome.entries.sort_by_key(|entry| entry.timestamp);
    let over = outcome.entries.len().saturating_sub(LOG_SNAPSHOT_ENTRIES);
    outcome.entries.drain(..over);
    outcome
}

/// Build the synthetic warning event surfaced when the reader skipped
/// malformed lines. Keeps the message phrasing consistent with the Logs
/// window expectation of a single notice per load (FR-036 / SC-010).
pub(super) fn skipped_lines_warning(
    diagnostics: &gwt_core::logging::ReadDiagnostics,
) -> gwt_core::logging::LogEvent {
    let count = diagnostics.skipped;
    let plural = if count == 1 { "line" } else { "lines" };
    gwt_core::logging::LogEvent::new(
        gwt_core::logging::LogLevel::Warn,
        "gwt_core::logging::reader",
        format!(
            "Skipped {count} malformed {plural} while reading {}",
            diagnostics.path.display()
        ),
    )
}

impl AppRuntime {
    pub(crate) fn load_branches_events(&self, client_id: &str, id: &str) -> Vec<OutboundEvent> {
        let Some(address) = self.window_lookup.get(id) else {
            return vec![OutboundEvent::reply(
                client_id,
                BackendEvent::BranchError {
                    id: id.to_string(),
                    message: "Window not found".to_string(),
                },
            )];
        };
        let Some(tab) = self.tab(&address.tab_id) else {
            return vec![OutboundEvent::reply(
                client_id,
                BackendEvent::BranchError {
                    id: id.to_string(),
                    message: "Project tab not found".to_string(),
                },
            )];
        };
        let Some(window) = tab.workspace.window(&address.raw_id) else {
            return vec![OutboundEvent::reply(
                client_id,
                BackendEvent::BranchError {
                    id: id.to_string(),
                    message: "Window not found".to_string(),
                },
            )];
        };

        if window.preset != WindowPreset::Branches && window.preset != WindowPreset::Work {
            return vec![OutboundEvent::reply(
                client_id,
                BackendEvent::BranchError {
                    id: id.to_string(),
                    message: format!(
                        "{} is not a Work surface. Open Monitor to use this action.",
                        window.preset.title()
                    ),
                },
            )];
        }

        let Some(context) = self.project_context(&address.tab_id) else {
            return Vec::new();
        };
        spawn_branch_load_async(
            self.proxy.clone(),
            context,
            id.to_string(),
            tab.project_root.clone(),
            self.active_session_branches_for_tab(&address.tab_id),
            // Pass the sessions dir so the async branch load reads resume
            // candidates fresh from disk instead of the stale in-memory cache
            // snapshot (#2995).
            self.sessions_dir.clone(),
        );
        Vec::new()
    }

    /// SPEC-2359 US-83: serve the Workspace "Open a branch…" picker. Resolves
    /// the requesting window's project, then computes the eligible existing
    /// remote branches off the UI thread and replies with
    /// `RemoteStartWorkBranches`.
    pub(crate) fn request_remote_start_work_branches_events(
        &self,
        client_id: &str,
        id: &str,
    ) -> Vec<OutboundEvent> {
        let Some(address) = self.window_lookup.get(id) else {
            return vec![OutboundEvent::reply(
                client_id,
                BackendEvent::BranchError {
                    id: id.to_string(),
                    message: "Window not found".to_string(),
                },
            )];
        };
        let Some(tab) = self.tab(&address.tab_id) else {
            return vec![OutboundEvent::reply(
                client_id,
                BackendEvent::BranchError {
                    id: id.to_string(),
                    message: "Project tab not found".to_string(),
                },
            )];
        };
        let Some(context) = self.project_context(&address.tab_id) else {
            return Vec::new();
        };
        spawn_remote_start_work_branches_async(
            self.proxy.clone(),
            context,
            id.to_string(),
            tab.project_root.clone(),
            self.active_session_branches_for_tab(&address.tab_id),
            self.issue_link_cache_dir.clone(),
        );
        Vec::new()
    }

    #[cfg(test)]
    pub(crate) fn load_logs_events(&self, client_id: &str, id: &str) -> Vec<OutboundEvent> {
        self.load_logs_scoped_events(client_id, id, gwt::LogScopeSelection::default(), None)
    }

    /// The messages are read off the event loop: a Board of thousands of posts
    /// once blocked it for seconds (Issue #4406).
    fn load_log_messages(&self, client_id: &str, id: &str, list: &LogList<'_>) {
        let (client_id, id, proxy) = (client_id.to_string(), id.to_string(), self.proxy.clone());
        let (project_root, project_key) = (list.project_root.clone(), list.other_project.clone());
        let read = move || {
            let (messages, error) = match gwt::board_provider::load_snapshot(&project_root) {
                Ok(snapshot) => (super::board::log_messages(&snapshot.board.entries), None),
                Err(error) => (Vec::new(), Some(error.to_string())),
            };
            proxy.send(UserEvent::Dispatch(vec![OutboundEvent::reply(
                &client_id,
                BackendEvent::LogMessages {
                    id,
                    project_key,
                    messages,
                    error,
                },
            )]));
        };
        if let Err(error) = self.blocking_tasks.try_spawn_reading(read) {
            tracing::warn!(%error, "the agents' messages could not be read for Logs");
        }
    }

    /// The list a Logs window asks for: its own project's, another open
    /// project's (`project_key`), or gwt's own.
    fn log_list(
        &self,
        id: &str,
        selection: gwt::LogScopeSelection,
        project_key: Option<&str>,
    ) -> Result<LogList<'_>, String> {
        let global = matches!(selection, gwt::LogScopeSelection::Global);
        // The page without a project has no window. It reads gwt's own log only.
        if global && id == gwt::MACHINE_LOGS_ID {
            return Ok(LogList {
                scope: None,
                log_dir: &self.log_dir,
                project_root: PathBuf::new(),
                other_project: None,
            });
        }
        let address = self.window_lookup.get(id).ok_or("Window not found")?;
        let own = self.tab(&address.tab_id).ok_or("Project tab not found")?;
        let window = own
            .workspace
            .window(&address.raw_id)
            .ok_or("Window not found")?;
        if window.preset != WindowPreset::Logs {
            return Err("Window is not a Logs surface".to_string());
        }
        let tab = match project_key.filter(|_| !global) {
            None => own,
            Some(key) => self
                .tabs
                .iter()
                .find(|tab| {
                    self.project_key_for_tab(&tab.id)
                        .is_some_and(|open| open.as_str() == key)
                })
                .ok_or("This project is not open any more. Choose another one.")?,
        };
        let scope = if global {
            None
        } else {
            self.project_log_scope_for_tab(&tab.id)
        };
        let other_project = project_key.filter(|_| tab.id != own.id).map(str::to_string);
        // Without a log of its own, a project's records are in gwt's log. That
        // stands in for the page's own project only.
        if other_project.is_some() && scope.is_none() {
            return Err("The log of this project is not ready yet. Try again.".to_string());
        }
        Ok(LogList {
            scope,
            log_dir: scope.map_or(&self.log_dir, |scope| scope.log_dir()),
            project_root: tab.project_root.clone(),
            other_project,
        })
    }

    pub(crate) fn load_logs_scoped_events(
        &self,
        client_id: &str,
        id: &str,
        selection: gwt::LogScopeSelection,
        project_key: Option<&str>,
    ) -> Vec<OutboundEvent> {
        let failed = |message: String| {
            vec![OutboundEvent::reply(
                client_id,
                BackendEvent::LogError {
                    id: id.to_string(),
                    message,
                },
            )]
        };
        let list = match self.log_list(id, selection, project_key) {
            Ok(list) => list,
            Err(message) => return failed(message),
        };
        if !matches!(selection, gwt::LogScopeSelection::Global) {
            self.load_log_messages(client_id, id, &list);
        }
        let scope = list.scope;
        let mut read = load_log_entries_from_dir(list.log_dir);
        if matches!(selection, gwt::LogScopeSelection::Global) {
            read = read.map(with_update_records);
        }
        match read {
            Ok(mut outcome) => {
                // What projects wrote before they had a log of their own stays
                // with their pages.
                if id == gwt::MACHINE_LOGS_ID {
                    outcome
                        .entries
                        .retain(|entry| entry.project_scope.is_none());
                }
                if let Some(scope) = scope {
                    for entry in &mut outcome.entries {
                        entry
                            .project_scope
                            .get_or_insert_with(|| scope.as_str().to_string());
                    }
                }
                let mut events = vec![OutboundEvent::reply(
                    client_id,
                    BackendEvent::LogEntries {
                        id: id.to_string(),
                        entries: outcome.entries,
                    },
                )];
                if outcome.diagnostics.skipped > 0 {
                    events.push(OutboundEvent::reply(
                        client_id,
                        BackendEvent::LogEntryAppended {
                            entry: {
                                let mut warning = skipped_lines_warning(&outcome.diagnostics);
                                warning.project_scope =
                                    scope.map(|scope| scope.as_str().to_string());
                                warning
                            },
                        },
                    ));
                }
                events
            }
            Err(error) => failed(error),
        }
    }

    /// What gwt's own commands printed. They serve every project, so the list
    /// belongs to this computer. The lines are cleaned off the event loop.
    pub(crate) fn load_command_output_events(
        &self,
        client_id: &str,
        id: &str,
        after: u64,
    ) -> Vec<OutboundEvent> {
        let failed = |message: String| {
            vec![OutboundEvent::reply(
                client_id,
                BackendEvent::LogError {
                    id: id.to_string(),
                    message,
                },
            )]
        };
        if let Err(message) = self.log_list(id, gwt::LogScopeSelection::Global, None) {
            return failed(message);
        }
        let (client, window, proxy) = (client_id.to_string(), id.to_string(), self.proxy.clone());
        let hub = gwt_core::process_console::global();
        let read = self.blocking_tasks.try_spawn_reading(move || {
            let event = gwt::command_output::news(&hub, window, after);
            proxy.send(UserEvent::Dispatch(vec![OutboundEvent::reply(
                &client, event,
            )]));
        });
        match read {
            Ok(()) => Vec::new(),
            Err(error) => failed(format!("The output could not be read: {error}.")),
        }
    }

    /// The records are read and cleaned off the event loop. The page saves the
    /// text that comes back; nothing is written or sent from here.
    pub(crate) fn export_logs_events(
        &self,
        client_id: &str,
        id: &str,
        request_id: u64,
        selection: gwt::LogScopeSelection,
        project_key: Option<String>,
    ) -> Vec<OutboundEvent> {
        let reply = {
            let (client_id, id) = (client_id.to_string(), id.to_string());
            move |outcome: Result<(String, String, usize), String>| {
                let (file_name, text, records, error) = match outcome {
                    Ok((file_name, text, records)) => (file_name, text, records, None),
                    Err(error) => (String::new(), String::new(), 0, Some(error)),
                };
                OutboundEvent::reply(
                    &client_id,
                    BackendEvent::LogsExport {
                        id,
                        request_id,
                        file_name,
                        text,
                        records,
                        error,
                    },
                )
            }
        };
        let list = match self.log_list(id, selection, project_key.as_deref()) {
            Ok(list) => list,
            Err(message) => return vec![reply(Err(message))],
        };
        let source = if matches!(selection, gwt::LogScopeSelection::Global) {
            LogSource::Machine
        } else {
            LogSource::Project
        };
        let scope = list.scope.map(|scope| scope.as_str().to_string());
        let (log_dir, project_root) = (list.log_dir.to_path_buf(), list.project_root);
        let proxy = self.proxy.clone();
        let refused = reply.clone();
        let spawn = self.blocking_tasks.try_spawn(move || {
            let outcome = load_log_entries_from_dir(&log_dir).map(|mut outcome| {
                if matches!(source, LogSource::Machine) {
                    outcome = with_update_records(outcome);
                }
                // gwt's own log also holds what projects wrote before they had
                // one. The list does not show it, so the file does not either.
                outcome
                    .entries
                    .retain(|entry| entry.project_scope.is_none() || entry.project_scope == scope);
                let now = gwt_core::timestamp::UtcTimestamp::now();
                (
                    gwt::log_export::file_name(now),
                    gwt::log_export::export_text(&outcome.entries, source, &project_root, now),
                    outcome.entries.len(),
                )
            });
            proxy.send(UserEvent::Dispatch(vec![reply(outcome)]));
        });
        match spawn {
            Ok(()) => Vec::new(),
            Err(error) => vec![refused(Err(format!(
                "The file could not be made: {error}. Try again."
            )))],
        }
    }
}

/// Where the records of one Logs list are.
struct LogList<'a> {
    scope: Option<&'a gwt_core::logging::ProjectLogScope>,
    log_dir: &'a Path,
    project_root: PathBuf,
    /// The key of a project that is not the page's own.
    other_project: Option<String>,
}
