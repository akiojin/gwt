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

use super::{
    spawn_branch_load_async, spawn_remote_start_work_branches_async, AppRuntime, BackendEvent,
    OutboundEvent, UserEvent, WindowPreset,
};

/// Entries a Logs window retains (`maxLogEntries` in `board-logs-surface.js`).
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
        self.load_logs_scoped_events(client_id, id, gwt::LogScopeSelection::default())
    }

    /// The messages are read off the event loop: a Board of thousands of posts
    /// once blocked it for seconds (Issue #4406).
    fn load_log_messages(&self, client_id: &str, id: &str, project_root: PathBuf) {
        let (client_id, id, proxy) = (client_id.to_string(), id.to_string(), self.proxy.clone());
        let read = move || {
            let (messages, error) = match gwt::board_provider::load_snapshot(&project_root) {
                Ok(snapshot) => (super::board::log_messages(&snapshot.board.entries), None),
                Err(error) => (Vec::new(), Some(error.to_string())),
            };
            proxy.send(UserEvent::Dispatch(vec![OutboundEvent::reply(
                &client_id,
                BackendEvent::LogMessages {
                    id,
                    messages,
                    error,
                },
            )]));
        };
        if let Err(error) = self.blocking_tasks.try_spawn(read) {
            tracing::warn!(%error, "the agents' messages could not be read for Logs");
        }
    }

    pub(crate) fn load_logs_scoped_events(
        &self,
        client_id: &str,
        id: &str,
        selection: gwt::LogScopeSelection,
    ) -> Vec<OutboundEvent> {
        let Some(address) = self.window_lookup.get(id) else {
            return vec![OutboundEvent::reply(
                client_id,
                BackendEvent::LogError {
                    id: id.to_string(),
                    message: "Window not found".to_string(),
                },
            )];
        };
        let Some(tab) = self.tab(&address.tab_id) else {
            return vec![OutboundEvent::reply(
                client_id,
                BackendEvent::LogError {
                    id: id.to_string(),
                    message: "Project tab not found".to_string(),
                },
            )];
        };
        let Some(window) = tab.workspace.window(&address.raw_id) else {
            return vec![OutboundEvent::reply(
                client_id,
                BackendEvent::LogError {
                    id: id.to_string(),
                    message: "Window not found".to_string(),
                },
            )];
        };
        if window.preset != WindowPreset::Logs {
            return vec![OutboundEvent::reply(
                client_id,
                BackendEvent::LogError {
                    id: id.to_string(),
                    message: "Window is not a Logs surface".to_string(),
                },
            )];
        }

        let scope = if matches!(selection, gwt::LogScopeSelection::Global) {
            None
        } else {
            self.project_log_scope_for_tab(&address.tab_id)
        };
        if !matches!(selection, gwt::LogScopeSelection::Global) {
            self.load_log_messages(client_id, id, tab.project_root.clone());
        }
        let log_dir = scope.map(|scope| scope.log_dir()).unwrap_or(&self.log_dir);
        match load_log_entries_from_dir(log_dir) {
            Ok(mut outcome) => {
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
            Err(error) => vec![OutboundEvent::reply(
                client_id,
                BackendEvent::LogError {
                    id: id.to_string(),
                    message: error,
                },
            )],
        }
    }
}
