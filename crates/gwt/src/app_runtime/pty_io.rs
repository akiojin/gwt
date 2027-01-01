//! Rust GUI adapters for the authenticated project owner. Terminal state is a read-only cache.
use std::sync::{mpsc as std_mpsc, Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use super::window::PeerPaneCloseReply;

use super::{
    combined_window_id, terminal_snapshot_reply, AppRuntime, BackendEvent, ClientId, OutboundEvent,
    ProjectContext, UserEvent, WindowCloseMonitorResult, WindowProcessStatus,
};

pub(super) const REMOTE_COMMAND_RECOVERY_GRACE: Duration = Duration::from_secs(10);
const REMOTE_COMMAND_RECOVERY_INTERVAL: Duration = Duration::from_secs(1);
const GO_ON_AFTER_SIGN_IN: &str = "[gwt] The tool is signed in again and this task is back in the queue. Go on where it stopped, and do not repeat what is done.";

fn settle_window_lifecycle_generation(
    generations: &Arc<Mutex<std::collections::HashMap<String, u64>>>,
    window_id: &str,
    expected: Option<u64>,
) {
    let Some(expected) = expected else {
        return;
    };
    let mut generations = generations
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if generations.get(window_id).copied() == Some(expected) {
        generations.remove(window_id);
    }
}

type WindowCloseFinalizerTask = Box<dyn FnOnce() + Send + 'static>;

struct ProcessWindowCloseFinalizer {
    sender: std_mpsc::Sender<WindowCloseFinalizerTask>,
}

static PROCESS_WINDOW_CLOSE_FINALIZER: OnceLock<ProcessWindowCloseFinalizer> = OnceLock::new();

/// Start the process-owned close lane before the GUI accepts any close. A
/// per-close runtime and a newly spawned raw thread can both be unavailable;
/// this already-running worker remains an ownership sink for the accepted
/// finalizer without returning it to Tao.
pub(super) fn initialize_process_window_close_finalizer() -> std::io::Result<()> {
    if PROCESS_WINDOW_CLOSE_FINALIZER.get().is_some() {
        return Ok(());
    }
    let (sender, receiver) = std_mpsc::channel::<WindowCloseFinalizerTask>();
    thread::Builder::new()
        .name("gwt-pane-close-process-worker".to_string())
        .spawn(move || {
            while let Ok(task) = receiver.recv() {
                if let Err(panic) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(task)) {
                    let detail = panic
                        .downcast_ref::<&str>()
                        .map(|message| (*message).to_string())
                        .or_else(|| panic.downcast_ref::<String>().cloned())
                        .unwrap_or_else(|| "unknown panic".to_string());
                    tracing::error!(
                        target: "gwt.pane.teardown",
                        %detail,
                        "process-owned pane close finalizer panicked"
                    );
                }
            }
        })?;
    if let Err(redundant) =
        PROCESS_WINDOW_CLOSE_FINALIZER.set(ProcessWindowCloseFinalizer { sender })
    {
        // Another initializer won the race. Dropping this sender lets its
        // redundant worker observe channel closure and exit.
        drop(redundant);
    }
    Ok(())
}

pub(super) fn enqueue_process_window_close_finalizer(
    task: WindowCloseFinalizerTask,
) -> Result<(), ()> {
    let Some(dispatcher) = PROCESS_WINDOW_CLOSE_FINALIZER.get() else {
        return Err(());
    };
    dispatcher
        .sender
        .send(with_close_finalizer_test_home(task))
        .map_err(|_| ())
}

#[cfg(test)]
fn with_close_finalizer_test_home(task: WindowCloseFinalizerTask) -> WindowCloseFinalizerTask {
    let gwt_home = gwt_core::test_support::gwt_home_override();
    Box::new(move || {
        let _gwt_home = gwt_home
            .as_ref()
            .map(gwt_core::test_support::ScopedGwtHome::set);
        task();
    })
}

#[cfg(not(test))]
fn with_close_finalizer_test_home(task: WindowCloseFinalizerTask) -> WindowCloseFinalizerTask {
    task
}

#[cfg(test)]
thread_local! {
    static FORCE_CLOSE_FINALIZER_THREAD_SPAWN_FAILURE: std::cell::Cell<bool> = const {
        std::cell::Cell::new(false)
    };
}

#[cfg(test)]
pub(super) struct CloseFinalizerThreadSpawnFailureGuard {
    previous: bool,
}

#[cfg(test)]
impl Drop for CloseFinalizerThreadSpawnFailureGuard {
    fn drop(&mut self) {
        FORCE_CLOSE_FINALIZER_THREAD_SPAWN_FAILURE.with(|forced| forced.set(self.previous));
    }
}

#[cfg(test)]
pub(super) fn force_close_finalizer_thread_spawn_failure_for_test(
) -> CloseFinalizerThreadSpawnFailureGuard {
    let previous = FORCE_CLOSE_FINALIZER_THREAD_SPAWN_FAILURE.with(|forced| forced.replace(true));
    CloseFinalizerThreadSpawnFailureGuard { previous }
}

#[cfg(test)]
pub(super) fn hold_process_close_finalizer_worker_for_test() -> std_mpsc::Sender<()> {
    initialize_process_window_close_finalizer().expect("start process close finalizer worker");
    let (started_sender, started_receiver) = std_mpsc::channel();
    let (release_sender, release_receiver) = std_mpsc::channel();
    enqueue_process_window_close_finalizer(Box::new(move || {
        let _ = started_sender.send(());
        let _ = release_receiver.recv();
    }))
    .unwrap_or_else(|()| panic!("enqueue process close finalizer barrier"));
    gwt_core::test_support::recv_event(
        &started_receiver,
        "process close finalizer worker reached barrier",
    );
    release_sender
}

fn spawn_window_close_fallback_thread(
    task: WindowCloseFinalizerTask,
) -> std::io::Result<JoinHandle<()>> {
    #[cfg(test)]
    if FORCE_CLOSE_FINALIZER_THREAD_SPAWN_FAILURE.with(std::cell::Cell::get) {
        return Err(std::io::Error::other(
            "injected close finalizer raw thread spawn failure",
        ));
    }
    thread::Builder::new()
        .name("gwt-pane-close-finalizer".to_string())
        .spawn(with_close_finalizer_test_home(task))
}

/// SPEC-3431 FR-108c: how long the TUI is given to render the injected body
/// before the submit byte arrives. Claude Code and Codex both fold a carriage
/// return that lands in the same PTY write as the text into the text itself —
/// the line is inserted on the prompt but never submitted — so the submit has
/// to be a write of its own, after the TUI has settled.
#[cfg(test)]
pub(super) use gwt::project_runtime::agent_dispatch::{
    drive_verified_pane_submit, pane_input_body_bytes, split_pane_submit, VerifiedPaneSubmitOutcome,
};

#[cfg(test)]
pub(crate) use gwt::session_finalizer::pane_teardown_stall_message;

/// Complete the stop phase for every runtime before any join can block.
fn stop_all_before_joining<I, T>(
    ids: I,
    mut stop: impl FnMut(I::Item) -> T,
    mut join: impl FnMut(T),
) where
    I: IntoIterator,
{
    let stopped = ids.into_iter().map(&mut stop).collect::<Vec<_>>();
    for threads in stopped {
        join(threads);
    }
}

impl AppRuntime {
    fn remote_command_session_id(&self, id: &str) -> Option<&str> {
        let address = self.window_lookup.get(id)?;
        self.tab(&address.tab_id)?
            .workspace
            .persisted()
            .windows
            .iter()
            .find(|window| window.id == address.raw_id)?
            .session_id
            .as_deref()
    }

    fn remote_command_owner_problem(&self, id: &str) -> Option<String> {
        let runtime = self.runtimes.get(id)?;
        let context = self.project_context(&self.window_lookup.get(id)?.tab_id)?;
        let state = self.project_state(&context)?;
        let mut reasons = Vec::new();
        if let Some(health) = state.project_owner_health.as_ref() {
            use gwt::protocol::ProjectOwnerHealthState;
            match health.state {
                ProjectOwnerHealthState::Healthy => {}
                ProjectOwnerHealthState::Connecting => {
                    reasons.push("background process is connecting")
                }
                ProjectOwnerHealthState::Degraded => {
                    reasons.push("background process connection is interrupted")
                }
                ProjectOwnerHealthState::Wedged => {
                    reasons.push("background process is not responding")
                }
            }
        }
        if state.project_owner_identity.as_ref() != Some(&runtime.owner_identity) {
            reasons.push("background process connection changed");
        }
        if runtime.owner_pane_id.is_empty() {
            reasons.push("target window is unavailable");
        }
        (!reasons.is_empty()).then(|| reasons.join("; "))
    }

    fn warn_remote_command_recovery(
        &self,
        id: &str,
        reason: &str,
        attempts: u32,
        waited: Duration,
    ) {
        let Some(runtime) = self.runtimes.get(id) else {
            return;
        };
        let Some(context) = self
            .window_lookup
            .get(id)
            .and_then(|address| self.project_context(&address.tab_id))
        else {
            return;
        };
        let Some(state) = self.project_state(&context) else {
            return;
        };
        tracing::warn!(
            target: "gwt.terminal.delivery",
            id,
            project_owner_identity = ?state.project_owner_identity,
            runtime.owner_identity = ?runtime.owner_identity,
            health_state = ?state.project_owner_health.as_ref().map(|health| &health.state),
            connection_id = state.project_owner_connection_id,
            attempts,
            waited_ms = waited.as_millis() as u64,
            reason,
            "remote command automatic recovery"
        );
    }

    pub(super) fn retry_remote_runtime_commands(
        &mut self,
        id: &str,
        now: Instant,
    ) -> Vec<OutboundEvent> {
        use gwt::project_runtime::events::OwnerCommand;
        if self
            .runtimes
            .get(id)
            .is_none_or(|runtime| runtime.pending_owner_commands.is_empty())
        {
            return Vec::new();
        }
        let problem = self.remote_command_owner_problem(id);
        let session_id = self.remote_command_session_id(id).map(str::to_owned);
        let Some(runtime) = self.runtimes.get_mut(id) else {
            return Vec::new();
        };
        let mut pending = std::mem::take(&mut runtime.pending_owner_commands);
        let mut retained = std::collections::VecDeque::new();
        let mut ready = Vec::new();
        let mut failed = Vec::new();
        let mut refresh = false;
        while let Some(mut pending) = pending.pop_front() {
            let waited = now.saturating_duration_since(pending.queued_at);
            if waited >= REMOTE_COMMAND_RECOVERY_GRACE {
                failed.push((pending, waited, problem.clone()));
                continue;
            }
            if problem.is_none() {
                // Incarnation counters can restart with the owner. Only a
                // matching durable Session permits crossing owner identities.
                if pending.session_id != session_id
                    || (session_id.is_none() && pending.owner_identity != runtime.owner_identity)
                {
                    failed.push((
                        pending,
                        waited,
                        Some("target Session or pane owner changed".into()),
                    ));
                    continue;
                }
                let target = match &mut pending.command {
                    OwnerCommand::Input {
                        id, incarnation, ..
                    }
                    | OwnerCommand::SendInput {
                        id, incarnation, ..
                    }
                    | OwnerCommand::AnswerQuestion {
                        id, incarnation, ..
                    }
                    | OwnerCommand::Resize {
                        id, incarnation, ..
                    }
                    | OwnerCommand::SwitchExecutionAccount {
                        id, incarnation, ..
                    }
                    | OwnerCommand::Close { id, incarnation }
                    | OwnerCommand::Stop { id, incarnation }
                    | OwnerCommand::ReleaseSeat { id, incarnation } => Some((id, incarnation)),
                    _ => None,
                };
                if let Some((pane, incarnation)) = target.filter(|(pane, incarnation)| {
                    **incarnation == runtime.incarnation
                        && (pane.is_empty() || **pane == runtime.owner_pane_id)
                }) {
                    *pane = runtime.owner_pane_id.clone();
                    *incarnation = runtime.incarnation;
                    ready.push(pending);
                } else if !matches!(pending.kind, super::RemoteRuntimeCommandKind::Resize) {
                    failed.push((
                        pending,
                        waited,
                        Some("target pane incarnation changed".into()),
                    ));
                }
            } else {
                if now >= pending.retry_at {
                    pending.attempts += 1;
                    pending.retry_at = now + REMOTE_COMMAND_RECOVERY_INTERVAL;
                    refresh = true;
                }
                retained.push_back(pending);
            }
        }
        runtime.pending_owner_commands = retained;
        let mut events = Vec::new();
        for (pending, waited, reason) in failed {
            let reason = reason.as_deref().unwrap_or(&pending.reason);
            self.warn_remote_command_recovery(id, reason, pending.attempts, waited);
            events.extend(self.remote_command_refusal(id, &pending.kind, format!(
                "The command was not delivered to the window: {reason}. Automatic recovery stopped after {} attempts and {} ms. Reopen the window and check its state before repeating the command.",
                pending.attempts, waited.as_millis()
            )));
        }
        for pending in ready {
            events.extend(self.queue_remote_runtime_command(id, pending.command, pending.kind));
        }
        if refresh {
            if let Some(context) = self
                .window_lookup
                .get(id)
                .and_then(|address| self.project_context(&address.tab_id))
            {
                if let Some(connection_id) = self
                    .project_state(&context)
                    .filter(|state| state.project_owner_identity.is_some())
                    .map(|state| state.project_owner_connection_id)
                {
                    events.extend(self.queue_owner_inventory(
                        &context,
                        Some(connection_id),
                        None,
                        None,
                    ));
                }
            }
        }
        if let Some(runtime) = self.runtimes.get(id) {
            runtime.has_unsent_user_input.store(
                runtime.input_delivery_pending()
                    || runtime
                        .input_observation
                        .is_none_or(|observation| observation.has_unsent_user_input),
                std::sync::atomic::Ordering::Release,
            );
        }
        events
    }

    /// What a person pressed in the terminal itself, out of the input that waits.
    fn take_pending_keys(
        &mut self,
        id: &str,
    ) -> Vec<(
        gwt::project_runtime::events::OwnerCommand,
        super::RemoteRuntimeCommandKind,
    )> {
        let Some(runtime) = self.runtimes.get_mut(id) else {
            return Vec::new();
        };
        let (keys, texts): (Vec<_>, _) = std::mem::take(&mut runtime.pending_input_commands)
            .into_iter()
            .partition(|(command, _)| {
                matches!(
                    command,
                    gwt::project_runtime::events::OwnerCommand::Input { .. }
                )
            });
        runtime.pending_input_commands = texts.into();
        keys
    }

    pub(super) fn discard_pending_remote_input(
        &mut self,
        id: &str,
        reason: &str,
    ) -> Vec<OutboundEvent> {
        let Some(runtime) = self.runtimes.get_mut(id) else {
            return Vec::new();
        };
        runtime.input_in_flight = None;
        let in_flight_reply = runtime.input_in_flight_reply.take();
        let pending = std::mem::take(&mut runtime.pending_input_commands);
        let mut events = Vec::new();
        if let Some((client_id, request_id)) = in_flight_reply {
            if let Some(request) = request_id {
                self.with_pm_words(|words| words.lose_track(&client_id, request));
            }
            events.extend(self.remote_command_refusal(
                id,
                &super::RemoteRuntimeCommandKind::Input {
                    reply_client: Some(client_id),
                    request_id,
                },
                "Input delivery is uncertain. Check the pane before retrying.".into(),
            ));
        }
        let mut raw_reported = false;
        for (_, kind) in pending {
            if matches!(
                kind,
                super::RemoteRuntimeCommandKind::Input {
                    reply_client: None,
                    ..
                }
            ) && std::mem::replace(&mut raw_reported, true)
            {
                continue;
            }
            events.extend(self.remote_command_refusal(id, &kind, reason.into()));
        }
        events
    }

    pub(super) fn discard_recovering_remote_commands(&mut self, id: &str) -> Vec<OutboundEvent> {
        let pending = self
            .runtimes
            .get_mut(id)
            .map(|runtime| std::mem::take(&mut runtime.pending_owner_commands))
            .unwrap_or_default();
        pending
            .into_iter()
            // A pane that closed or changed has no size left to set.
            .filter(|pending| !matches!(pending.kind, super::RemoteRuntimeCommandKind::Resize))
            .flat_map(|pending| {
                self.remote_command_refusal(
                    id,
                    &pending.kind,
                    "The pane closed or changed before automatic command recovery completed."
                        .into(),
                )
            })
            .collect()
    }

    fn remote_command_refusal(
        &self,
        id: &str,
        kind: &super::RemoteRuntimeCommandKind,
        error: String,
    ) -> Vec<OutboundEvent> {
        if let super::RemoteRuntimeCommandKind::AttachmentInput(operation) = kind {
            return vec![operation.progress(
                super::AttachmentProgressPhase::Failed,
                Some("Attachment was not sent. Reload the current UI and try again."),
            )];
        }
        if let super::RemoteRuntimeCommandKind::Input {
            reply_client: Some(client_id),
            request_id,
        } = kind
        {
            if let Some(request) = *request_id {
                self.with_pm_words(|words| {
                    words.refused(client_id, request, &error);
                });
            }
            return vec![OutboundEvent::reply(
                client_id.clone(),
                BackendEvent::PaneSendResult {
                    ok: false,
                    window_id: Some(id.into()),
                    error: Some(error),
                    request_id: *request_id,
                    message_id: None,
                },
            )];
        }
        let Some(key) = self.project_key_for_window(id).cloned() else {
            return Vec::new();
        };
        let operation = match kind {
            super::RemoteRuntimeCommandKind::Input { .. } => "input",
            super::RemoteRuntimeCommandKind::Resize => "resize",
            super::RemoteRuntimeCommandKind::Stop => "stop",
            super::RemoteRuntimeCommandKind::ReleaseSeat => {
                // Nobody asked for this. The next check decides anew.
                tracing::info!(window_id = %id, %error, "the idle seat kept its process");
                return Vec::new();
            }
            super::RemoteRuntimeCommandKind::SwitchExecutionAccount => "switch_execution_account",
            super::RemoteRuntimeCommandKind::AttachmentInput(_) => {
                unreachable!("attachment refusal returned above")
            }
        };
        vec![OutboundEvent::project(
            key,
            BackendEvent::WindowCommandError {
                id: id.to_string(),
                operation: operation.into(),
                message: error,
            },
        )]
    }

    pub(super) fn queue_remote_runtime_command(
        &mut self,
        id: &str,
        command: gwt::project_runtime::events::OwnerCommand,
        kind: super::RemoteRuntimeCommandKind,
    ) -> Vec<OutboundEvent> {
        let Some(runtime) = self.runtimes.get(id) else {
            return self.remote_command_refusal(
                id,
                &kind,
                "The project execution is unavailable.".into(),
            );
        };
        if matches!(kind, super::RemoteRuntimeCommandKind::Resize) && runtime.exit_confirmed {
            return Vec::new();
        }
        let Some(context) = self
            .window_lookup
            .get(id)
            .and_then(|address| self.project_context(&address.tab_id))
        else {
            return if matches!(&kind, super::RemoteRuntimeCommandKind::AttachmentInput(_)) {
                self.remote_command_refusal(
                    id,
                    &kind,
                    "The project execution is unavailable.".into(),
                )
            } else {
                Vec::new()
            };
        };
        let Some(state) = self.project_state(&context) else {
            return if matches!(&kind, super::RemoteRuntimeCommandKind::AttachmentInput(_)) {
                self.remote_command_refusal(
                    id,
                    &kind,
                    "The project execution is unavailable.".into(),
                )
            } else {
                Vec::new()
            };
        };
        if let Some(reason) = self.remote_command_owner_problem(id).or_else(|| {
            (!runtime.pending_owner_commands.is_empty())
                .then(|| "earlier command is awaiting owner recovery".into())
        }) {
            let connection_id = state
                .project_owner_identity
                .as_ref()
                .map(|_| state.project_owner_connection_id);
            let first = runtime.pending_owner_commands.is_empty();
            let now = Instant::now();
            if first {
                self.warn_remote_command_recovery(id, &reason, 1, Duration::ZERO);
            }
            let session_id = self.remote_command_session_id(id).map(str::to_owned);
            let runtime = self.runtimes.get_mut(id).expect("validated remote command");
            let owner_identity = runtime.owner_identity.clone();
            if matches!(kind, super::RemoteRuntimeCommandKind::Input { .. }) {
                runtime
                    .has_unsent_user_input
                    .store(true, std::sync::atomic::Ordering::Release);
            }
            runtime
                .pending_owner_commands
                .push_back(super::PendingRemoteRuntimeCommand {
                    command,
                    kind,
                    session_id,
                    owner_identity,
                    queued_at: now,
                    retry_at: now + REMOTE_COMMAND_RECOVERY_INTERVAL,
                    attempts: 1,
                    reason,
                });
            return if first {
                connection_id
                    .map(|connection_id| {
                        self.queue_owner_inventory(&context, Some(connection_id), None, None)
                    })
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
        }
        let approval_resolution_started = match &command {
            gwt::project_runtime::events::OwnerCommand::Input { data, .. } => {
                gwt::window_state::is_approval_resolution_input(&String::from_utf8_lossy(data))
            }
            gwt::project_runtime::events::OwnerCommand::SendInput { text, .. } => {
                gwt::window_state::is_approval_resolution_input(text)
            }
            _ => false,
        };
        let connection_id = state.project_owner_connection_id;
        let identity = runtime.owner_identity.clone();
        let incarnation = runtime.incarnation;
        let client = runtime.client.clone();
        let id = id.to_string();
        let failure_id = id.clone();
        let failure_kind = kind.clone();
        let proxy = self.proxy.clone();
        let is_input = matches!(kind, super::RemoteRuntimeCommandKind::Input { .. });
        let mut events = Vec::new();
        if is_input
            && runtime
                .input_in_flight
                .is_some_and(|(previous, _)| previous != connection_id)
        {
            events.extend(self.discard_pending_remote_input(
                &id,
                "Queued input was discarded after the project reconnected. Retype it.",
            ));
        }
        let input_command_id = if is_input {
            let runtime = self.runtimes.get_mut(&id).expect("validated remote input");
            // Preserve browser order before spawning any HTTP worker. A mutex
            // acquired inside those workers cannot undo their scheduling order.
            runtime
                .has_unsent_user_input
                .store(true, std::sync::atomic::Ordering::Release);
            if runtime.input_in_flight.is_some() {
                runtime.pending_input_commands.push_back((command, kind));
                return events;
            }
            let token = uuid::Uuid::new_v4();
            runtime.input_in_flight = Some((connection_id, token));
            if let super::RemoteRuntimeCommandKind::Input {
                reply_client,
                request_id,
            } = &kind
            {
                runtime.input_in_flight_reply =
                    reply_client.clone().map(|client| (client, *request_id));
            }
            Some(token)
        } else {
            None
        };
        if approval_resolution_started {
            self.begin_runtime_approval_resolution(&id);
        }
        if let Err(error) = self.blocking_tasks.try_spawn(move || {
            let mut attachment_outcome = None;
            let attachment = matches!(&kind, super::RemoteRuntimeCommandKind::AttachmentInput(_));
            let command_runtime = tokio::runtime::Builder::new_current_thread().enable_all().build();
            if command_runtime.is_err() {
                if let super::RemoteRuntimeCommandKind::AttachmentInput(operation) = &kind {
                    // This worker settled before even calling the private owner.
                    proxy.send(UserEvent::Dispatch(vec![operation.progress(super::AttachmentProgressPhase::Failed,
                        Some("Attachment input could not start. Reload the current UI."))]));
                    return;
                }
            }
            let result = command_runtime.map_err(|error| error.to_string())
                .and_then(|runtime| {
                    runtime.block_on(async {
                        tokio::time::timeout(Duration::from_secs(120), client.command(command))
                            .await
                            .map_err(|_| "project command timed out".to_string())?
                            .and_then(|value| {
                                if attachment {
                                    let receipt: gwt::project_runtime::events::OwnerAttachmentInputReceipt =
                                        serde_json::from_value(value).map_err(|error| error.to_string())?;
                                    let observation = receipt.input_observation;
                                    attachment_outcome = Some(receipt);
                                    return Ok(observation);
                                }
                                value
                                    .get("input_observation")
                                    .filter(|value| !value.is_null())
                                    .map(|value| {
                                        serde_json::from_value(value.clone())
                                            .map_err(|error| error.to_string())
                                    })
                                    .transpose()
                            })
                    })
                });
            proxy.send(UserEvent::RemoteRuntimeCommandComplete(Box::new(
                super::RemoteRuntimeCommandCompletion {
                    context,
                    connection_id,
                    identity,
                    id,
                    incarnation,
                    kind,
                    approval_resolution_started,
                    attachment_outcome,
                    input_command_id,
                    result,
                },
            )));
        }) {
            if approval_resolution_started {
                self.cancel_runtime_approval_resolution(&failure_id);
            }
            events.extend(self.remote_command_refusal(
                &failure_id,
                &failure_kind,
                error.to_string(),
            ));
            if is_input {
                // No worker started; this command's refusal above is final.
                if let Some(runtime) = self.runtimes.get_mut(&failure_id) {
                    runtime.input_in_flight_reply = None;
                }
                events.extend(self.discard_pending_remote_input(
                    &failure_id,
                    "Queued input was discarded because input dispatch failed. Retype it.",
                ));
                // No worker started, so no new physical input is uncertain.
                // Remove this lane's speculative busy hint, retaining the last
                // owner fact (or staying conservative when it is unavailable).
                if let Some(runtime) = self.runtimes.get_mut(&failure_id) {
                    runtime.has_unsent_user_input.store(
                        runtime
                            .input_observation
                            .is_none_or(|observation| observation.has_unsent_user_input),
                        std::sync::atomic::Ordering::Release,
                    );
                }
            }
            return events;
        }
        events
    }

    pub(crate) fn handle_remote_runtime_command_complete(
        &mut self,
        completion: super::RemoteRuntimeCommandCompletion,
    ) -> Vec<OutboundEvent> {
        let super::RemoteRuntimeCommandCompletion {
            context,
            connection_id,
            identity,
            id,
            incarnation,
            kind,
            approval_resolution_started,
            attachment_outcome,
            input_command_id,
            result,
        } = completion;
        if let super::RemoteRuntimeCommandKind::AttachmentInput(operation) = &kind {
            use gwt::project_runtime::events::OwnerAttachmentInputOutcome as Outcome;
            let current = self.attachment_operation_is_current(operation)
                && context == operation.context
                && connection_id == operation.connection_id
                && identity == operation.identity
                && id == operation.id
                && incarnation == operation.expected_target.runtime_incarnation;
            let receipt = attachment_outcome.filter(|receipt| receipt.tag == "attachment_input_receipt"
                && receipt.schema_version == 1 && receipt.pane_id == operation.owner_pane_id
                && receipt.incarnation == operation.expected_target.runtime_incarnation
                && receipt.session_id == operation.expected_target.session_id
                && match receipt.outcome {
                    Outcome::Written => receipt.reason.is_none(),
                    Outcome::NotStarted => matches!(receipt.reason, Some(gwt::project_runtime::events::OwnerAttachmentInputReason::TargetUnavailable | gwt::project_runtime::events::OwnerAttachmentInputReason::WriterUnavailable)),
                    Outcome::OutcomeUnknown => receipt.reason == Some(gwt::project_runtime::events::OwnerAttachmentInputReason::WriteUncertain),
                });
            let (phase, message) = match (current, result.is_ok(), receipt.as_ref().map(|r| r.outcome)) {
                (true, true, Some(Outcome::Written)) => (super::AttachmentProgressPhase::Attached, None),
                (true, true, Some(Outcome::NotStarted)) => (super::AttachmentProgressPhase::Failed,
                    Some("Attachment was not sent. The original target or physical writer is unavailable.")),
                _ => (super::AttachmentProgressPhase::OutcomeUnknown,
                    Some("Attachment outcome unknown. Some bytes may have reached the original target. Do not resend automatically.")),
            };
            // A physical observation may update only this same producer. It is
            // never the proof used to choose the public attachment outcome.
            if current && result.is_ok() {
                if let Some(observation) = receipt.and_then(|receipt| receipt.input_observation) {
                    let runtime = self.runtimes.get_mut(&id).expect("fenced attachment input");
                    if runtime
                        .input_observation
                        .is_none_or(|old| old.revision <= observation.revision)
                    {
                        runtime.has_unsent_user_input.store(
                            observation.has_unsent_user_input || runtime.input_delivery_pending(),
                            std::sync::atomic::Ordering::Release,
                        );
                        runtime.observe_input(Some(observation));
                    }
                    if !observation.has_unsent_user_input
                        && !self.runtimes[&id].input_delivery_pending()
                    {
                        self.flush_pending_pm_wake(&id);
                    }
                }
            }
            return vec![operation.progress(phase, message)];
        }
        // A discarded lane has already reported its outcome. Ignore its late
        // completion even when the owner/runtime fence no longer matches.
        if input_command_id.is_some_and(|token| {
            self.runtimes
                .get(&id)
                .is_none_or(|runtime| runtime.input_in_flight != Some((connection_id, token)))
        }) {
            return Vec::new();
        }
        if !self.project_owner_event_is_current(&context, connection_id, &identity)
            || !self.remote_runtime_is_current(&context, &identity, &id, incarnation)
        {
            if input_command_id.is_some() {
                return self.discard_pending_remote_input(
                    &id,
                    "Queued input was discarded because the pane owner changed. Retype it.",
                );
            }
            return Vec::new();
        }
        if matches!(kind, super::RemoteRuntimeCommandKind::Resize)
            && self
                .runtimes
                .get(&id)
                .is_some_and(|runtime| runtime.exit_confirmed)
        {
            return Vec::new();
        }
        if let Some(token) = input_command_id {
            let runtime = self.runtimes.get_mut(&id).expect("fenced input ACK");
            if runtime.input_in_flight != Some((connection_id, token)) {
                return Vec::new();
            }
            runtime.input_in_flight = None;
            runtime.input_in_flight_reply = None;
        }
        if let super::RemoteRuntimeCommandKind::Input {
            reply_client: None,
            request_id: Some(request_id),
        } = &kind
        {
            self.settle_decision_answer(*request_id, result.is_ok());
            self.settle_pm_delivery(*request_id, result.is_ok());
        }
        let observation = match result {
            Err(error) => {
                if approval_resolution_started {
                    self.cancel_runtime_approval_resolution(&id);
                }
                // The text of gwt met a question on the screen, and none of it was
                // written. Keys pressed in the terminal answer that question.
                let keys = if input_command_id.is_some()
                    && error == gwt::project_runtime::events::QUESTION_ON_SCREEN
                {
                    self.take_pending_keys(&id)
                } else {
                    Vec::new()
                };
                // Only these say that no Enter was pressed for it. After any other
                // the PM may still read it.
                if let super::RemoteRuntimeCommandKind::Input {
                    reply_client: Some(client_id),
                    request_id: Some(request),
                } = &kind
                {
                    use gwt::project_runtime::events::{QUESTION_CAME_UP, QUESTION_ON_SCREEN};
                    use gwt_terminal::submit::{ENTER_IS_NOT_FOR_THE_TEXT, WORDS_WAIT};
                    let is_held_back = [QUESTION_ON_SCREEN, QUESTION_CAME_UP]
                        .contains(&error.as_str())
                        || [ENTER_IS_NOT_FOR_THE_TEXT, WORDS_WAIT]
                            .iter()
                            .any(|why| error.contains(why));
                    if !is_held_back {
                        self.with_pm_words(|words| words.lose_track(client_id, *request));
                    }
                }
                let mut events = self.remote_command_refusal(&id, &kind, error);
                if input_command_id.is_some() {
                    events.extend(self.discard_pending_remote_input(
                        &id,
                        "Queued input was discarded because earlier input failed. Retype it.",
                    ));
                }
                for (command, kind) in keys {
                    events.extend(self.queue_remote_runtime_command(&id, command, kind));
                }
                return events;
            }
            Ok(observation) => observation,
        };
        if let Some(observation) = observation {
            let runtime = self.runtimes.get_mut(&id).expect("fenced remote input");
            runtime.observe_input(Some(observation));
        }
        if observation.is_some() || input_command_id.is_some() {
            let runtime = self.runtimes.get_mut(&id).expect("fenced input completion");
            let busy = runtime
                .input_observation
                .is_none_or(|retained| retained.has_unsent_user_input)
                || runtime.input_delivery_pending();
            runtime
                .has_unsent_user_input
                .store(busy, std::sync::atomic::Ordering::Release);
            if !busy {
                self.flush_pending_pm_wake(&id);
            }
        }
        let mut events = match kind {
            super::RemoteRuntimeCommandKind::Input {
                reply_client: Some(client_id),
                request_id,
            } => {
                let mut message_id = None;
                if let Some(request) = request_id {
                    self.with_pm_words(|words| {
                        if let Some(id) = words.arrived(&client_id, request) {
                            message_id = Some(id);
                        }
                    });
                }
                vec![OutboundEvent::reply(
                    client_id,
                    BackendEvent::PaneSendResult {
                        ok: true,
                        window_id: Some(id.clone()),
                        error: None,
                        request_id,
                        message_id,
                    },
                )]
            }
            kind @ (super::RemoteRuntimeCommandKind::Stop
            | super::RemoteRuntimeCommandKind::ReleaseSeat) => {
                if matches!(kind, super::RemoteRuntimeCommandKind::ReleaseSeat) {
                    self.mark_seat_released(&id);
                }
                if let Some(runtime) = self.runtimes.get_mut(&id) {
                    runtime.exit_confirmed = true;
                    runtime.status = WindowProcessStatus::Stopped;
                    runtime.status_revision = runtime.status_revision.saturating_add(1);
                }
                self.apply_owner_status_projection(&id, WindowProcessStatus::Stopped, None)
            }
            _ => Vec::new(),
        };
        // Only this lane's exact ACK advances it. Mobile input also publishes
        // observations through this handler and must not release a desktop write.
        if input_command_id.is_some() {
            let next = self
                .runtimes
                .get_mut(&id)
                .and_then(|runtime| runtime.pending_input_commands.pop_front());
            if let Some((command, kind)) = next {
                events.extend(self.queue_remote_runtime_command(&id, command, kind));
            }
        }
        events
    }

    /// Repair uses the owner's semantic history; the live cache is visible-only.
    pub(crate) fn client_pane_snapshot_repair_events(
        &mut self,
        client_id: &str,
        pane_ids: &[String],
    ) -> Vec<OutboundEvent> {
        let mut events = Vec::new();
        for id in pane_ids {
            events.extend(self.request_owner_snapshot(id, Some(client_id.to_string())));
        }
        events
    }

    /// The screens of the named terminals of this project, for one client: a
    /// terminal that was given another session needs its own screen only.
    pub(crate) fn terminal_snapshot_events(
        &mut self,
        client_id: &str,
        context: &ProjectContext,
        mut ids: Vec<String>,
    ) -> Vec<OutboundEvent> {
        ids.sort();
        ids.dedup();
        ids.retain(|id| self.project_key_for_window(id) == Some(&context.project_key));
        let mut events = Vec::new();
        for (id, screen) in self.launch_error_screens(context) {
            if ids.contains(&id) {
                events.push(terminal_snapshot_reply(client_id, id, screen, None));
            }
        }
        events.extend(self.client_pane_snapshot_repair_events(client_id, &ids));
        events
    }

    pub(crate) fn pane_send_input_events(
        &mut self,
        client_id: ClientId,
        session_id: &str,
        text: &str,
        request_id: Option<u64>,
    ) -> Vec<OutboundEvent> {
        let target = self.tabs.iter().find_map(|tab| {
            tab.workspace
                .persisted()
                .windows
                .iter()
                .find(|window| window.session_id.as_deref() == Some(session_id))
                .map(|window| combined_window_id(&tab.id, &window.id))
        });
        let Some(window_id) = target else {
            return vec![OutboundEvent::reply(
                client_id,
                BackendEvent::PaneSendResult {
                    ok: false,
                    window_id: None,
                    error: Some(format!("no pane bound to session {session_id}")),
                    request_id,
                    message_id: None,
                },
            )];
        };
        self.pane_send_input_to_window_events(client_id, &window_id, text, request_id)
    }

    /// The window that the project's list binds to this session.
    pub(super) fn project_window_of_session(
        &self,
        project_key: &gwt_core::repo_hash::ProjectKey,
        session_id: &str,
    ) -> Option<String> {
        self.tabs
            .iter()
            .filter(|tab| self.project_key_for_tab(&tab.id) == Some(project_key))
            .find_map(|tab| {
                let mut windows = tab.workspace.persisted().windows.iter();
                windows
                    .find(|window| window.session_id.as_deref() == Some(session_id))
                    .map(|window| combined_window_id(&tab.id, &window.id))
            })
    }

    pub(crate) fn pane_send_input_for_project_events(
        &mut self,
        client_id: ClientId,
        project_key: &gwt_core::repo_hash::ProjectKey,
        session_id: &str,
        text: &str,
        request_id: Option<u64>,
    ) -> Vec<OutboundEvent> {
        self.write_to_project_session(
            client_id,
            project_key,
            session_id,
            request_id,
            |id, incarnation| gwt::project_runtime::events::OwnerCommand::SendInput {
                id,
                incarnation,
                text: text.to_string(),
            },
        )
    }

    /// A person's choice for the question that an agent asks in its terminal.
    pub(crate) fn answer_agent_question_events(
        &mut self,
        client_id: ClientId,
        project_key: &gwt_core::repo_hash::ProjectKey,
        session_id: &str,
        asking: String,
        answers: Vec<gwt::project_runtime::agent_question::QuestionAnswer>,
        request_id: Option<u64>,
    ) -> Vec<OutboundEvent> {
        self.write_to_project_session(
            client_id,
            project_key,
            session_id,
            request_id,
            |id, incarnation| gwt::project_runtime::events::OwnerCommand::AnswerQuestion {
                id,
                incarnation,
                asking,
                answers,
            },
        )
    }

    fn write_to_project_session(
        &mut self,
        client_id: ClientId,
        project_key: &gwt_core::repo_hash::ProjectKey,
        session_id: &str,
        request_id: Option<u64>,
        command: impl FnOnce(String, u64) -> gwt::project_runtime::events::OwnerCommand,
    ) -> Vec<OutboundEvent> {
        let Some(window_id) = self.project_window_of_session(project_key, session_id) else {
            return vec![OutboundEvent::reply(
                client_id,
                BackendEvent::PaneSendResult {
                    ok: false,
                    window_id: None,
                    error: Some("no pane bound to this project session".into()),
                    request_id,
                    message_id: None,
                },
            )];
        };
        self.write_to_window_events(client_id, &window_id, request_id, command)
    }

    /// Tell the open agents of the tasks that no longer wait for a sign-in to go
    /// on, whoever put them back: the person, the Project Manager, or gwt when
    /// it saw the new sign-in (FR-180).
    pub(crate) fn sign_in_waits_over_events(
        &mut self,
        project_root: &std::path::Path,
        inbox: &[gwt::SchedulerInboxItem],
    ) -> Vec<OutboundEvent> {
        let Some(context) = self.project_context_for_root(project_root) else {
            return Vec::new();
        };
        let Some(state) = self.project_state_mut(&context) else {
            return Vec::new();
        };
        let waiting = inbox
            .iter()
            .filter(|item| {
                item.state == gwt::MonitorInboxState::NeedsHuman
                    && item
                        .error_message
                        .as_deref()
                        .is_some_and(|reason| reason.contains(" reauthentication required"))
            })
            .map(|item| item.issue.number)
            .collect();
        // After a restart the first list may already hold a task that was put
        // back. Its window still says that the agent stopped there.
        let waited = state.signed_out_tasks.replace(waiting);
        let mut put_back = std::collections::BTreeSet::new();
        for item in inbox {
            let goes_on = matches!(
                item.state,
                gwt::MonitorInboxState::Queued | gwt::MonitorInboxState::Launched
            );
            let waited = waited
                .as_ref()
                .is_none_or(|waited| waited.contains(&item.issue.number));
            if goes_on && waited {
                put_back.insert(item.issue.number);
            }
        }
        if put_back.is_empty() {
            return Vec::new();
        }
        self.go_on_after_sign_in_events(&context, &put_back)
    }

    /// An agent whose tool was signed out stays open at its prompt, so putting
    /// its task back starts nothing new. It is told to go on instead. Signed
    /// out still, it says so again, and the task waits for the person again.
    /// The Project Manager stands the same way, and no round reaches it while
    /// it waits, so it is started on its round here, unless it is paused: once,
    /// however many tasks go on.
    pub(crate) fn go_on_after_sign_in_events(
        &mut self,
        context: &super::ProjectContext,
        issues: &std::collections::BTreeSet<u64>,
    ) -> Vec<OutboundEvent> {
        let pm_paused = {
            use gwt::pm_registry::{load_pm_prefs, pm_prefs_path_for_repo_path};
            load_pm_prefs(&pm_prefs_path_for_repo_path(&context.project_root))
                .is_ok_and(|prefs| prefs.settings.paused)
        };
        let mut stopped = Vec::new();
        for tab in &self.tabs {
            if tab.project_root != context.project_root {
                continue;
            }
            for window in &tab.workspace.persisted().windows {
                let id = combined_window_id(&tab.id, &window.id);
                let signed_out = self
                    .window_details
                    .get(&id)
                    .is_some_and(|detail| detail.contains(" reauthentication required"));
                if !signed_out {
                    continue;
                }
                if window
                    .linked_issue_number
                    .is_some_and(|issue| issues.contains(&issue))
                {
                    stopped.push((id, format!("{GO_ON_AFTER_SIGN_IN}\r")));
                } else if !pm_paused && self.window_is_pm(&tab.project_root, &id, window) {
                    let round = gwt::pm_registry::PM_PERIODIC_WAKE_INSTRUCTION;
                    stopped.push((id, super::pm::supervision_prompt(round)));
                }
            }
        }
        let mut events = Vec::new();
        for (id, text) in stopped {
            let Some(runtime) = self
                .runtimes
                .get(&id)
                .filter(|runtime| !runtime.exit_confirmed)
            else {
                continue;
            };
            let command = gwt::project_runtime::events::OwnerCommand::SendInput {
                id: runtime.owner_pane_id.clone(),
                incarnation: runtime.incarnation,
                text,
            };
            events.extend(self.queue_remote_runtime_command(
                &id,
                command,
                super::RemoteRuntimeCommandKind::Input {
                    reply_client: None,
                    request_id: None,
                },
            ));
        }
        events
    }

    pub(crate) fn pane_send_input_to_window_events(
        &mut self,
        client_id: ClientId,
        window_id: &str,
        text: &str,
        request_id: Option<u64>,
    ) -> Vec<OutboundEvent> {
        self.write_to_window_events(client_id, window_id, request_id, |id, incarnation| {
            gwt::project_runtime::events::OwnerCommand::SendInput {
                id,
                incarnation,
                text: text.to_string(),
            }
        })
    }

    fn write_to_window_events(
        &mut self,
        client_id: ClientId,
        window_id: &str,
        request_id: Option<u64>,
        command: impl FnOnce(String, u64) -> gwt::project_runtime::events::OwnerCommand,
    ) -> Vec<OutboundEvent> {
        let kind = super::RemoteRuntimeCommandKind::Input {
            reply_client: Some(client_id),
            request_id,
        };
        let Some(runtime) = self.runtimes.get(window_id) else {
            return self.remote_command_refusal(
                window_id,
                &kind,
                "no live runtime for remote pane".into(),
            );
        };
        let command = command(runtime.owner_pane_id.clone(), runtime.incarnation);
        self.queue_remote_runtime_command(window_id, command, kind)
    }

    /// Issue #9048: a window that still starts has no program to read a key.
    /// The key is not kept for later: it could answer a question that shows
    /// up while the program starts. The person is told to type it again.
    fn input_while_starting(&self, id: &str, data: &str) -> Vec<OutboundEvent> {
        if gwt_terminal::pty::is_terminal_report(data.as_bytes()) {
            return Vec::new();
        }
        let Some(key) = self.project_key_for_window(id).cloned() else {
            return Vec::new();
        };
        vec![OutboundEvent::project(
            key,
            BackendEvent::WindowCommandError {
                id: id.to_string(),
                operation: "input_while_starting".into(),
                message: "the window is still starting".into(),
            },
        )]
    }

    pub(crate) fn terminal_input_events(&mut self, id: &str, data: &str) -> Vec<OutboundEvent> {
        let kind = super::RemoteRuntimeCommandKind::Input {
            reply_client: None,
            request_id: None,
        };
        if !self.runtimes.contains_key(id)
            && self
                .pending_launch_completions
                .get(id)
                .is_some_and(|pending| pending.launch_in_flight)
        {
            return self.input_while_starting(id, data);
        }
        let Some(runtime) = self.runtimes.get_mut(id) else {
            return self.remote_command_refusal(id, &kind, "no remote pane is installed".into());
        };
        // An ended program can leave the page reporting the pointer. There is
        // nobody to tell, and nobody typed anything that was lost.
        if runtime.exit_confirmed && gwt_terminal::pty::is_terminal_report(data.as_bytes()) {
            return Vec::new();
        }
        // A scheduling hint only. The project owner rechecks its physical
        // composer before every wake and repairs this cache after input ACK.
        for byte in data.bytes() {
            match byte {
                b'\r' | b'\n' | 3 | 4 | 21 => runtime
                    .has_unsent_user_input
                    .store(false, std::sync::atomic::Ordering::Release),
                32..=255 => runtime
                    .has_unsent_user_input
                    .store(true, std::sync::atomic::Ordering::Release),
                _ => {}
            }
        }
        let command = gwt::project_runtime::events::OwnerCommand::Input {
            id: runtime.owner_pane_id.clone(),
            incarnation: runtime.incarnation,
            data: data.as_bytes().to_vec(),
        };
        self.queue_remote_runtime_command(id, command, kind)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn queue_window_close_finalizer(
        &mut self,
        window_id: &str,
        close_project_root: Option<std::path::PathBuf>,
        closing_session_id: Option<String>,
        pm_close: bool,
        closing_window_generation: Option<u64>,
        peer_reply: Option<PeerPaneCloseReply>,
        closed: super::ClosedWindow,
    ) {
        let _ = initialize_process_window_close_finalizer();
        let cancelled = self.discard_recovering_remote_commands(window_id);
        if !cancelled.is_empty() {
            self.proxy.send(UserEvent::Dispatch(cancelled));
        }
        let discarded_input = self.discard_pending_remote_input(
            window_id,
            "Queued input was discarded because the pane closed. Retype it.",
        );
        if !discarded_input.is_empty() {
            self.proxy.send(UserEvent::Dispatch(discarded_input));
        }
        let runtime = self.runtimes.remove(window_id);
        let pending = self.pending_launch_completions.remove(window_id);
        if let Some(pending) = &pending {
            pending
                .current
                .store(false, std::sync::atomic::Ordering::Release);
        }
        self.active_agent_sessions.remove(window_id);
        let window_id = window_id.to_string();
        let scheduler_window_id = window_id.clone();
        // A detached close may finish after this project has reopened. Keep
        // its completion in the captured generation, like other GUI workers.
        let proxy = close_project_root
            .as_deref()
            .and_then(|root| self.project_context_for_root(root))
            .map(|context| self.proxy.for_project(context))
            .unwrap_or_else(|| self.proxy.clone());
        let generations = Arc::clone(&self.window_lifecycle_generations);
        let task: WindowCloseFinalizerTask = Box::new(move || {
            let mut owner_pane = None;
            let mut stage = "cancel_launch";
            let mut process_may_remain = true;
            let mut pm_outcome: Option<gwt::project_runtime::pm_delivery::PmLifecycleOutcome> =
                None;
            let result = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|error| error.to_string())
                .and_then(|executor| {
                    executor.block_on(async {
                        if let Some(pending) = &pending {
                            super::cancel_remote_owner_launch(
                                &pending.owner_pane_id,
                                &pending.operation_id,
                                &pending.client_cell,
                                &pending.cancel_ack,
                            )
                            .await?;
                        }
                        if let Some(runtime) = runtime.filter(|runtime| {
                            !pending.as_ref().is_some_and(|pending| {
                                pending.owner_pane_id == runtime.owner_pane_id
                            })
                        }) {
                            stage = "owner_close";
                            owner_pane = Some((runtime.owner_pane_id.clone(), runtime.incarnation));
                            let receipt = tokio::time::timeout(
                                Duration::from_secs(120),
                                runtime.client.command(
                                    gwt::project_runtime::events::OwnerCommand::Close {
                                        id: runtime.owner_pane_id.clone(),
                                        incarnation: runtime.incarnation,
                                    },
                                ),
                            )
                            .await
                            .map_err(|_| "project close timed out".to_string())??;
                            if receipt["id"].as_str() != Some(runtime.owner_pane_id.as_str())
                                || receipt["incarnation"].as_u64() != Some(runtime.incarnation)
                            {
                                return Err("project close receipt identity changed".into());
                            }
                            if receipt["closed"] != true
                                || receipt["explicit_stop"] == true
                                || receipt["retained_window"] == true
                            {
                                return Err("project close did not remove the owned window".into());
                            }
                            stage = "after_close";
                            process_may_remain = false;
                            pm_outcome = receipt
                                .get("pm_lifecycle")
                                .filter(|value| !value.is_null())
                                .map(|value| serde_json::from_value(value.clone()))
                                .transpose()
                                .map_err(|error| error.to_string())?;
                        } else if pending.is_none() && !closed.had_ended {
                            stage = "owner_close";
                            return Err(
                                "exact remote runtime is unavailable; close was not confirmed"
                                    .to_string(),
                            );
                        }
                        Ok(())
                    })
                });
            if let Some((owner_pane_id, incarnation)) = owner_pane {
                tracing::info!(
                    target: "gwt.pane.teardown",
                    stage = "owner_close_result",
                    window_id = %window_id,
                    owner_pane_id = %owner_pane_id,
                    incarnation,
                    ok = result.is_ok(),
                    reason = result.as_ref().err().map_or("", String::as_str),
                    "owner window close result"
                );
            }
            if let Some(reply) = peer_reply {
                proxy.send(UserEvent::Dispatch(vec![OutboundEvent::reply(
                    reply.client_id,
                    BackendEvent::PaneCloseResult {
                        ok: result.is_ok(),
                        window_id: window_id.clone(),
                        reason: result.as_ref().err().cloned(),
                    },
                )]));
            }
            settle_window_lifecycle_generation(&generations, &window_id, closing_window_generation);
            let pm_status =
                pm_outcome
                    .as_ref()
                    .zip(close_project_root.as_ref())
                    .map(|(outcome, root)| {
                        gwt::project_runtime::pm_delivery::pm_status_from_launch_prefs(
                            &gwt_core::paths::gwt_sessions_dir(),
                            root,
                            &outcome.prefs,
                            None,
                        )
                    });
            let pm_deregistered = pm_outcome
                .as_ref()
                .is_some_and(|outcome| outcome.deregistered);
            proxy.send(UserEvent::WindowCloseFinalized {
                window_id,
                project_root: close_project_root,
                closing_session_id,
                pm_close,
                pm_deregistered,
                pm_status,
                monitor_result: match result {
                    Ok(()) => WindowCloseMonitorResult::Noop,
                    Err(error) => WindowCloseMonitorResult::Failed(super::WindowCloseFailure {
                        stage,
                        error,
                        process_may_remain,
                        window: closed,
                    }),
                },
            });
        });
        // Keep a recoverable copy of the task so a saturated or unavailable
        // runtime cannot turn an accepted close into leaked process ownership.
        let pending = Arc::new(Mutex::new(Some(task)));
        let scheduled = Arc::clone(&pending);
        if let Err(error) = self.blocking_tasks.try_spawn(move || {
            if let Some(task) = scheduled
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
            {
                task();
            }
        }) {
            tracing::warn!(
                target: "gwt.pane.teardown",
                window_id = %scheduler_window_id,
                %error,
                "close finalizer scheduler failed; using a detached thread"
            );
            let fallback = Arc::clone(&pending);
            if let Err(fallback_error) = spawn_window_close_fallback_thread(Box::new(move || {
                if let Some(task) = fallback
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take()
                {
                    task();
                }
            })) {
                tracing::error!(
                    target: "gwt.pane.teardown",
                    window_id = %scheduler_window_id,
                    %fallback_error,
                    "close finalizer fallback thread could not be started; using process-owned worker"
                );
                let task = pending
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take();
                if let Some(task) = task {
                    if enqueue_process_window_close_finalizer(task).is_err() {
                        tracing::error!(
                            target: "gwt.pane.teardown",
                            window_id = %scheduler_window_id,
                            "process-owned close finalizer queue disconnected after close acceptance"
                        );
                    }
                }
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn stop_window_runtime(&mut self, window_id: &str) {
        let events = self.stop_window_events(window_id);
        if !events.is_empty() {
            self.proxy.send(UserEvent::Dispatch(events));
        }
    }

    /// GUI shutdown detaches its caches; owner residency performs the exact lifetime drain.
    pub(crate) fn stop_all_runtimes(&mut self) {
        // Revoke before detaching: queued native inputs may outlive the GUI,
        // and the exit backstop does not run MobileHost's Drop fallback.
        self.mobile_host
            .authorization()
            .write()
            .unwrap_or_else(|error| error.into_inner())
            .disable();
        let ids = self.runtimes.keys().cloned().collect();
        self.stop_runtimes_in_shutdown_order(ids);
    }
    pub(super) fn stop_runtimes_in_shutdown_order(&mut self, ids: Vec<String>) {
        stop_all_before_joining(ids, |id| self.runtimes.remove(&id), drop);
    }
}

#[cfg(test)]
mod submit_split_tests {
    use super::{
        drive_verified_pane_submit, pane_input_body_bytes, split_pane_submit,
        VerifiedPaneSubmitOutcome,
    };

    /// Issue #4909 AC-2 / AC-3: the exact bytes the injection layer writes for
    /// a prompt that carries an `@` mention, a leading `/`, and two lines.
    /// With bracketed paste on, the body is one paste and the submit byte is
    /// still a separate write; with it off, the raw path is byte-identical to
    /// before.
    #[test]
    fn injected_body_is_wrapped_as_a_paste_only_when_the_composer_accepts_pastes() {
        let prompt = "/mnt/work/notes.md\n@agent-1 please review\r";
        let body = "/mnt/work/notes.md\n@agent-1 please review";
        assert_eq!(
            pane_input_body_bytes(body, true).expect("safe pasted body"),
            [b"\x1b[200~".as_slice(), body.as_bytes(), b"\x1b[201~"].concat()
        );
        assert_eq!(
            pane_input_body_bytes(body, false).expect("safe raw body"),
            body.as_bytes()
        );

        for bracketed_paste in [true, false] {
            let writes = std::cell::RefCell::new(Vec::<Vec<u8>>::new());
            let outcome = drive_verified_pane_submit(
                prompt,
                bracketed_paste,
                1,
                |bytes| {
                    writes.borrow_mut().push(bytes.to_vec());
                    Ok(())
                },
                |_| {},
                || Ok(true),
            )
            .expect("delivered");
            assert_eq!(
                outcome,
                VerifiedPaneSubmitOutcome::Verified { submit_attempts: 1 }
            );
            let expected_body = if bracketed_paste {
                format!("\x1b[200~{body}\x1b[201~").into_bytes()
            } else {
                body.as_bytes().to_vec()
            };
            assert_eq!(
                *writes.borrow(),
                vec![expected_body, b"\r".to_vec()],
                "bracketed_paste={bracketed_paste}: body in one write, submit byte on its own"
            );
        }
    }

    /// Issue #5839: Windows Codex interprets these as keys even inside a
    /// bracketed paste. Refuse the entire body before staging any bytes.
    #[test]
    fn notification_control_keys_are_refused_before_any_write() {
        for body in ["notice \x14suffix", "notice \x1bORsuffix"] {
            for bracketed_paste in [false, true] {
                let mut writes = Vec::new();
                let result = drive_verified_pane_submit(
                    &format!("{body}\r"),
                    bracketed_paste,
                    1,
                    |bytes| {
                        writes.push(bytes.to_vec());
                        Ok(())
                    },
                    |_| {},
                    || Ok(true),
                );
                assert!(result.is_err(), "control keys must not reach the TUI");
                assert!(writes.is_empty(), "refuse before staging the body");
            }
        }
    }

    /// SPEC-3431 FR-108c: the body and the submit byte must be separable, so
    /// the writer can put the carriage return in its own PTY write. A single
    /// write of `body + CR` is what the TUIs mis-read as a literal newline.
    #[test]
    fn carriage_return_is_separated_from_the_body() {
        assert_eq!(split_pane_submit("digest.\r"), ("digest.", Some("\r")));
        assert_eq!(split_pane_submit("digest.\n"), ("digest.", Some("\n")));
    }

    /// Issue #3705 AC-3: a stalled teardown must name the pane, not just say
    /// that "something" blocked, so logs can pinpoint which close froze pane.*.
    #[test]
    fn pane_teardown_stall_message_names_the_window() {
        let message = super::pane_teardown_stall_message("tab-1::agent-4", "join", 1500);
        assert!(
            message.contains("tab-1::agent-4"),
            "stall log must name the pane, got: {message}"
        );
        assert!(message.contains("join"), "stall log must name the stage");
        assert!(
            message.contains("1500"),
            "stall log must include elapsed_ms"
        );
    }

    /// A CRLF terminator is one submit, not a body that ends in CR: stripping
    /// only the LF would leave a stray carriage return glued to the text.
    #[test]
    fn crlf_is_treated_as_a_single_submit_terminator() {
        assert_eq!(split_pane_submit("digest.\r\n"), ("digest.", Some("\r\n")));
    }

    /// Input without a terminator is not a submit — `terminal_input` forwards
    /// raw keystrokes through the same writer and must stay byte-exact.
    #[test]
    fn payload_without_a_terminator_is_written_whole() {
        assert_eq!(split_pane_submit("partial"), ("partial", None));
        assert_eq!(split_pane_submit(""), ("", None));
    }

    /// A bare terminator (the submit-only follow-up a caller may send) keeps an
    /// empty body so the writer skips the first write entirely.
    #[test]
    fn bare_terminator_has_an_empty_body() {
        assert_eq!(split_pane_submit("\r"), ("", Some("\r")));
    }

    #[test]
    fn same_operation_recovery_writes_only_submit_and_honors_a_late_ack() {
        use gwt::pm_registry::{self, PmDeliveryReceiptStatus};
        use gwt_core::test_support::{env_lock, ScopedEnvOverride, ScopedGwtHome};

        let _env_lock = env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(home.path());
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "target-session");
        let repo = home.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        let operation_id = "72fc3cd4-ad49-43e3-bf3d-d791357643a3";
        let body = "protected body\n\nsecond paragraph\n";
        let prompt = pm_registry::protected_pm_delivery_prompt(operation_id, body).unwrap();
        let receipt_path = pm_registry::pm_delivery_receipts_path_for_repo_path(&repo);
        pm_registry::prepare_pm_delivery_receipt(
            &receipt_path,
            &pm_registry::PmDeliveryReceipt {
                grok_prompt: None,
                operation_id: operation_id.into(),
                recorded_at: "2026-08-13T00:00:00Z".into(),
                status: PmDeliveryReceiptStatus::Prepared,
                principal_session_id: "pm-session".into(),
                target_window_id: "tab-1::agent-1".into(),
                target_session_id: "target-session".into(),
                body_sha256: pm_registry::pm_delivery_prompt_sha256(body),
                reason: None,
            },
        )
        .unwrap();
        let composer = std::cell::RefCell::new(String::new());
        let lose_submit = std::cell::Cell::new(true);
        let body_writes = std::cell::Cell::new(0);
        let submit_writes = std::cell::Cell::new(0);
        let mut receive = |bytes: &[u8]| {
            if bytes == b"\r" {
                submit_writes.set(submit_writes.get() + 1);
                if !lose_submit.get() {
                    let submitted = std::mem::take(&mut *composer.borrow_mut());
                    gwt::cli::hook::pm_loop_stop_check::handle_delivery_acknowledgement(
                        &repo,
                        &serde_json::json!({"prompt": submitted}).to_string(),
                    );
                }
            } else {
                body_writes.set(body_writes.get() + 1);
                let pasted = std::str::from_utf8(bytes)
                    .unwrap()
                    .strip_prefix("\x1b[200~")
                    .and_then(|text| text.strip_suffix("\x1b[201~"))
                    .expect("the complete multiline body is one bracketed paste");
                composer.borrow_mut().push_str(pasted);
            }
            Ok(())
        };
        let verified = || {
            Ok(
                pm_registry::pm_delivery_receipt_for_operation(&receipt_path, operation_id)
                    .unwrap()
                    .unwrap()
                    .status
                    == PmDeliveryReceiptStatus::Verified,
            )
        };
        let first =
            drive_verified_pane_submit(&prompt, true, 2, &mut receive, |_| {}, verified).unwrap();
        assert!(matches!(
            first,
            VerifiedPaneSubmitOutcome::Unverified { .. }
        ));
        assert_eq!(*composer.borrow(), prompt.trim_end_matches('\r'));
        lose_submit.set(false);
        let recovered =
            drive_verified_pane_submit("\r", false, 2, &mut receive, |_| {}, verified).unwrap();
        assert_eq!(
            recovered,
            VerifiedPaneSubmitOutcome::Verified { submit_attempts: 1 }
        );
        assert!(composer.borrow().is_empty());
        assert_eq!(body_writes.get(), 1);
        assert_eq!(submit_writes.get(), 3);
        drive_verified_pane_submit(
            "\r",
            false,
            2,
            |_| panic!("late acknowledged replay must not write"),
            |_| {},
            verified,
        )
        .unwrap();
    }

    #[test]
    fn unverified_submit_retries_only_the_carriage_return() {
        let writes = std::cell::RefCell::new(Vec::new());

        let outcome = drive_verified_pane_submit(
            "protected body\r",
            false,
            2,
            |bytes| {
                writes
                    .borrow_mut()
                    .push(String::from_utf8(bytes.to_vec()).expect("utf8 input"));
                Ok(())
            },
            |_| {},
            || Ok(writes.borrow().len() == 3),
        )
        .expect("second submit is verified");

        assert_eq!(*writes.borrow(), ["protected body", "\r", "\r"]);
        assert_eq!(
            outcome,
            VerifiedPaneSubmitOutcome::Verified { submit_attempts: 2 }
        );
    }

    #[test]
    fn delayed_ack_before_retry_suppresses_the_extra_carriage_return() {
        let writes = std::cell::RefCell::new(Vec::new());
        let acknowledged = std::cell::Cell::new(false);
        let settles = std::cell::Cell::new(0_usize);

        let outcome = drive_verified_pane_submit(
            "protected body\r",
            false,
            2,
            |bytes| {
                writes
                    .borrow_mut()
                    .push(String::from_utf8(bytes.to_vec()).expect("utf8 input"));
                Ok(())
            },
            |_| {
                let next = settles.get() + 1;
                settles.set(next);
                if next == 2 {
                    acknowledged.set(true);
                }
            },
            || Ok(acknowledged.get()),
        )
        .expect("delayed acknowledgement settles the original submit");

        assert_eq!(*writes.borrow(), ["protected body", "\r"]);
        assert_eq!(
            outcome,
            VerifiedPaneSubmitOutcome::Verified { submit_attempts: 1 }
        );
    }

    #[test]
    fn final_submit_gets_an_ack_grace_period() {
        let writes = std::cell::RefCell::new(Vec::new());
        let acknowledged = std::cell::Cell::new(false);
        let settles = std::cell::Cell::new(0_usize);

        let outcome = drive_verified_pane_submit(
            "protected body\r",
            false,
            1,
            |bytes| {
                writes
                    .borrow_mut()
                    .push(String::from_utf8(bytes.to_vec()).expect("utf8 input"));
                Ok(())
            },
            |_| {
                let next = settles.get() + 1;
                settles.set(next);
                if next == 2 {
                    acknowledged.set(true);
                }
            },
            || Ok(acknowledged.get()),
        )
        .expect("final submit acknowledgement is observed during its grace period");

        assert_eq!(*writes.borrow(), ["protected body", "\r"]);
        assert_eq!(
            outcome,
            VerifiedPaneSubmitOutcome::Verified { submit_attempts: 1 }
        );
    }
}

#[cfg(test)]
mod shutdown_order_tests {
    use std::cell::RefCell;

    use super::stop_all_before_joining;

    #[test]
    fn stops_every_runtime_before_joining_any_runtime() {
        let events = RefCell::new(Vec::new());

        stop_all_before_joining(
            ["a", "b"],
            |id| {
                events.borrow_mut().push(format!("stop:{id}"));
                id
            },
            |id| events.borrow_mut().push(format!("join:{id}")),
        );

        assert_eq!(
            events.into_inner(),
            ["stop:a", "stop:b", "join:a", "join:b"]
        );
    }
}
