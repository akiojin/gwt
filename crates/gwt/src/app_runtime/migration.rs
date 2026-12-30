//! Workspace migration handler split out of `app_runtime/mod.rs` for
//! SPEC-2077 Phase D (arch-review handoff, 2026-05-01). Keeps the SPEC-1934
//! Normal Git → Bare+Worktree migration flow contained in a single module
//! while preserving the GUI-facing `BackendEvent::Migration*` envelopes and
//! `UserEvent::Migration*` lifecycle events.

use std::path::{Path, PathBuf};

use gwt::ProjectKind;
use gwt_core::migration::rollback::RollbackError;
use gwt_core::migration::{MigrationOptions, MigrationPhase, RecoveryState};

use crate::UserEvent;

use super::{
    load_restored_workspace_state, recovery_state_label, AppRuntime, BackendEvent, OutboundEvent,
    ProjectContext, WindowRegistry,
};

impl AppRuntime {
    /// SPEC-1934 US-6: user accepted the Migration confirmation modal.
    /// Spawns `gwt::migration::execute_migration` on a background thread and
    /// streams progress / completion / error back through `UserEvent::Migration*`.
    /// A change that stopped half way is put back first, or only that
    /// (`recover`, FR-065).
    pub(crate) fn start_migration_events(
        &mut self,
        tab_id: &str,
        recover: Option<gwt::LayoutRecovery>,
    ) -> Vec<OutboundEvent> {
        let Some(tab) = self.tabs.iter().find(|tab| tab.id == tab_id) else {
            return Vec::new();
        };
        let project_root = tab.project_root.clone();
        if self.migrations_running.contains_key(&project_root) {
            return Vec::new();
        }
        let Some(context) = self.project_context(tab_id) else {
            return Vec::new();
        };
        let proxy = self.proxy.clone();
        let first = if recover.is_some() {
            MigrationPhase::RolledBack
        } else {
            MigrationPhase::Validate
        };
        self.migrations_running
            .insert(project_root.clone(), (first, 0));

        let project_scope = self.project_log_scope_for_tab(tab_id).cloned();
        gwt_core::named_thread::spawn("gwt-migration", move || {
            let _project_scope = project_scope
                .as_ref()
                .map(|scope| scope.enter())
                .unwrap_or_else(|| {
                    tracing::trace_span!(target: "gwt_log_scope", parent: None, "machine_migration")
                        .entered()
                });
            let fail = |phase, message: String, recovery| UserEvent::MigrationError {
                context: context.clone(),
                phase,
                message,
                recovery,
            };
            if recover == Some(gwt::LayoutRecovery::Keep) {
                match gwt::migration::keep_aside(&project_root) {
                    // The change was all but done: the project is the new one.
                    Ok(_) if !project_root.join(".git").exists() => {
                        proxy.send(UserEvent::MigrationDone {
                            context,
                            branch_worktree_path: project_root,
                        })
                    }
                    Ok(aside) => proxy.send(fail(
                        MigrationPhase::RolledBack,
                        aside.display().to_string(),
                        RecoveryState::Untouched,
                    )),
                    Err(error) => proxy.send(fail(
                        MigrationPhase::Backup,
                        error.to_string(),
                        RecoveryState::Partial,
                    )),
                }
                return;
            }
            let interrupted = matches!(
                gwt_core::migration::journal::leftover(&project_root),
                gwt_core::migration::Leftover::Interrupted(_)
            );
            if interrupted || recover.is_some() {
                match gwt::migration::undo_interrupted(&project_root) {
                    Ok(aside) if recover.is_some() => {
                        proxy.send(fail(
                            MigrationPhase::RolledBack,
                            aside.display().to_string(),
                            RecoveryState::RolledBack,
                        ));
                        return;
                    }
                    Ok(_) => {}
                    Err(error) => {
                        let recovery = match error {
                            RollbackError::NothingToUndo(_) => RecoveryState::Untouched,
                            RollbackError::Backup(_) => RecoveryState::Partial,
                        };
                        proxy.send(fail(MigrationPhase::Backup, error.to_string(), recovery));
                        return;
                    }
                }
            }
            let progress_context = context.clone();
            let progress_proxy = proxy.clone();
            let outcome = gwt::migration::execute_migration(
                &project_root,
                MigrationOptions::default(),
                move |phase, percent| {
                    progress_proxy.send(UserEvent::MigrationProgress {
                        context: progress_context.clone(),
                        phase,
                        percent,
                    });
                },
            );
            match outcome {
                Ok(result) => proxy.send(UserEvent::MigrationDone {
                    context,
                    branch_worktree_path: result.branch_worktree_path,
                }),
                Err(error) => proxy.send(UserEvent::MigrationError {
                    context,
                    phase: error.phase,
                    message: error.message,
                    recovery: error.recovery,
                }),
            }
        });

        Vec::new()
    }

    pub(crate) fn handle_migration_progress(
        &mut self,
        context: &ProjectContext,
        phase: MigrationPhase,
        percent: u8,
    ) -> Vec<OutboundEvent> {
        if let Some(running) = self.migrations_running.get_mut(&context.project_root) {
            *running = (phase, percent);
        }
        if !self.project_context_is_current(context) {
            return Vec::new();
        }
        vec![OutboundEvent::project(
            context.project_key.clone(),
            BackendEvent::MigrationProgress {
                tab_id: context.tab_id.clone(),
                phase: phase.as_str().to_string(),
                percent,
            },
        )]
    }

    /// SPEC-1934 US-6.7: user dismissed the modal. Drop the in-memory flag so
    /// the rest of the GUI proceeds without further detection events.
    pub(crate) fn skip_migration_events(&mut self, tab_id: &str) -> Vec<OutboundEvent> {
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id) {
            tab.migration_pending = false;
        }
        self.refresh_project_tab_incarnation(tab_id);
        Vec::new()
    }

    /// SPEC-1934 US-6.9: migration finished successfully. Re-point the project
    /// tab at the new branch worktree, reload its persisted workspace, and
    /// surface a [`BackendEvent::MigrationDone`] alongside a refreshed
    /// workspace_state broadcast.
    pub(crate) fn handle_migration_done(
        &mut self,
        context: &ProjectContext,
        branch_worktree_path: &Path,
    ) -> Vec<OutboundEvent> {
        self.migrations_running.remove(&context.project_root);
        if !self.project_context_is_current(context) {
            return Vec::new();
        }
        let canonical = dunce::canonicalize(branch_worktree_path)
            .unwrap_or_else(|_| branch_worktree_path.to_path_buf());
        let done = BackendEvent::MigrationDone {
            tab_id: context.tab_id.to_string(),
            branch_worktree_path: canonical.display().to_string(),
        };
        // Deliver completion before the snapshot switches the client's project key.
        let mut events = vec![OutboundEvent::project(context.project_key.clone(), done)];
        events.extend(self.work_in_folder(context, canonical));
        events
    }

    /// The open project works in `folder` from now on. Nothing is moved, and
    /// the folder it worked in before stays as it is.
    fn work_in_folder(&mut self, context: &ProjectContext, folder: PathBuf) -> Vec<OutboundEvent> {
        let tab_id = context.tab_id.as_str();
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id) {
            tab.project_root = folder.clone();
            tab.kind = ProjectKind::Git;
            tab.migration_pending = false;
            tab.main_worktree_root_cache = Default::default();
            match load_restored_workspace_state(&folder) {
                Ok(persisted) => tab.workspace = WindowRegistry::from_persisted(persisted),
                Err(error) => {
                    tracing::warn!(
                        target: "gwt::migration",
                        ?folder,
                        %error,
                        "workspace reload from the new folder failed; keeping current workspace state"
                    );
                }
            }
        }
        let ask_views_again = self.refresh_incarnation_with_its_views(context);
        self.register_project_log_scope(tab_id);
        let _ = self.persist();

        let current = self.project_context(tab_id).expect("open project context");
        let mut events = vec![OutboundEvent::project(
            context.project_key.clone(),
            BackendEvent::WorkspaceState {
                workspace: self
                    .project_state_view(&current)
                    .expect("open project state"),
            },
        )];
        events.push(self.hub_state_broadcast());
        events.extend(ask_views_again);
        events
    }

    /// Put the project's record right with the side the person keeps.
    pub(super) fn repair_project_record(
        &self,
        context: &ProjectContext,
        client_id: String,
        id: String,
        keep: gwt::agent_registry::RecordSide,
    ) {
        let context = context.clone();
        let proxy = self.proxy.for_project(context.clone());
        let offered = self
            .project_state(&context)
            .and_then(|state| state.project_owner_health.clone());
        self.blocking_tasks.spawn(move || {
            let key = context.project_key.as_str();
            match gwt::agent_registry::repair_record(key, &id, keep) {
                Ok(folder) => proxy.send(UserEvent::ProjectRecordRepaired { context, folder }),
                Err(error) => {
                    let toast = BackendEvent::SchedulerToast {
                        host_notice: false,
                        notification_transition: None,
                        notification_transition_id: None,
                        level: "error".into(),
                        message: format!("The project's record was not changed. {error}"),
                        issue_number: None,
                    };
                    // The page waits for the outcome of what was pressed.
                    let again = offered.map(|health| BackendEvent::ProjectOwnerHealth { health });
                    proxy.send(UserEvent::Dispatch(
                        std::iter::once(toast)
                            .chain(again)
                            .map(|event| OutboundEvent::reply(client_id.clone(), event))
                            .collect(),
                    ));
                }
            }
        });
    }

    /// The record is right: go on in the folder it names, and start what could
    /// not start without it.
    pub(crate) fn handle_project_record_repaired(
        &mut self,
        context: &ProjectContext,
        folder: Option<PathBuf>,
    ) -> Vec<OutboundEvent> {
        if !self.project_context_is_current(context) {
            return Vec::new();
        }
        let canonical = |path: &Path| dunce::canonicalize(path).unwrap_or_else(|_| path.into());
        let elsewhere = folder
            .map(|folder| canonical(&folder))
            .filter(|folder| !canonical(&context.project_root).starts_with(folder));
        let mut events = Vec::new();
        if let Some(folder) = elsewhere {
            let place = crate::runtime_support::normalize_recent_project_path(&folder);
            self.remember_project_place(
                &place,
                gwt::project_title_from_path(&place),
                ProjectKind::Git,
                &context.project_key,
            );
            events.extend(self.work_in_folder(context, folder));
        }
        if let Some(current) = self.project_context(&context.tab_id) {
            let connection_id = self
                .project_state(&current)
                .map_or(0, |state| state.project_owner_connection_id);
            events.extend(self.handle_project_owner_health(
                &current,
                connection_id,
                None,
                gwt::protocol::ProjectOwnerHealthView {
                    record_repair: None,
                    recovery_id: None,
                    project_key: current.project_key.to_string(),
                    state: gwt::protocol::ProjectOwnerHealthState::Connecting,
                    detail: None,
                },
            ));
        }
        let root = self.tab(&context.tab_id).map_or_else(
            || context.project_root.clone(),
            |tab| tab.project_root.clone(),
        );
        self.daemon_supervisor.resume_starts(&root);
        self.ensure_runtime_daemon_for(&root);
        events.extend(
            self.ensure_pm_agent_for_tab(&context.tab_id, super::pm::PmEnsureTrigger::Automatic),
        );
        events
    }

    /// SPEC-1934 US-6.6: migration failed, or was put back. The layout still
    /// has to change before anything starts here, so the flag stays (FR-057).
    pub(crate) fn handle_migration_error(
        &mut self,
        context: &ProjectContext,
        phase: MigrationPhase,
        message: String,
        recovery: RecoveryState,
    ) -> Vec<OutboundEvent> {
        self.migrations_running.remove(&context.project_root);
        if !self.project_context_is_current(context) {
            return Vec::new();
        }
        let tab_id = context.tab_id.as_str();
        vec![OutboundEvent::project(
            context.project_key.clone(),
            BackendEvent::MigrationError {
                tab_id: tab_id.to_string(),
                phase: phase.as_str().to_string(),
                message,
                recovery: recovery_state_label(recovery).to_string(),
            },
        )]
    }

    /// A new incarnation knows no view, so nothing may start in it. The pages
    /// that still show the project are asked again; their answer starts the PM
    /// that had to wait for the migration.
    fn refresh_incarnation_with_its_views(
        &mut self,
        context: &ProjectContext,
    ) -> Vec<OutboundEvent> {
        let clients: Vec<String> = self
            .project_state(context)
            .map(|state| state.project_views.view_receipts().into_keys().collect())
            .unwrap_or_default();
        self.refresh_project_tab_incarnation(&context.tab_id);
        let Some(current) = self
            .project_context(&context.tab_id)
            .filter(|current| current.project_key == context.project_key)
        else {
            return Vec::new();
        };
        clients
            .iter()
            .flat_map(|client| self.project_view_challenge_events(&current, client))
            .collect()
    }

    /// SPEC-1934 US-6.8: user chose Quit. Leave the repository untouched and
    /// ask the GUI event loop to exit through the normal shutdown path.
    pub(crate) fn quit_migration_events(&mut self, _tab_id: &str) -> Vec<OutboundEvent> {
        self.proxy.send(UserEvent::QuitApp {
            reason: crate::GuiShutdownReason::QuitApp,
        });
        Vec::new()
    }
}
