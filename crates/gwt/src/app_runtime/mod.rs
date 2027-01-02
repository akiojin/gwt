use super::*;

use std::time::Instant;
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

mod mobile_input;
mod mobile_panel;
mod mobile_project;

#[derive(Default)]
pub(crate) struct AppEventQueue {
    foreground: std::collections::VecDeque<UserEvent>,
    layout: std::collections::VecDeque<UserEvent>,
    background: std::collections::VecDeque<UserEvent>,
    foreground_run: usize,
    control_run: usize,
    wake_pending: bool,
    closed: bool,
}

impl AppEventQueue {
    fn close(&mut self) -> Self {
        let discarded = std::mem::take(self);
        self.closed = true;
        discarded
    }

    fn prepend(&mut self, events: Vec<UserEvent>) {
        for event in events.into_iter().rev() {
            self.enqueue(event, true);
        }
    }

    fn enqueue(&mut self, mut event: UserEvent, prepend: bool) -> bool {
        let priority = user_event_priority(&event);
        if priority == AppEventPriority::Layout {
            if let Some((index, order)) =
                self.layout.iter().enumerate().find_map(|(index, pending)| {
                    terminal_grid_coalescing_order(&event, pending).map(|order| (index, order))
                })
            {
                if order.is_lt() || (prepend && order.is_eq()) {
                    return false;
                }
                // Keep the newest update at its own arrival position relative to layout commits.
                self.layout.remove(index);
            }
        }
        if priority == AppEventPriority::Background {
            // Index of the last background event that may order this pane's
            // bytes; only other panes' outputs may sit after a mergeable slot.
            let barrier = self
                .background
                .iter()
                .rposition(|queued| !is_other_pane_owner_output(&event, queued));
            if let Some((index, order)) =
                self.background
                    .iter_mut()
                    .enumerate()
                    .find_map(|(index, pending)| {
                        // Don't move earlier bytes past a queued status,
                        // connection change, or other background event. Other
                        // panes' outputs are independent streams, so the merged
                        // slot may move behind them.
                        coalesce_owner_output(
                            &mut event,
                            pending,
                            !prepend && barrier == Some(index),
                        )
                        .map(|order| (index, order))
                    })
            {
                if order.is_lt() || (prepend && order.is_eq()) {
                    return false;
                }
                self.background.remove(index);
            }
        }
        let lane = match priority {
            AppEventPriority::Foreground => &mut self.foreground,
            AppEventPriority::Layout => &mut self.layout,
            AppEventPriority::Background => &mut self.background,
        };
        if prepend {
            lane.push_front(event);
        } else {
            lane.push_back(event);
        }
        true
    }

    pub(crate) fn push_back(
        &mut self,
        event: UserEvent,
    ) -> Result<bool, Box<tao::event_loop::EventLoopClosed<UserEvent>>> {
        if self.closed {
            return Err(Box::new(tao::event_loop::EventLoopClosed(event)));
        }
        Ok(self.enqueue(event, false))
    }

    pub(crate) fn pop_front(&mut self) -> Option<UserEvent> {
        // Bound the foreground burst so continuous input cannot starve runtime output.
        let event = if (!self.foreground.is_empty() || !self.layout.is_empty())
            && (self.background.is_empty() || self.foreground_run < 8)
        {
            self.foreground_run = (self.foreground_run + 1).min(8);
            if !self.foreground.is_empty() && (self.layout.is_empty() || self.control_run < 8) {
                self.control_run = (self.control_run + 1).min(8);
                self.foreground.pop_front()
            } else {
                self.control_run = 0;
                self.layout.pop_front()
            }
        } else {
            self.foreground_run = 0;
            // Background service must not restart the control burst and starve layout.
            self.background.pop_front()
        };
        if self.is_empty() {
            self.foreground_run = 0;
            self.control_run = 0;
        }
        event
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.foreground.is_empty() && self.layout.is_empty() && self.background.is_empty()
    }

    fn len(&self) -> usize {
        self.foreground.len() + self.layout.len() + self.background.len()
    }
}

#[cfg(test)]
fn test_monitor(config: gwt::SchedulerConfig) -> gwt::SchedulerState {
    let mut monitor = gwt::SchedulerState::new(config);
    monitor.set_source_repository(Some(("example", "repo")));
    monitor
}

#[cfg(test)]
fn test_monitor_with_prefs(
    config: gwt::SchedulerConfig,
    prefs: gwt::SchedulerPrefs,
) -> gwt::SchedulerState {
    let mut monitor = gwt::SchedulerState::with_prefs(config, prefs);
    monitor.set_source_repository(Some(("example", "repo")));
    monitor
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AppEventPriority {
    Foreground,
    Layout,
    Background,
}

fn user_event_priority(event: &UserEvent) -> AppEventPriority {
    match event {
        UserEvent::ProjectCompletion { event, .. } => user_event_priority(event),
        UserEvent::Frontend { event, .. } => match event {
            FrontendEvent::UpdateTerminalGrid { .. } => AppEventPriority::Layout,
            FrontendEvent::LoadKnowledgeBridge { .. }
            | FrontendEvent::CheckKnowledgeRevision { .. } => AppEventPriority::Background,
            _ => AppEventPriority::Foreground,
        },
        UserEvent::MobileControl(..)
        | UserEvent::MobileInput(_)
        | UserEvent::MobileResync(_)
        | UserEvent::MobileProject(_)
        | UserEvent::MobilePanel(..)
        | UserEvent::MobileResume { .. }
        | UserEvent::MobilePhoneAnswer(..)
        | UserEvent::AgentFrontend { .. }
        | UserEvent::PmConversationLoaded { .. }
        | UserEvent::MenuEvent(_)
        | UserEvent::QuitApp { .. }
        | UserEvent::ApplyUpdateStart { .. }
        | UserEvent::CancelUpdateDownload { .. }
        | UserEvent::ApplyUpdateRestartNow { .. }
        | UserEvent::ApplyUpdateGraceful { .. }
        | UserEvent::UpdateApplyResolutionFailed(_)
        | UserEvent::StartupReady
        | UserEvent::StartupStopped
        | UserEvent::GuiSliceContinue => AppEventPriority::Foreground,
        _ => AppEventPriority::Background,
    }
}

fn terminal_grid_coalescing_order(
    incoming: &UserEvent,
    pending: &UserEvent,
) -> Option<std::cmp::Ordering> {
    match (incoming, pending) {
        (
            UserEvent::ProjectCompletion { context, event },
            UserEvent::ProjectCompletion {
                context: pending_context,
                event: pending_event,
            },
        ) if context == pending_context => terminal_grid_coalescing_order(event, pending_event),
        (
            UserEvent::Frontend {
                client_id,
                client_scope,
                event: FrontendEvent::UpdateTerminalGrid { id, .. },
                received_at,
            },
            UserEvent::Frontend {
                client_id: pending_client,
                client_scope: pending_scope,
                event: FrontendEvent::UpdateTerminalGrid { id: pending_id, .. },
                received_at: pending_received_at,
            },
        ) if id == pending_id => match (client_scope, pending_scope) {
            (Some(ClientScope::Project(project)), Some(ClientScope::Project(pending_project)))
                if project == pending_project =>
            {
                Some(received_at.cmp(pending_received_at))
            }
            (None, None) if client_id == pending_client => {
                Some(received_at.cmp(pending_received_at))
            }
            _ => None,
        },
        _ => None,
    }
}

/// Skip non-output events before comparing project contexts in the queue scan.
fn is_owner_output_event(event: &UserEvent) -> bool {
    use gwt::project_runtime::events::OwnerEvent;
    match event {
        UserEvent::ProjectCompletion { event, .. } => is_owner_output_event(event),
        UserEvent::ProjectOwnerEvent { event, .. } => matches!(event, OwnerEvent::Output { .. }),
        _ => false,
    }
}

/// Whether `event` only carries what a process wrote: terminal output or a
/// line of gwt's own log. Neither starts, stops or renames anything.
pub(crate) fn only_writes_to_a_terminal(event: &UserEvent) -> bool {
    match event {
        UserEvent::DrainAppEvents
        | UserEvent::LogEntry { .. }
        | UserEvent::DaemonRuntimeOutput { .. } => true,
        #[cfg(test)]
        UserEvent::RuntimeOutput { .. } => true,
        UserEvent::ProjectCompletion { event, .. } => only_writes_to_a_terminal(event),
        event => is_owner_output_event(event),
    }
}

/// Whether two owner Output events belong to the same pane output stream.
fn same_owner_output_stream(left: &UserEvent, right: &UserEvent) -> bool {
    use gwt::project_runtime::events::OwnerEvent;
    match (left, right) {
        (
            UserEvent::ProjectCompletion { context, event },
            UserEvent::ProjectCompletion {
                context: other_context,
                event: other,
            },
        ) => context == other_context && same_owner_output_stream(event, other),
        (
            UserEvent::ProjectOwnerEvent {
                context,
                connection_id,
                identity,
                event:
                    OwnerEvent::Output {
                        id, incarnation, ..
                    },
            },
            UserEvent::ProjectOwnerEvent {
                context: other_context,
                connection_id: other_connection,
                identity: other_identity,
                event:
                    OwnerEvent::Output {
                        id: other_id,
                        incarnation: other_incarnation,
                        ..
                    },
            },
        ) => {
            context == other_context
                && connection_id == other_connection
                && identity == other_identity
                && id == other_id
                && incarnation == other_incarnation
        }
        _ => false,
    }
}

/// A queued event that cannot reorder `incoming`'s bytes: another pane's output.
fn is_other_pane_owner_output(incoming: &UserEvent, queued: &UserEvent) -> bool {
    is_owner_output_event(incoming)
        && is_owner_output_event(queued)
        && !same_owner_output_stream(incoming, queued)
}

fn coalesce_owner_output(
    incoming: &mut UserEvent,
    pending: &mut UserEvent,
    adjacent: bool,
) -> Option<std::cmp::Ordering> {
    use gwt::project_runtime::events::OwnerEvent;
    if !is_owner_output_event(incoming) || !is_owner_output_event(pending) {
        return None;
    }
    match (incoming, pending) {
        (
            UserEvent::ProjectCompletion { context, event },
            UserEvent::ProjectCompletion {
                context: previous,
                event: pending,
            },
        ) if context == previous => coalesce_owner_output(event, pending, adjacent),
        (
            UserEvent::ProjectOwnerEvent {
                context,
                connection_id,
                identity,
                event:
                    OwnerEvent::Output {
                        id,
                        incarnation,
                        data,
                        seq,
                        previous_seq,
                        screen_seq,
                        ..
                    },
            },
            UserEvent::ProjectOwnerEvent {
                context: previous_context,
                connection_id: previous_connection,
                identity: previous_identity,
                event:
                    OwnerEvent::Output {
                        id: previous_id,
                        incarnation: previous_incarnation,
                        data: pending_data,
                        seq: pending_seq,
                        previous_seq: pending_previous_seq,
                        screen_seq: pending_screen_seq,
                        ..
                    },
            },
        ) if context == previous_context
            && connection_id == previous_connection
            && identity == previous_identity
            && id == previous_id
            && incarnation == previous_incarnation =>
        {
            let order = (*seq).cmp(pending_seq);
            if adjacent
                && order.is_gt()
                && *previous_seq == Some(*pending_seq)
                && *screen_seq >= *pending_screen_seq
                && pending_data.len().saturating_add(data.len())
                    <= gwt::pane_runtime::OUTPUT_BATCH_MAX_BYTES
            {
                // The latest screen describes the entire concatenated output.
                // Carry the first predecessor so repair only runs on a real gap.
                pending_data.append(data);
                std::mem::swap(data, pending_data);
                *previous_seq = *pending_previous_seq;
                return Some(order);
            }

            // Global sequence distance is not a count of discarded output chunks.
            tracing::debug!(
                target: "gwt.terminal.delivery",
                stage = "gui_output_coalesced",
                process_id = std::process::id(),
                project_key = context.project_key.as_str(),
                connection_id = *connection_id,
                pane_id = id.as_str(),
                incarnation = *incarnation,
                discarded_count = 1u64,
                discarded_seq = (*seq).min(*pending_seq),
                retained_seq = (*seq).max(*pending_seq),
                "GUI output inbox coalesced one observation"
            );
            Some(order)
        }
        _ => None,
    }
}

#[cfg(test)]
mod priority_events_tests;

pub struct AppEventDelivery {
    proxy: EventLoopProxy<UserEvent>,
    pending: Mutex<AppEventQueue>,
}

#[derive(Clone)]
pub enum AppEventProxy {
    Real(Arc<AppEventDelivery>),
    Project {
        context: Box<ProjectContext>,
        inner: Box<AppEventProxy>,
    },
    #[cfg(test)]
    Stub(Arc<Mutex<Vec<UserEvent>>>),
    #[cfg(test)]
    Notifying {
        inner: Box<AppEventProxy>,
        sent: std::sync::mpsc::Sender<()>,
    },
}

impl AppEventProxy {
    /// Best-effort snapshot after a slow handler, excluding the active event.
    /// Profiling must not wait for a producer holding the queue mutex.
    pub(crate) fn pending_count(&self) -> Option<usize> {
        match self {
            Self::Real(delivery) => delivery.pending.try_lock().ok().map(|queue| queue.len()),
            Self::Project { inner, .. } => inner.pending_count(),
            #[cfg(test)]
            Self::Stub(events) => events.try_lock().ok().map(|events| events.len()),
            #[cfg(test)]
            Self::Notifying { inner, .. } => inner.pending_count(),
        }
    }

    pub(crate) fn for_project(&self, context: ProjectContext) -> Self {
        Self::Project {
            context: Box::new(context),
            inner: Box::new(self.clone()),
        }
    }

    pub(crate) fn new(proxy: EventLoopProxy<UserEvent>) -> Self {
        Self::Real(Arc::new(AppEventDelivery {
            proxy,
            pending: Mutex::new(AppEventQueue::default()),
        }))
    }

    pub(crate) fn send(&self, event: UserEvent) {
        let _ = self.send_event(event);
    }

    pub(crate) fn send_event(
        &self,
        event: UserEvent,
    ) -> Result<(), Box<tao::event_loop::EventLoopClosed<UserEvent>>> {
        match self {
            Self::Project { context, inner } => inner.send_event(UserEvent::ProjectCompletion {
                context: (**context).clone(),
                event: Box::new(event),
            }),
            Self::Real(delivery) => {
                let mut pending = delivery.pending.lock().expect("app event queue");
                let priority = user_event_priority(&event);
                if !pending.push_back(event)? {
                    return Ok(());
                }
                if !pending.wake_pending {
                    pending.wake_pending = true;
                    if delivery
                        .proxy
                        .send_event(UserEvent::DrainAppEvents)
                        .is_err()
                    {
                        // Return this sender's event, regardless of any earlier backlog.
                        let rejected = match priority {
                            AppEventPriority::Foreground => pending.foreground.pop_back(),
                            AppEventPriority::Layout => pending.layout.pop_back(),
                            AppEventPriority::Background => pending.background.pop_back(),
                        }
                        .expect("newly queued event");
                        let discarded = pending.close();
                        drop(pending);
                        drop(discarded);
                        return Err(Box::new(tao::event_loop::EventLoopClosed(rejected)));
                    }
                }
                Ok(())
            }
            #[cfg(test)]
            Self::Stub(events) => {
                if let Ok(mut events) = events.lock() {
                    events.push(event);
                }
                Ok(())
            }
            #[cfg(test)]
            Self::Notifying { inner, sent } => {
                let result = inner.send_event(event);
                let _ = sent.send(());
                result
            }
        }
    }

    /// Reject further delivery and release queued handoffs while their cleanup
    /// spawner is still alive. Payload destructors must run outside the mutex.
    pub(crate) fn close(&self) {
        match self {
            Self::Real(delivery) => {
                let discarded = delivery.pending.lock().expect("app event queue").close();
                drop(discarded);
            }
            Self::Project { inner, .. } => inner.close(),
            #[cfg(test)]
            Self::Notifying { inner, .. } => inner.close(),
            #[cfg(test)]
            Self::Stub(events) => {
                let discarded = std::mem::take(&mut *events.lock().expect("stub app events"));
                drop(discarded);
            }
        }
    }

    /// Replay events observed before a worker completed before later pending
    /// events. The batch keeps arrival order within each priority lane.
    pub(crate) fn prepend_events(&self, events: Vec<UserEvent>) {
        if events.is_empty() {
            return;
        }
        match self {
            Self::Project { context, inner } => inner.prepend_events(
                events
                    .into_iter()
                    .map(|event| UserEvent::ProjectCompletion {
                        context: (**context).clone(),
                        event: Box::new(event),
                    })
                    .collect(),
            ),
            Self::Real(delivery) => {
                let mut pending = delivery.pending.lock().expect("app event queue");
                if pending.closed {
                    return;
                }
                pending.prepend(events);
                if !pending.wake_pending {
                    pending.wake_pending = true;
                    if delivery
                        .proxy
                        .send_event(UserEvent::DrainAppEvents)
                        .is_err()
                    {
                        let discarded = pending.close();
                        drop(pending);
                        drop(discarded);
                    }
                }
            }
            #[cfg(test)]
            Self::Stub(recorded) => {
                recorded
                    .lock()
                    .expect("stub app events")
                    .splice(0..0, events);
            }
            #[cfg(test)]
            Self::Notifying { inner, sent } => {
                inner.prepend_events(events);
                let _ = sent.send(());
            }
        }
    }

    /// The OS queue carries only coalesced wakes; choose a pending event here,
    /// where frontend requests can overtake already queued background work.
    pub(crate) fn take_next(&self) -> Option<UserEvent> {
        match self {
            Self::Real(delivery) => {
                let mut pending = delivery.pending.lock().expect("app event queue");
                let next = pending.pop_front();
                pending.wake_pending = !pending.is_empty();
                if pending.wake_pending
                    && delivery
                        .proxy
                        .send_event(UserEvent::DrainAppEvents)
                        .is_err()
                {
                    let discarded = pending.close();
                    drop(pending);
                    drop(discarded);
                }
                next
            }
            Self::Project { inner, .. } => inner.take_next(),
            #[cfg(test)]
            Self::Notifying { inner, .. } => inner.take_next(),
            #[cfg(test)]
            Self::Stub(events) => {
                let mut events = events.lock().expect("stub app events");
                (!events.is_empty()).then(|| events.remove(0))
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn stub() -> (Self, Arc<Mutex<Vec<UserEvent>>>) {
        let events = Arc::new(Mutex::new(Vec::new()));
        (Self::Stub(events.clone()), events)
    }
}

/// Issue #3906 AC-2: the client id the automatic apply commits under; no
/// frontend client owns it, so failures are broadcast, never replied.
pub(crate) const UPDATE_AUTO_APPLY_CLIENT_ID: &str = "update-auto-apply";
pub(crate) const UPDATE_MANUAL_DRAIN_CLIENT_ID: &str = "update-manual-drain";

/// Why [`AppRuntime::release_update_auto_apply_events`] released the drain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UpdateAutoApplyRelease {
    /// The user cancelled during the grace (AC-7).
    Cancelled,
    /// Automatic apply was refused or deferred; manual and inactive holds remain.
    Deferred,
    /// The persisted manifest for the drained version is gone.
    PayloadMissing,
    DownloadCancelled,
    /// A newer release invalidated this staged version.
    Superseded,
    RequiresElevation,
    PreviousFailure,
}

/// One agent's hold on the execution of its worktree, as the event loop saw it.
struct HeldExecution {
    worktree: PathBuf,
    session_id: String,
    quiet_secs: u64,
    /// It waits for the person's answer.
    asks: bool,
    child_pid: Option<u32>,
}

impl HeldExecution {
    fn holds_update(&self, sessions_dir: &Path, now: gwt_core::timestamp::UtcTimestamp) -> bool {
        // A turn between two looks is known from its hooks only.
        let quiet_secs = gwt::idle_seats::secs_since_work(&self.session_id, sessions_dir, now)
            .map_or(self.quiet_secs, |secs| secs.min(self.quiet_secs));
        gwt::update_drain::execution_holds_update(quiet_secs, || {
            self.child_pid.is_some_and(|pid| {
                // At a limit it waits for no answer.
                let asks = self.asks
                    && !gwt::persistence::waits_at_a_limit(&self.worktree, &self.session_id);
                asks || gwt::idle_seats::left_work_going(&self.session_id, pid, sessions_dir)
            })
        })
    }
}

#[derive(Debug, Clone)]
pub(crate) struct UpdateDrainObservation {
    context: ProjectContext,
    drain: Option<(gwt::SchedulerPrefs, gwt::SchedulerUpdateDrain)>,
    snapshot: gwt::update_drain::UpdateQuiescenceSnapshot,
    /// Whether `snapshot` holds the host's executions and leases, which are
    /// read only while a drain is raised.
    host_read: bool,
}

/// A notification-center record about the self-update (AC-12), broadcast to
/// every client through Issues toast channel.
fn update_notice(level: &str, message: String) -> OutboundEvent {
    OutboundEvent::global_update_notice(level, message)
}

fn update_elevation_notice(version: &str) -> String {
    let reason = gwt_core::update::load_pending_update_manifest()
        .filter(|manifest| manifest.version == version)
        .and_then(|manifest| {
            std::env::current_exe().ok().and_then(|exe| {
                gwt_core::update::prepared_payload_automatic_apply_refusal(&manifest.payload, &exe)
            })
        })
        .unwrap_or_else(|| "Administrator privileges required".into());
    format!("Update v{version}: {reason}; the update stays staged. Use the update button to apply manually.")
}

fn record_pending_update_observation(
    version: &str,
    project_root: Option<&Path>,
    stage: &str,
    reason: &str,
    now: gwt_core::timestamp::UtcTimestamp,
    next_evaluation: Option<gwt_core::timestamp::UtcTimestamp>,
) {
    let observed_at = now.to_rfc3339();
    let next_evaluation = next_evaluation.map(|time| time.to_rfc3339());
    let project_root = project_root.map(|path| path.to_string_lossy());
    let mut fields = vec![
        ("version", version),
        ("reason", reason),
        ("observed_at", &observed_at),
    ];
    if let Some(project_root) = project_root.as_ref() {
        fields.push(("project_root", project_root.as_ref()));
    }
    if let Some(next) = next_evaluation.as_ref() {
        fields.push(("next_evaluation_at", next));
    }
    gwt_core::update::log_update_event(stage, &fields);
}

#[cfg(test)]
pub(crate) type BlockingTestTask = Box<dyn FnOnce() + Send + 'static>;
#[cfg(test)]
pub(crate) type BlockingTestTaskQueue = Arc<Mutex<Vec<BlockingTestTask>>>;

/// The work of the blocking pool that may still write what a person asked for,
/// such as a task on its way to GitHub, and where it was started. The exit
/// waits for it: nobody would see that it was lost.
#[derive(Default)]
pub(crate) struct OpenWork {
    started: Mutex<(u64, BTreeMap<u64, &'static std::panic::Location<'static>>)>,
    ended: std::sync::Condvar,
}

/// One piece of it, from the moment it is handed to a worker to its end.
struct OpenWorkGuard(Arc<OpenWork>, u64);

impl OpenWork {
    fn begin(self: &Arc<Self>, from: &'static std::panic::Location<'static>) -> OpenWorkGuard {
        let mut started = workspace_views::lock_recover(&self.started);
        started.0 += 1;
        let id = started.0;
        started.1.insert(id, from);
        OpenWorkGuard(Arc::clone(self), id)
    }

    /// Wait for all of it, up to `limit`. Returns where the rest was started.
    pub(crate) fn wait(&self, limit: Duration) -> Vec<String> {
        let (started, _) = self
            .ended
            .wait_timeout_while(
                workspace_views::lock_recover(&self.started),
                limit,
                |started| !started.1.is_empty(),
            )
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        started.1.values().map(ToString::to_string).collect()
    }
}

impl Drop for OpenWorkGuard {
    fn drop(&mut self) {
        workspace_views::lock_recover(&self.0.started)
            .1
            .remove(&self.1);
        self.0.ended.notify_all();
    }
}

#[derive(Clone)]
pub enum BlockingTaskSpawner {
    Tokio(tokio::runtime::Handle, Arc<OpenWork>),
    #[cfg(test)]
    Thread,
    #[cfg(test)]
    Failing(String),
    #[cfg(test)]
    Queued(BlockingTestTaskQueue),
}

impl BlockingTaskSpawner {
    pub(crate) fn tokio(handle: tokio::runtime::Handle, open: Arc<OpenWork>) -> Self {
        Self::Tokio(handle, open)
    }

    #[cfg(test)]
    pub(crate) fn thread() -> Self {
        Self::Thread
    }

    #[cfg(test)]
    pub(crate) fn failing(message: impl Into<String>) -> Self {
        Self::Failing(message.into())
    }

    #[cfg(test)]
    pub(crate) fn queued() -> (Self, BlockingTestTaskQueue) {
        let tasks = Arc::new(Mutex::new(Vec::new()));
        (Self::Queued(tasks.clone()), tasks)
    }

    #[track_caller]
    pub(crate) fn spawn<F>(&self, task: F)
    where
        F: FnOnce() + Send + 'static,
    {
        self.try_spawn(task).expect("spawn blocking task");
    }

    /// The exit waits for this work ([`OpenWork`]).
    #[track_caller]
    pub(crate) fn try_spawn<F>(&self, task: F) -> Result<(), String>
    where
        F: FnOnce() + Send + 'static,
    {
        #[allow(irrefutable_let_patterns)]
        let Self::Tokio(_, open) = self
        else {
            return self.try_spawn_reading(task);
        };
        let open = open.begin(std::panic::Location::caller());
        self.try_spawn_reading(move || {
            let _open = open;
            task();
        })
    }

    pub(crate) fn spawn_reading<F>(&self, task: F)
    where
        F: FnOnce() + Send + 'static,
    {
        self.try_spawn_reading(task).expect("spawn blocking task");
    }

    /// For work that only reads, or keeps a copy it can make again: the exit
    /// leaves it behind.
    pub(crate) fn try_spawn_reading<F>(&self, task: F) -> Result<(), String>
    where
        F: FnOnce() + Send + 'static,
    {
        // Capture ownership when work is enqueued, before another project can become active.
        let span = tracing::trace_span!(target: "gwt_log_scope", parent: tracing::Span::current(), "blocking_task");
        let task = move || span.in_scope(task);
        match self {
            Self::Tokio(handle, _) => {
                drop(handle.spawn_blocking(task));
                Ok(())
            }
            #[cfg(test)]
            Self::Thread => {
                // The fixture's thread-local environment (SPEC #4072) does
                // not cross `thread::spawn`; the worker installs a copy.
                let env_overrides = gwt_core::env::overrides();
                thread::Builder::new()
                    .name("gwt-blocking-task".to_string())
                    .spawn(move || {
                        let _env_overrides = env_overrides.install();
                        task();
                    })
                    .map(drop)
                    .map_err(|error| error.to_string())
            }
            #[cfg(test)]
            Self::Failing(message) => Err(message.clone()),
            #[cfg(test)]
            Self::Queued(tasks) => {
                tasks
                    .lock()
                    .map_err(|error| error.to_string())?
                    .push(Box::new(task));
                Ok(())
            }
        }
    }
}

struct HookDoctorFlight {
    in_flight: Arc<Mutex<HashSet<PathBuf>>>,
    project_root: PathBuf,
}

impl Drop for HookDoctorFlight {
    fn drop(&mut self) {
        self.in_flight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.project_root);
    }
}

static NEXT_WINDOW_RUNTIME_INCARNATION: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(1);

pub(crate) fn next_window_runtime_incarnation() -> u64 {
    claim_incarnation(&NEXT_WINDOW_RUNTIME_INCARNATION)
}

/// Claim the next incarnation from `counter`, returning the value claimed.
///
/// Issue #4868: Rust 1.99 deprecated `AtomicU64::fetch_update` in favour of
/// `try_update`, which does not exist on the older toolchains this repository
/// still builds with, so neither name is used. `fetch_add` wraps where the
/// previous `fetch_update` + `checked_add` refused to, so the exhaustion check
/// moves onto the value just claimed: the successor this call promises must
/// still be representable.
fn claim_incarnation(counter: &std::sync::atomic::AtomicU64) -> u64 {
    let claimed = counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    claimed
        .checked_add(1)
        .expect("window runtime incarnation space exhausted");
    claimed
}

pub struct WindowRuntime {
    pub(crate) incarnation: u64,
    pub(crate) owner_pane_id: String,
    pub(crate) started_at_ms: u64,
    pub(crate) client: gwt::project_runtime::client::ProjectRuntimeClient,
    pub(crate) owner_identity: gwt::daemon_subscriber::ProjectOwnerIdentity,
    pub(crate) screen: String,
    pub(crate) screen_ansi: Vec<u8>,
    pub(crate) screen_seq: u64,
    // Only a final owner ACK makes the cached frame a reusable history snapshot.
    pub(crate) has_final_snapshot: bool,
    pending_snapshot: Option<PendingOwnerSnapshot>,
    inventory_projection: Option<(u64, Option<gwt::pm_activity::PmActivity>)>,
    pub(crate) has_unsent_user_input: Arc<std::sync::atomic::AtomicBool>,
    pub(crate) input_observation: Option<gwt::project_runtime::events::OwnerInputObservation>,
    pub(crate) last_human_input_at: Option<Instant>,
    pub(crate) input_in_flight: Option<(u64, uuid::Uuid)>,
    input_in_flight_reply: Option<(ClientId, Option<u64>)>,
    pub(crate) pending_input_commands: std::collections::VecDeque<(
        gwt::project_runtime::events::OwnerCommand,
        RemoteRuntimeCommandKind,
    )>,
    pending_owner_commands: std::collections::VecDeque<PendingRemoteRuntimeCommand>,
    pub(crate) output_seq: u64,
    pub(crate) status_revision: u64,
    pub(crate) raw_status: gwt::WindowProcessStatus,
    pub(crate) status: gwt::WindowProcessStatus,
    pub(crate) detail: Option<String>,
    pub(crate) child_pid: Option<u32>,
    pub(crate) exit_confirmed: bool,
    /// The owner said that this exact pane is gone.
    pub(crate) closed: bool,
    pub(crate) exit_code: Option<u32>,
}

struct PendingOwnerSnapshot {
    connection_id: u64,
    targets: Vec<Option<ClientId>>,
    retry_at: Option<Instant>,
    /// Output withheld while the snapshot is in flight. The snapshot is
    /// captured before it, so the chain that continues the snapshot's
    /// position is forwarded after it instead of repairing again.
    held: HeldOwnerOutput,
}

/// Contiguous owner output withheld during one snapshot repair, bounded by one
/// PTY batch. Overflow keeps only the fact that the chain cannot be trusted.
#[derive(Default)]
struct HeldOwnerOutput {
    chunks: Vec<(u64, Option<u64>, Vec<u8>)>,
    bytes: usize,
    overflowed: bool,
}

impl HeldOwnerOutput {
    fn hold(&mut self, seq: u64, previous_seq: Option<u64>, data: Vec<u8>) {
        if self.overflowed {
            return;
        }
        self.bytes = self.bytes.saturating_add(data.len());
        if self.bytes > gwt::pane_runtime::OUTPUT_BATCH_MAX_BYTES {
            *self = Self {
                overflowed: true,
                ..Self::default()
            };
            return;
        }
        self.chunks.push((seq, previous_seq, data));
    }

    /// The held chunks that continue `position` without a gap, or `None` when
    /// the held output cannot be trusted to continue it.
    fn continuing(self, position: u64) -> Option<Vec<(u64, Vec<u8>)>> {
        if self.overflowed {
            return None;
        }
        let mut cursor = position;
        let mut chain = Vec::new();
        for (seq, previous_seq, data) in self.chunks {
            if seq <= cursor {
                continue;
            }
            if previous_seq != Some(cursor) {
                return None;
            }
            cursor = seq;
            chain.push((seq, data));
        }
        Some(chain)
    }
}

impl WindowRuntime {
    pub(crate) fn remote(
        owner_pane_id: String,
        incarnation: u64,
        started_at_ms: u64,
        client: gwt::project_runtime::client::ProjectRuntimeClient,
        owner_identity: gwt::daemon_subscriber::ProjectOwnerIdentity,
    ) -> Self {
        Self {
            incarnation,
            owner_pane_id,
            started_at_ms,
            client,
            owner_identity,
            screen: String::new(),
            screen_ansi: Vec::new(),
            screen_seq: 0,
            has_final_snapshot: false,
            pending_snapshot: None,
            inventory_projection: None,
            has_unsent_user_input: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            input_observation: None,
            last_human_input_at: None,
            input_in_flight: None,
            input_in_flight_reply: None,
            pending_input_commands: Default::default(),
            pending_owner_commands: Default::default(),
            output_seq: 0,
            status_revision: 0,
            raw_status: gwt::WindowProcessStatus::Running,
            status: gwt::WindowProcessStatus::Running,
            detail: None,
            child_pid: None,
            exit_confirmed: false,
            closed: false,
            exit_code: None,
        }
    }

    pub(crate) fn observe_input(
        &mut self,
        observation: Option<gwt::project_runtime::events::OwnerInputObservation>,
    ) {
        let Some(observation) = observation else {
            return;
        };
        if self
            .input_observation
            .is_some_and(|old| old.revision > observation.revision)
        {
            return;
        }
        if self
            .input_observation
            .is_none_or(|old| old.revision != observation.revision)
        {
            self.last_human_input_at = observation.human_input_elapsed_ms.and_then(|elapsed| {
                gwt_core::operation_deadline::now().checked_sub(Duration::from_millis(elapsed))
            });
        }
        self.input_observation = Some(observation);
    }

    pub(crate) fn quiet_input_revision(&self, quiet_for: Duration) -> Option<u64> {
        let observation = self.input_observation?;
        if self
            .has_unsent_user_input
            .load(std::sync::atomic::Ordering::Acquire)
            || self.last_human_input_at.is_some_and(|at| {
                gwt_core::operation_deadline::now()
                    .checked_duration_since(at)
                    .is_none_or(|elapsed| elapsed < quiet_for)
            })
        {
            return None;
        }
        Some(observation.revision)
    }

    fn input_delivery_pending(&self) -> bool {
        self.input_in_flight.is_some()
            || !self.pending_input_commands.is_empty()
            || self
                .pending_owner_commands
                .iter()
                .any(|pending| matches!(pending.kind, RemoteRuntimeCommandKind::Input { .. }))
    }
}

struct PendingRemoteRuntimeCommand {
    command: gwt::project_runtime::events::OwnerCommand,
    kind: RemoteRuntimeCommandKind,
    session_id: Option<String>,
    owner_identity: gwt::daemon_subscriber::ProjectOwnerIdentity,
    queued_at: Instant,
    retry_at: Instant,
    attempts: u32,
    reason: String,
}

#[derive(Debug, Clone)]
pub(crate) enum RemoteRuntimeCommandKind {
    Input {
        reply_client: Option<ClientId>,
        request_id: Option<u64>,
    },
    Resize,
    Stop,
    ReleaseSeat,
    SwitchExecutionAccount,
    AttachmentInput(Box<attachments::AttachmentOperation>),
}

#[derive(Debug, Clone)]
pub(crate) struct RemoteRuntimeCommandCompletion {
    pub(crate) context: ProjectContext,
    pub(crate) connection_id: u64,
    pub(crate) identity: gwt::daemon_subscriber::ProjectOwnerIdentity,
    pub(crate) id: String,
    pub(crate) incarnation: u64,
    pub(crate) kind: RemoteRuntimeCommandKind,
    pub(crate) approval_resolution_started: bool,
    pub(crate) attachment_outcome:
        Option<gwt::project_runtime::events::OwnerAttachmentInputReceipt>,
    pub(crate) input_command_id: Option<uuid::Uuid>,
    pub(crate) result: Result<Option<gwt::project_runtime::events::OwnerInputObservation>, String>,
}

#[derive(Debug, Clone)]
pub(crate) struct RemoteOwnerSnapshotCompletion {
    pub(crate) context: ProjectContext,
    pub(crate) connection_id: u64,
    pub(crate) identity: gwt::daemon_subscriber::ProjectOwnerIdentity,
    pub(crate) id: String,
    pub(crate) incarnation: u64,
    pub(crate) status_revision: u64,
    pub(crate) client_id: Option<ClientId>,
    pub(crate) result: Result<RemoteRuntimeSnapshot, String>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ProjectForceStopRevision {
    control: u64,
    status: u64,
    full_status: u64,
}

#[derive(Clone)]
pub(crate) enum RemoteOwnerLaunchRequest {
    Agent {
        config: Box<gwt_agent::LaunchConfig>,
        metadata: Box<gwt::project_runtime::launch_payload::OwnerLaunchMetadata>,
    },
    ConfiguredShell {
        terminal_window_only: bool,
        config: Box<gwt::launch_wizard::ShellLaunchConfig>,
    },
    RestoreSavedSession {
        expected_source: Box<gwt_agent::Session>,
        origin: gwt_agent::SessionLaunchOrigin,
        placeholder_existed: bool,
    },
    ColdAutomaticRestore {
        source_session_id: String,
        placeholder_existed: bool,
    },
}

pub(crate) type RemoteLaunchClientCell =
    Arc<Mutex<Option<Result<gwt::project_runtime::client::ProjectRuntimeClient, String>>>>;
#[derive(Default)]
enum RemoteLaunchRequestProof {
    #[default]
    Unknown,
    PreparingCold,
    Captured(serde_json::Value),
    UnsentByWorker,
}
#[derive(Default)]
pub(crate) struct RemoteLaunchCancellation {
    request: RemoteLaunchRequestProof,
    acknowledgement: Option<Result<(), String>>,
}
impl RemoteLaunchCancellation {
    fn captured(expected_request: serde_json::Value) -> Self {
        Self {
            request: RemoteLaunchRequestProof::Captured(expected_request),
            acknowledgement: None,
        }
    }

    fn confirm_unsent_by_worker(&mut self) {
        if matches!(self.request, RemoteLaunchRequestProof::PreparingCold) {
            self.request = RemoteLaunchRequestProof::UnsentByWorker;
            self.acknowledgement = Some(Ok(()));
        }
    }
}
#[cfg(test)]
impl RemoteLaunchCancellation {
    pub(crate) fn acknowledged_for_test() -> Self {
        Self {
            request: RemoteLaunchRequestProof::Unknown,
            acknowledgement: Some(Ok(())),
        }
    }
}
pub(crate) type RemoteLaunchCancelAck = Arc<tokio::sync::Mutex<RemoteLaunchCancellation>>;

#[derive(Debug, Clone, serde::Deserialize)]
pub(crate) struct RemoteRestoreRefusal {
    pub(crate) message: String,
    pub(crate) code: String,
    pub(crate) remove_placeholder: bool,
    pub(crate) source_session_id: String,
    pub(crate) retryable: bool,
    #[serde(skip)]
    canonical_rows: Option<(
        gwt::daemon_subscriber::ProjectOwnerIdentity,
        gwt::PersistedWindowRegistry,
    )>,
}

#[derive(Clone)]
pub(crate) enum RemoteOwnerLaunchOutcome {
    RetainedManualFailure(gwt::project_runtime::events::OwnerRetainedManualLaunchFailure),
    /// The queue took the launch back before anything of it ran.
    Withdrawn,
    MonitorFailureClosed {
        detail: String,
    },
    CompensatedFailure(gwt::project_runtime::events::OwnerCompensatedLaunchFailure),
    Runtime(Box<RemoteRuntimeSnapshot>, Option<gwt_agent::Session>),
    Failed {
        failure: gwt::project_runtime::events::OwnerLaunchFailure,
        session: Option<gwt_agent::Session>,
    },
    DiagnosticClosed {
        incarnation: u64,
        status: WindowProcessStatus,
        detail: Option<String>,
        session_id: Option<String>,
        session: Option<gwt_agent::Session>,
    },
    NaturallyClosed {
        incarnation: u64,
        session_id: Option<String>,
    },
}

#[derive(Clone)]
pub(crate) struct RestoreLaunchFeedback {
    source: Option<Box<gwt_agent::Session>>,
    source_session_id: String,
    origin: startup::RestoreOrigin,
    placeholder_existed: bool,
    placeholders: Vec<(String, u64)>,
}

#[derive(Clone)]
pub(crate) struct RemoteOwnerLaunchComplete {
    pub(crate) context: ProjectContext,
    pub(crate) window_id: String,
    pub(crate) generation: u64,
    pub(crate) owner_pane_id: String,
    pub(crate) operation_id: String,
    pub(crate) client_cell: RemoteLaunchClientCell,
    pub(crate) cancel_ack: RemoteLaunchCancelAck,
    pub(crate) restore_refusal: Option<RemoteRestoreRefusal>,
    pub(crate) restore_feedback: Option<RestoreLaunchFeedback>,
    pub(crate) result: Result<RemoteOwnerLaunchOutcome, String>,
}

pub(crate) struct SchedulerCleanupRetry {
    issue_number: u64,
    next_retry: Option<std::time::Instant>,
    completion: RemoteOwnerLaunchComplete,
}
impl std::fmt::Debug for RemoteOwnerLaunchComplete {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteOwnerLaunchComplete")
            .field("window_id", &self.window_id)
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}

#[derive(Clone)]
pub(crate) struct RemoteOwnerInventoryComplete {
    pub(crate) context: ProjectContext,
    pub(crate) connection_id: Option<u64>,
    pub(crate) client: Option<gwt::project_runtime::client::ProjectRuntimeClient>,
    pub(crate) focus_owner_pane: Option<String>,
    pub(crate) status_revisions: Vec<(
        String,
        u64,
        u64,
        gwt::daemon_subscriber::ProjectOwnerIdentity,
    )>,
    pub(crate) continue_request: Option<(String, String, String)>,
    pub(crate) result: Result<Vec<(RemoteRuntimeSnapshot, Option<gwt_agent::Session>)>, String>,
    /// What the owner said of the panes that ended lately.
    pub(crate) ended: Vec<gwt::project_runtime::events::OwnerEndedPane>,
    pm_prefs: Option<Arc<gwt::pm_registry::PmPrefs>>,
}
impl std::fmt::Debug for RemoteOwnerInventoryComplete {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteOwnerInventoryComplete")
            .field("context", &self.context)
            .finish_non_exhaustive()
    }
}

/// Immutable owner snapshot; process identity is kept on the Rust runtime cache.
#[derive(Debug, Clone, serde::Deserialize)]
pub(crate) struct RemoteRuntimeSnapshot {
    pub(crate) id: String,
    pub(crate) incarnation: u64,
    pub(crate) screen: String,
    pub(crate) screen_ansi: Vec<u8>,
    pub(crate) screen_seq: u64,
    /// The columns and rows the screen was drawn for.
    #[serde(default)]
    pub(crate) grid: Option<(u16, u16)>,
    pub(crate) has_unsent_user_input: bool,
    #[serde(default)]
    pub(crate) input_observation: Option<gwt::project_runtime::events::OwnerInputObservation>,
    pub(crate) child_pid: Option<u32>,
    pub(crate) started_at_ms: u64,
    pub(crate) raw_status: WindowProcessStatus,
    pub(crate) status: WindowProcessStatus,
    #[serde(default)]
    pub(crate) detail: Option<String>,
    pub(crate) exit_confirmed: bool,
    pub(crate) exit_code: Option<u32>,
    #[serde(default)]
    pub(crate) session_id: Option<String>,
    #[serde(skip)]
    pub(crate) pm_registration: Option<Box<gwt::pm_registry::PmRegistration>>,
    #[serde(default)]
    pub(crate) agent_id: Option<String>,
    #[serde(default)]
    pub(crate) agent_name: Option<String>,
    #[serde(default)]
    pub(crate) display_name: Option<String>,
    #[serde(default)]
    pub(crate) purpose_title: Option<String>,
    #[serde(default)]
    pub(crate) branch: Option<String>,
    #[serde(default)]
    pub(crate) worktree_path: Option<PathBuf>,
    #[serde(default)]
    pub(crate) closing: bool,
    #[serde(default)]
    pub(crate) runtime_target: Option<gwt_agent::LaunchRuntimeTarget>,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum WorktreeFormProjection {
    Resolve,
}

mod add_task;
mod execution_environments;
mod finished_work;
mod follow_up_task;
mod read_coalescing;
mod scheduler_delivery_ack;
mod scheduler_list;
mod scheduler_profiles;
pub(crate) use scheduler_delivery_ack::SchedulerLaunchDeliveryAcknowledged;
pub(crate) use scheduler_list::PreparedSchedulerList;
pub(crate) use scheduler_profiles::{SchedulerProfileSaveLane, SchedulerProfilesSaveCompletion};
pub(crate) mod agent_maintenance;
mod agent_switch;
mod attachments;
mod board;
pub(crate) mod continuation;
mod frontend_action_log;
mod knowledge;
mod launch;
pub(crate) use launch::LaunchPermissionChecked;
mod developer_mode;
mod first_run_setup;
mod github_apps;
mod team;
use first_run_setup::{PutUnderGit, SetupSave};
mod gui_slice;
mod home_conversation;
mod home_start;
mod launch_errors;
mod loaders;
mod merged_checks;
mod migration;
mod native_project_picker;
pub(crate) mod overall_pm;
pub(crate) mod persist_dispatcher;
pub(crate) mod pm;
mod pm_chat;
mod profile;
pub(crate) mod project_execution_policy;
mod start_by_hand;
mod start_note;

/// Work can start only with a launch list. A project that never saved one gets
/// this computer's accounts, without asking anything.
fn fill_scheduler_launch_profiles(project_root: &Path) -> std::io::Result<bool> {
    let path = gwt::scheduler_prefs_path_for_repo_path(project_root);
    let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
        std::time::Instant::now() + std::time::Duration::from_millis(250),
    );
    gwt::mutate_scheduler_prefs_recovering(
        &path,
        &gwt::SchedulerPrefs::recovery_default(),
        gwt::SchedulerPrefs::fill_launch_profile_pool,
    )
    .map(|(_, ready)| ready)
}

/// `fill`, once more when only its time ran out (first-run-setup FR-041). A
/// busy disk holds one write up for a moment, and the list itself is often
/// saved by then, so the second look has nothing left to write.
fn fill_again_when_out_of_time(
    mut fill: impl FnMut() -> std::io::Result<bool>,
) -> std::io::Result<bool> {
    match fill() {
        Err(error) if gwt_core::operation_deadline::is_deadline_expired(&error) => fill(),
        result => result,
    }
}

/// A switch the person pressed was not saved in time: say what to do, and keep
/// the internal words for the log (first-run-setup FR-041).
fn words_for_a_save_out_of_time(
    error: gwt::runtime_daemon_events::SchedulerControlPublishError,
) -> gwt::runtime_daemon_events::SchedulerControlPublishError {
    use gwt::runtime_daemon_events::SchedulerControlPublishError::Rejected;
    match error {
        // Only a refusal: an outcome that nobody knows may have been saved.
        Rejected(inner)
            if inner.contains(gwt_core::operation_deadline::DEADLINE_EXPIRED_MARKER) =>
        {
            tracing::warn!(error = %inner, "an Issues switch was not saved in time");
            Rejected("This computer was too busy to save the change in time. Try again.".into())
        }
        error => error,
    }
}
mod pm_overview;
mod project_containers;
mod project_memory;
mod project_notifications;
mod project_route;
mod project_specs;
mod project_tabs;
mod pty_io;
mod repository;
mod runtime_events;
mod settings_update;
mod startup;
mod themes;
pub(crate) use gui_slice::GuiSliceBudget;
mod seat_wait;
mod session_history;
mod side_list;
mod task_notes;
mod task_stop;
mod task_tokens;
pub(crate) use task_stop::TaskStopCompletion;
pub(crate) mod task_sites;
pub(crate) mod terminal_convergence;
mod title_sync;
mod today;
mod ui_trace;
pub(crate) mod waiting_decisions;
mod window;
mod wizard;
pub(crate) use startup::StartupAutoResumeAdmissionPrepared;
pub(crate) use wizard::{
    SchedulerLaunchFactsPrefetched, SchedulerLaunchPrepared, SchedulerPreflightRejected,
};
mod work_scans;
mod workspace;
mod workspace_views;
pub(crate) use attachments::AttachmentOperation;
use attachments::UploadedImagePasteOperation;
#[cfg(test)]
use attachments::{
    format_file_attachment_prompt, prepare_file_attachment, prepare_image_paste_file,
    save_file_attachment_with_progress, FileAttachmentError, ImagePasteError,
    PreparedFileAttachment,
};
pub use board::BoardPostRequest;
pub(crate) use board::{
    run_board_projection_refresh, BoardProjectionRefreshJob, BoardProjectionRefreshed,
    BoardScopedViews,
};
#[cfg(test)]
use frontend_action_log::frontend_user_action_log;
use frontend_action_log::log_frontend_user_action;
use knowledge::knowledge_error_event;
#[cfg(test)]
use knowledge::KnowledgeRefreshTask;
pub(crate) use knowledge::{issue_number_for_branch, load_issue_branch_links};
pub use knowledge::{KnowledgeLoadRequest, KnowledgeSearchRequest, ProjectIndexSearchRequest};
#[cfg(test)]
pub(crate) use launch::AgentLaunchCompletion;
#[cfg(test)]
pub(crate) use launch::AgentLaunchRuntimeContext;
#[cfg(test)]
use launch::{
    codex_hook_discovery_mode_for_launch_config,
    codex_hook_discovery_mode_from_codex_version_output,
    codex_hook_discovery_mode_from_detected_codex_version, codex_knows_start_context_limit,
    dispatch_agent_launch_success, effective_host_codex_config_path, folder_of_issue_to_trust,
    hand_started_codex_worktree, maybe_register_codex_managed_hook_trust_for_launch,
    register_codex_managed_project_trust_for_resolved_launch_with_host_context,
    scheduler_trust_candidate_from_feedback, starts_new_branch_of_gwt, tell_tool_what_is_trusted,
    trust_folder_for_this_start, validate_scheduler_managed_codex_worktree, HostEnvKeySemantics,
    SchedulerTrustCandidate,
};
#[cfg(test)]
pub(crate) use launch::{continue_work_readiness_decision, ReadinessDeadlineDecision};
pub(crate) use workspace_views::{
    run_active_work_projection_refresh, ActiveWorkProjectionJob, ActiveWorkProjectionRefreshed,
};
// Production callers only ever pass this through from
// `AppRuntime::readiness_pane_evidence`, so the name itself is needed by the
// readiness policy tests alone (Issue #3482).
pub use launch::LaunchWizardMemoryCache;
#[cfg(test)]
pub(crate) use launch::ReadinessPaneEvidence;
use launch::{launch_config_from_persisted_session, IssueBranchLinkStore};
#[cfg(test)]
pub use launch::{AgentLaunchResult, ContinueWorkReadinessWatch, ProcessLaunch};
#[cfg(test)]
use loaders::{load_log_entries_from_dir, skipped_lines_warning};
use profile::ProfileSaveRequest;
pub(crate) use project_route::{
    ProjectOpenControlFailure, ProjectOpenReply, RecentProjectKeysResolved,
};
pub(crate) use project_tabs::initial_project_tab_incarnations;
#[cfg(test)]
use project_tabs::parse_github_repository_search_results;
use project_tabs::recovery_state_label;
#[cfg(test)]
use settings_update::{os_url_open_command, validate_server_url, validate_update_log_path};
use ui_trace::save_ui_trace_to_log_dir;
use workspace::{
    active_agent_summary_from_session, merge_active_sessions_into_projection,
    retain_live_workspace_agents, workspace_cleanup_candidate_for_projection,
    workspace_projection_for_current_resume,
};
#[cfg(test)]
use workspace::{save_workspace_launch_projection, WorkspaceLaunchProjectionKind};
use workspace_views::{
    active_agent_session_matches_work, active_work_cleanup_candidate_view_from_candidate,
    active_work_projection_from_saved_with_journal, linked_issue_workspace_context,
    resume_branch_refs_snapshot, session_exact_resume_materializable, work_session_index,
    workspace_journal_entry_view_from_entry, workspace_resume_branch_exists,
    workspace_resume_branch_from_journal_project_root, workspace_resume_context_for_work_item,
    workspace_resume_context_from_journal, workspace_resume_context_from_projection,
    workspace_resume_owner_issue_number, workspace_work_item_view_from_item, ResumeBranchIndex,
    WORKSPACE_CLEANUP_EVENT_ID, WORKSPACE_OVERVIEW_JOURNAL_LIMIT,
};
#[cfg(test)]
use workspace_views::{
    active_work_projection_from_saved, apply_work_summary_external_sources,
    assign_and_merge_workspace_groups, attach_registry_sessions_to_active_works,
    derive_work_summary, is_identifier_like_title, mark_merged_active_works,
    mark_remote_only_active_works, mark_workspace_cleanup_candidates,
    workspace_execution_diagnosis_view, workspace_work_agent_view_from_ref,
    workspace_work_event_kind_wire,
};
#[cfg(test)]
use workspace_views::{save_resumed_workspace_projection, save_start_work_workspace_projection};
pub(crate) use workspace_views::{
    ActiveWorkProjectionPrepared, ActiveWorkProjectionRefreshBroker,
    WorkspaceProjectionPatchPrepared,
};

struct WorkspaceWorktreeReconcileOutcome {
    local_branches: std::collections::HashSet<String>,
    backfilled: usize,
}

pub use gwt::project_runtime::launch_payload::{ActiveAgentSession, LaunchFeedbackContext};
pub(crate) use gwt::project_runtime::launch_payload::{
    PendingContinueWork, PendingFreshExecutionLaunch, WorkspaceResumeContext,
};

#[cfg(test)]
pub(crate) use gwt::project_runtime::continuation::CachedContinueWorkOutcome;
#[cfg(test)]
pub(crate) use gwt::project_runtime::launch_payload::PendingContinueWorkExecution;

#[derive(Debug, Clone)]
pub(crate) struct PendingStartupAutoResumeSession {
    pub(crate) tab_id: String,
    pub(crate) session: gwt_agent::Session,
    pub(crate) workspace_resume_context: Option<WorkspaceResumeContext>,
}

#[cfg(test)]
pub use gwt::project_transport::KnowledgeWireMetadata;
pub use gwt::project_transport::{ClientScope, DispatchTarget, OutboundEvent};

pub(crate) use gwt::project_runtime::agent_frontend::AgentFrontendDispatchOutcome;

#[cfg(test)]
type AgentDispatchTestHook = std::cell::RefCell<Option<Box<dyn FnOnce()>>>;

#[cfg(test)]
std::thread_local! {
    static RUNTIME_HOOK_AGENT_FAILURE_AFTER_SCAN_TEST_HOOK: AgentDispatchTestHook =
        const { AgentDispatchTestHook::new(None) };
}

#[cfg(test)]
fn run_agent_dispatch_test_hook(slot: &'static std::thread::LocalKey<AgentDispatchTestHook>) {
    slot.with(|slot| {
        if let Some(hook) = slot.borrow_mut().take() {
            hook();
        }
    });
}

pub fn build_frontend_sync_events(
    client_id: &str,
    workspace: gwt::AppStateView,
    terminal_statuses: Vec<(String, WindowProcessStatus, String)>,
    terminal_snapshots: Vec<(String, Vec<u8>, Option<u64>)>,
    launch_wizard: Option<gwt::LaunchWizardView>,
    pending_update: Option<gwt_core::update::UpdateState>,
) -> Vec<OutboundEvent> {
    let mut events = vec![OutboundEvent::reply(
        client_id,
        BackendEvent::WorkspaceState { workspace },
    )];

    for (id, status, detail) in terminal_statuses {
        events.push(OutboundEvent::reply(
            client_id,
            BackendEvent::TerminalStatus {
                id,
                status,
                detail: Some(detail),
                error_code: None,
                retryable: None,
            },
        ));
    }

    events.push(OutboundEvent::reply(
        client_id,
        BackendEvent::LaunchWizardState {
            wizard: launch_wizard.map(Box::new),
        },
    ));

    if let Some(state) = pending_update {
        events.push(OutboundEvent::reply(
            client_id,
            BackendEvent::UpdateState(state),
        ));
    }

    // SPEC-2359 W-17 (FR-397): bulky terminal snapshots go last so a
    // reconnect replay delivers lightweight state (wizard, statuses, update)
    // before scrollback payloads, instead of burying it behind them.
    for (id, snapshot, stream_seq) in terminal_snapshots {
        events.push(terminal_snapshot_reply(client_id, id, snapshot, stream_seq));
    }

    events
}

fn terminal_snapshot_reply(
    client_id: &str,
    id: String,
    snapshot: Vec<u8>,
    stream_seq: Option<u64>,
) -> OutboundEvent {
    let data_base64 = base64::engine::general_purpose::STANDARD.encode(snapshot);
    OutboundEvent::reply(
        client_id,
        BackendEvent::TerminalSnapshot { id, data_base64 },
    )
    .with_terminal_stream_seq(stream_seq)
}

#[derive(Debug, Clone)]
pub struct ProjectTabRuntime {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) project_root: PathBuf,
    pub(crate) kind: gwt::ProjectKind,
    pub(crate) workspace: WindowRegistry,
    /// SPEC-1934 US-6: in-memory flag set when the tab was opened on a Normal
    /// Git layout that we want to migrate. The frontend sees a
    /// [`BackendEvent::MigrationDetected`] until the user picks Migrate /
    /// Skip / Quit. Not persisted: re-detected on every launch.
    pub(crate) migration_pending: bool,
    /// SPEC-2014 FR-PERF-003: cached `git rev-parse --git-common-dir`
    /// resolution for this tab. `gwt_git::worktree::main_worktree_root`
    /// spawns `git.exe`; on Windows every spawn costs several hundred
    /// milliseconds (`CreateProcess` + Defender real-time scan). The Launch
    /// Wizard / Start Work / Add Agent / Resume Workspace paths used to call
    /// it on every open, accounting for the bulk of the cold-open delay.
    /// We resolve the value on first access and reuse it for the lifetime
    /// of the tab; the [`Arc`] wrapper keeps `ProjectTabRuntime: Clone`.
    pub(crate) main_worktree_root_cache: std::sync::Arc<std::sync::OnceLock<PathBuf>>,
}

impl ProjectTabRuntime {
    /// Return the cached primary repository root for this tab, lazily
    /// resolving it on first access (FR-PERF-003). Falls back to
    /// `project_root` when `git rev-parse --git-common-dir` fails so the
    /// caller never has to deal with `Result`.
    pub(crate) fn main_worktree_root(&self) -> PathBuf {
        self.main_worktree_root_cache
            .get_or_init(|| {
                gwt_git::worktree::main_worktree_root(&self.project_root)
                    .unwrap_or_else(|_| self.project_root.clone())
            })
            .clone()
    }
}

#[derive(Debug, Clone)]
pub struct WindowAddress {
    pub(crate) tab_id: String,
    pub(crate) raw_id: String,
}

#[derive(Debug, Clone)]
pub struct LaunchWizardSession {
    pub(crate) project_context: ProjectContext,
    pub(crate) tab_id: String,
    pub(crate) wizard_id: String,
    pub(crate) wizard: LaunchWizardState,
    pub(crate) workspace_resume_context: Option<WorkspaceResumeContext>,
    pub(crate) agent_kanban_target: Option<AgentKanbanLaunchTarget>,
    /// The page whose one press starts this as soon as its place is known.
    /// The launch answers that page, as every submitted launch does.
    pub(crate) auto_submit_after_runtime_resolution: Option<String>,
    pub(crate) scheduler_profile_save: Option<SchedulerProfileSaveContext>,
    pub(crate) scheduler_launch_issue_number: Option<u64>,
    /// Typed front door for the wizard. Manual holder arbitration is allowed
    /// only for an explicit Launch Agent invocation; it must never be inferred
    /// from a linked Issue on Start Work, Knowledge, Monitor, or resume flows.
    pub(crate) origin: LaunchWizardOrigin,
    /// Exact manual-holder arbitration snapshot. `None` on autonomous,
    /// startup, Resume, Continue Work, and Issues launch adapters.
    pub(crate) manual_holder_intent: Option<ManualLaunchHolderIntent>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ManualLaunchHolderIntent {
    pub(crate) fingerprint: String,
    pub(crate) owner: gwt::cli::execution_state::ExecutionOwnerKey,
    pub(crate) predecessor: gwt_agent::SessionExecutionIdentity,
    pub(crate) predecessor_kind: gwt_agent::ManualLaunchSuccessorPredecessor,
    pub(crate) local_window_id: Option<String>,
    pub(crate) local_runtime_incarnation: Option<u64>,
    pub(crate) runtime_proof: Option<gwt_agent::ManualLaunchRuntimeEvidence>,
    pub(crate) operation_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ManualLaunchGenerationDisposition {
    NotApplicable,
    Genesis,
    Prepare(ManualLaunchPreparation),
    ExistingSuccessorWindow(String),
    ConfirmLive(ManualLaunchHolderIntent),
    Conflict(String),
    Unknown(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LaunchWizardOrigin {
    ManualLaunchAgent,
    AddAgent,
    Knowledge,
    StartWork,
    Scheduler,
    WorkspaceResume,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ManualLaunchPreparation {
    pub(crate) owner: gwt::cli::execution_state::ExecutionOwnerKey,
    pub(crate) expected_binding: gwt_agent::ExecutionBindingIdentity,
    pub(crate) expected_session: Option<gwt_agent::SessionExecutionIdentity>,
    pub(crate) expected_runtime: Option<gwt_agent::ManualLaunchRuntimeEvidence>,
    pub(crate) predecessor_kind: gwt_agent::ManualLaunchSuccessorPredecessor,
    pub(crate) operation_id: String,
}

impl ManualLaunchHolderIntent {
    fn preparation(&self) -> ManualLaunchPreparation {
        ManualLaunchPreparation {
            owner: self.owner,
            expected_binding: self.predecessor.execution_binding.identity.clone(),
            expected_session: Some(self.predecessor.clone()),
            expected_runtime: self.runtime_proof,
            predecessor_kind: self.predecessor_kind,
            operation_id: self.operation_id.clone(),
        }
    }

    fn decision_view(&self, holder_summary: String) -> gwt::LaunchWizardHolderDecisionView {
        let local = self.local_window_id.is_some();
        gwt::LaunchWizardHolderDecisionView {
            fingerprint: self.fingerprint.clone(),
            holder_session_id: self.predecessor.session_id.clone(),
            holder_window_id: self.local_window_id.clone(),
            holder_summary,
            stop_available: local,
            stop_unavailable_reason: (!local)
                .then(|| "The current holder is not controlled by this gwt window.".to_string()),
            move_available: local,
            move_unavailable_reason: (!local)
                .then(|| "The current holder pane is not available in this window.".to_string()),
        }
    }
}

#[derive(Debug, Clone)]
pub struct SchedulerProfileSaveContext {
    pub(crate) client_id: ClientId,
    pub(crate) issue_number: Option<u64>,
    /// Issue #4079 AC-2: the candidate pool as it was when the form opened, so
    /// the wizard can say which candidate the save replaces without re-reading
    /// preferences on every keystroke.
    pub(crate) pool: Vec<gwt::SchedulerLaunchProfile>,
    /// Issue #4911: the Agent Settings sets the settings form is editing.
    /// `None` for the per-Issue form, which still switches the pool head.
    pub(crate) sets: Option<SchedulerAgentSettingsSets>,
}

/// Issue #4911: the ordered Agent Settings sets of one open settings form,
/// one per launch candidate.
///
/// Only the open set lives in the wizard, and the wizard cannot show a saved
/// profile as it is: it fills an unset model or reasoning with its own default
/// and holds no runtime choice before its Runtime step. So a set is changed
/// only where the operator changed the form, and a set nobody touched is
/// written back unchanged.
#[derive(Debug, Clone)]
pub struct SchedulerAgentSettingsSets {
    /// Never empty. The entry at `active` is the open set as it was saved or
    /// last left; the wizard holds the operator's edits to it.
    pub(crate) profiles: Vec<gwt::SchedulerLaunchProfile>,
    pub(crate) active: usize,
    /// What the form read when the open set was opened, before any edit.
    /// `None` when the form could not launch that set's agent at all.
    pub(crate) opened_as: Option<gwt::SchedulerLaunchProfile>,
}

#[derive(Debug, Clone)]
pub struct AgentKanbanLaunchTarget {
    pub(crate) board_id: String,
    pub(crate) lane_id: gwt::AgentKanbanLane,
}

#[derive(Debug, Clone)]
pub(super) struct PreparedSchedulerLaunchFailure {
    session_mode: gwt_agent::SessionMode,
    retryable: bool,
    monitor: Option<gwt::SchedulerState>,
    error: Option<gwt::runtime_daemon_events::SchedulerControlPublishError>,
    committed: bool,
    retain_delivery: bool,
    status: Option<Box<gwt::SchedulerStatusView>>,
    defer_wake: bool,
}

#[derive(Debug, Clone)]
#[cfg(test)]
enum PreparedSchedulerAgentFailure {
    Committed {
        monitor: Option<Box<gwt::SchedulerState>>,
        issue_number: Option<u64>,
        emit_local_snapshot: bool,
    },
    Rejected,
    Error(gwt::runtime_daemon_events::SchedulerControlPublishError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RuntimeHookAgentFailureIdentity {
    context: ProjectContext,
    window_id: String,
    lifecycle_generation: Option<u64>,
    session_id: Option<String>,
    runtime_incarnation: Option<u64>,
}

#[derive(Debug, Clone)]
#[cfg(test)]
struct RuntimeHookAgentFailureSource {
    identity: RuntimeHookAgentFailureIdentity,
    generations: Arc<Mutex<HashMap<String, u64>>>,
    launch: Option<(u64, gwt::SchedulerLaunchIdentity)>,
}

#[cfg(test)]
impl RuntimeHookAgentFailureSource {
    fn generation_matches(&self, generations: &HashMap<String, u64>) -> bool {
        generations.get(&self.identity.window_id).copied() == self.identity.lifecycle_generation
    }

    fn launch_matches(&self, monitor: &gwt::SchedulerState) -> bool {
        match &self.launch {
            Some((issue, launch)) => monitor.launch_identity(*issue) == *launch,
            None => monitor
                .launched_window_issue(&self.identity.window_id)
                .is_none(),
        }
    }

    fn is_current(&self, monitor: Option<&gwt::SchedulerState>) -> bool {
        let generations = self
            .generations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.generation_matches(&generations)
            && monitor.is_none_or(|monitor| self.launch_matches(monitor))
    }
}

#[derive(Debug, Clone)]
#[cfg(test)]
pub(crate) struct PreparedRuntimeHookAgentFailure {
    identity: RuntimeHookAgentFailureIdentity,
    message: String,
    issue_number_hint: Option<u64>,
    result: PreparedSchedulerAgentFailure,
    status: Option<Box<gwt::SchedulerStatusView>>,
}

#[derive(Debug, Clone)]
pub(crate) struct SchedulerAnswerDelivery {
    pub(crate) project_root: PathBuf,
    pub(crate) issue_number: u64,
    pub(crate) holder_window_id: String,
    pub(crate) delivery_id: Option<String>,
    pub(crate) local_delivery_key: String,
    pub(crate) owner_pane_id: String,
    pub(crate) runtime_incarnation: u64,
    pub(crate) owner_identity: gwt::daemon_subscriber::ProjectOwnerIdentity,
    pub(crate) submitted: bool,
    pub(crate) result: Result<(), String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SchedulerLaunchDeliveryState {
    Rejecting {
        operation_id: String,
    },
    Materializing {
        window_id: String,
        started_at: std::time::Instant,
        // A successful launch retains its immutable operation in this owner epoch.
        accepted_owner: Option<gwt::daemon_subscriber::ProjectOwnerIdentity>,
        observation_error_reported: bool,
    },
    LaunchedPendingAck {
        window_id: String,
    },
    Launched {
        window_id: String,
    },
    LaunchFailed {
        message: String,
        session_mode: gwt_agent::SessionMode,
        retryable: bool,
        // Retain the original candidate and pane generation across an unknown commit.
        fresh_execution: Option<(String, Box<gwt_agent::SessionExecutionIdentity>, u64)>,
    },
}

/// Immutable GUI observation captured before launch delivery I/O runs on a worker.
#[cfg(test)]
pub(super) use gwt::project_runtime::installation::SchedulerLaunchClaimInput;

/// Issue #4378 AC-2: one Issues launch delivery held until the startup
/// generation reaper reports back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DeferredSchedulerLaunch {
    pub(crate) project_root: PathBuf,
    pub(crate) issue_number: u64,
    pub(crate) linked_issue_kind: gwt::LinkedIssueKind,
    pub(crate) delivery_id: Option<String>,
    pub(crate) launch_session_strategy: gwt::SchedulerLaunchSessionStrategy,
    /// The additional launch this request opens (Issue #8950).
    pub(crate) reservation_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SchedulerFailureCommit {
    Committed(Option<u64>),
    Rejected,
    AuthorityExhausted,
}

fn scheduler_writer_conflict_commit(
    outcome: gwt::SchedulerResumeWriterConflictOutcome,
    issue_number: u64,
) -> SchedulerFailureCommit {
    match outcome {
        gwt::SchedulerResumeWriterConflictOutcome::Requeued => {
            SchedulerFailureCommit::Committed(Some(issue_number))
        }
        gwt::SchedulerResumeWriterConflictOutcome::Rejected => SchedulerFailureCommit::Rejected,
        gwt::SchedulerResumeWriterConflictOutcome::AuthorityExhausted => {
            SchedulerFailureCommit::AuthorityExhausted
        }
    }
}

const SCHEDULER_MATERIALIZING_TTL: std::time::Duration = std::time::Duration::from_secs(60);

#[derive(Debug, Clone)]
pub struct IssueLaunchWizardPrepared {
    pub(crate) project_context: ProjectContext,
    pub(crate) client_id: ClientId,
    pub(crate) id: String,
    pub(crate) knowledge_kind: KnowledgeKind,
    pub(crate) tab_id: String,
    pub(crate) project_root: PathBuf,
    pub(crate) issue_number: u64,
    pub(crate) result: Result<String, String>,
}

#[derive(Debug, Clone)]
pub struct ProjectOpenTarget {
    pub(crate) project_root: PathBuf,
    pub(crate) title: String,
    pub(crate) kind: gwt::ProjectKind,
    /// `true` when the resolved layout is a Normal Git checkout that gwt would
    /// like to migrate to its Nested Bare+Worktree convention (SPEC-1934 US-6).
    pub(crate) needs_migration: bool,
}

/// Immutable address captured by a request or worker; reopening never reuses its generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProjectContext {
    pub(crate) tab_id: String,
    pub(crate) project_key: gwt_core::repo_hash::ProjectKey,
    pub(crate) generation: u64,
    pub(crate) project_root: PathBuf,
}

/// A durable Issues control whose daemon commit is awaited off the event loop.
#[derive(Debug, Clone)]
pub(crate) enum SchedulerLaneControl {
    MaxActive {
        max_active_agents: Option<usize>,
        changed_at: String,
        control_id: String,
    },
    DeliveryLimits(gwt::scheduler::DeliveryLimitsChange),
    QueuePush {
        issue_numbers: Vec<u64>,
        /// Take them from the queue of another machine.
        force: bool,
        now: String,
    },
    QueueRemove {
        issue_numbers: Vec<u64>,
        now: String,
    },
    /// Take over the queue saved under another name of a computer.
    QueueAdopt {
        terminal: String,
        now: String,
    },
    QueueMove {
        issue_number: u64,
        position: usize,
        now: String,
    },
}

impl SchedulerLaneControl {
    fn operation(&self) -> &'static str {
        match self {
            Self::MaxActive { .. } => "max-active",
            Self::DeliveryLimits(_) => "delivery-limits",
            Self::QueuePush { .. } => "queue-push",
            Self::QueueRemove { .. } => "queue-remove",
            Self::QueueAdopt { .. } => "queue-adopt",
            Self::QueueMove { .. } => "queue-move",
        }
    }

    /// The control without the Issues another machine has, and those Issues.
    /// `None` when nothing is left to do. It can ask GitHub.
    fn without_held_elsewhere(
        &self,
        project_root: &Path,
    ) -> (
        Option<Self>,
        Vec<gwt::scheduler::queue_places::QueuedElsewhere>,
    ) {
        let mut control = self.clone();
        let Self::QueuePush {
            issue_numbers,
            force,
            ..
        } = &mut control
        else {
            return (Some(control), Vec::new());
        };
        let held =
            gwt::scheduler::queue_places::held_before_push(project_root, issue_numbers, *force);
        if held.is_empty() {
            return (Some(control), held);
        }
        issue_numbers.retain(|number| held.iter().all(|other| other.issue_number != *number));
        let left = !issue_numbers.is_empty();
        (left.then_some(control), held)
    }

    /// The reply a queue operation owes its origin client.
    fn queue_result(&self) -> Option<(&'static str, Vec<u64>)> {
        match self {
            Self::MaxActive { .. } | Self::DeliveryLimits(_) => None,
            Self::QueuePush { issue_numbers, .. } => Some(("push", issue_numbers.clone())),
            Self::QueueRemove { issue_numbers, .. } => Some(("remove", issue_numbers.clone())),
            Self::QueueAdopt { .. } => Some(("adopt", Vec::new())),
            Self::QueueMove { issue_number, .. } => Some(("move", vec![*issue_number])),
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct PendingSchedulerLaneControl {
    context: ProjectContext,
    ticket: Arc<()>,
    client_id: ClientId,
    control: SchedulerLaneControl,
}

#[derive(Default)]
pub(crate) struct SchedulerControlLane {
    requests: std::collections::VecDeque<PendingSchedulerLaneControl>,
    deferred_profiles: Vec<UserEvent>,
}

#[derive(Debug, Clone)]
pub(crate) struct PreparedSchedulerLaneControl {
    context: ProjectContext,
    ticket: Arc<()>,
    /// Issues a push left out, because another machine has them.
    pub(crate) held: Vec<gwt::scheduler::queue_places::QueuedElsewhere>,
    pub(crate) result: Result<
        Option<Box<gwt::SchedulerState>>,
        gwt::runtime_daemon_events::SchedulerControlPublishError,
    >,
}

pub(crate) struct ProjectRuntimeState {
    pub(crate) workspace_state_notice: Option<gwt::WorkspaceStateNoticeView>,
    /// Direct roster requests and receipts invalidate older background views.
    pub(crate) agent_roster_foreground: Arc<()>,
    /// Last published view of saved-work Switches advanced by the Monitor.
    agent_switch_snapshot: Option<gwt::scheduler::AgentSwitchSnapshot>,
    /// Authoritative PM publications fence older roster status snapshots.
    pm_status_epoch: std::sync::atomic::AtomicU64,
    pub(crate) project_owner_health: Option<gwt::protocol::ProjectOwnerHealthView>,
    pub(crate) project_owner_connection_id: u64,
    pub(crate) project_owner_identity: Option<gwt::daemon_subscriber::ProjectOwnerIdentity>,
    pub(crate) project_owner_execution_status: Option<gwt::protocol::ProjectExecutionStatusView>,
    /// Issue #8121: an owner inventory (ListPanes) is currently running for
    /// this project. Plain inventory requests arriving while one is in
    /// flight are coalesced into `owner_inventory_rerun` instead of each
    /// spawning their own runtime, connection, and full pane listing.
    pub(crate) owner_inventory_inflight: std::cell::Cell<bool>,
    /// Issue #8121: a plain inventory request arrived while one was in
    /// flight; the completion handler re-runs exactly one inventory.
    pub(crate) owner_inventory_rerun: std::cell::Cell<bool>,
    /// Latest close preview nonce for each requesting connection; never persisted.
    pub(crate) close_project_nonces: HashMap<ClientId, String>,
    pub(crate) project_views: project_execution_policy::ProjectViewState,
    /// Single-use launch requests keyed by the exact wizard that produced
    /// them. The visible modal may be replaced before the queued event runs;
    /// materialization ownership must not move with that global UI slot.
    pub(crate) pending_launch_wizard_materializations: HashMap<String, LaunchWizardSession>,
    /// Issue #3505: prefs-path scoped scheduled scans currently running in a
    /// blocking worker. Duplicate ticks are coalesced by dropping them while
    /// the same canonical project scope is in flight.
    pub(crate) scheduler_scheduled_scans_in_flight: HashSet<PathBuf>,
    /// Renewals have their own lane so slow scans cannot delay live claims.
    pub(crate) scheduler_claim_renewals_in_flight: Arc<std::sync::atomic::AtomicBool>,
    /// Latest published read model; capacity refreshes preserve scan/queue authority.
    pub(crate) scheduler_status_cache: std::cell::RefCell<Option<gwt::SchedulerStatusView>>,
    /// Project-only refreshes can update the status cache before the Hub sees it.
    last_hub_autonomy: std::cell::RefCell<Option<gwt::ProjectAutonomyView>>,
    pub(crate) scheduler_list_revision: std::cell::Cell<u64>,
    pub(crate) scheduler_status_revision: std::cell::Cell<u64>,
    /// Capacity overlays advance the cache revision but do not refresh drain state.
    scheduler_full_status_revision: std::cell::Cell<u64>,
    pub(crate) scheduler_inbox_revision: std::cell::Cell<u64>,
    scheduler_inbox_broadcast_revision: std::cell::Cell<Option<u64>>,
    pub(crate) scheduler_inbox_cache: std::cell::RefCell<Option<Vec<gwt::SchedulerInboxItem>>>,
    pub(crate) scheduler_list_requests: HashMap<ClientId, Arc<()>>,
    /// One actionable notice shared by PM preparation and Monitor snapshots.
    pub(crate) project_attention_notice:
        std::cell::RefCell<Option<(String, gwt_core::timestamp::UtcTimestamp)>>,
    /// SPEC-2359 W-15 (FR-386): per-project set of branches (canonical names)
    /// fully merged into a base on origin, filled by the background merge
    /// scan. Runtime-only; never persisted.
    /// SPEC-2359 W-15/W16-4 (FR-386/FR-391): merged branches per project →
    /// merge reference time (branch tip committer time proxy). Drives the
    /// "safe to delete" badge and the derived Done-equivalent classification.
    pub(crate) work_merged_branches:
        HashMap<PathBuf, HashMap<String, gwt_core::timestamp::UtcTimestamp>>,
    /// Same root fix for the home works.json (megabytes of Work items +
    /// events): shared cache hits reuse an Arc instead of re-parsing or deep
    /// cloning per projection event.
    pub(crate) work_items_cache: Arc<Mutex<gwt_core::workspace_projection::WorkItemsCache>>,
    /// SPEC-3170 FR-076: latest fully built projection per tab. FrontendReady
    /// replays this snapshot (or a live-session-only fallback) without
    /// entering disk-backed projection loading on the GUI event loop.
    pub(crate) active_work_projection_cache:
        std::cell::RefCell<HashMap<String, gwt::ActiveWorkProjectionView>>,
    /// Reject watcher patches prepared before another cache or window mutation.
    pub(crate) workspace_projection_revision: std::cell::Cell<u64>,
    pub(crate) workspace_projection_requested_revision: std::cell::Cell<u64>,
    workspace_patch_running: std::cell::Cell<Option<u64>>,
    workspace_patch_pending:
        std::cell::RefCell<Option<Box<gwt_core::workspace_projection::WorkspaceProjection>>>,
    /// Background-serialized wire snapshots paired with the view cache. Tab
    /// changes and frontend hydration reuse these Arcs instead of cloning and
    /// serializing a large Work graph on tao.
    pub(crate) active_work_projection_payload_cache: std::cell::RefCell<HashMap<String, Arc<str>>>,

    /// SPEC-3431 FR-001: window ids of in-flight PM launches, mapped to the
    /// project root whose `agents.json` must record the resulting session. The
    /// entry is consumed by native launch completion to project the owner's
    /// durable PM registration into the GUI's read-only cache.
    pub(crate) pending_pm_launches: HashMap<String, PathBuf>,
    /// Windows of Project Managers that could not start. They show the reason
    /// until the next start takes their place, and never pass for a task.
    pub(crate) failed_pm_windows: HashSet<String>,
    /// The Session registered as the Project Manager when the project was
    /// opened. Its saved window is known by it before the PM starts again.
    pub(crate) saved_pm_session: Option<String>,
    /// Restarts after a PM that could not be resumed. The registration, and
    /// the crash count with it, is released on that path (#8121).
    pub(crate) pm_fallback_restarts: pm::PmFallbackRestarts,
    /// How often the place of the PM was still taken.
    pub(crate) pm_place_looks: pm::PmFallbackRestarts,
    /// Its PM is not started before then: every account it can use is at its
    /// usage limit.
    pub(crate) pm_start_waits_until: Option<gwt_core::timestamp::UtcTimestamp>,
    /// Its PM that waits for room or for its place.
    pub(crate) pm_to_bring_back: Option<pm::PmToBringBack>,
    pub(crate) startup_pm_wait_until: Option<std::time::Instant>,
    seat_wait: seat_wait::SeatWait,
    pub(crate) startup_pm_wait_issues: HashSet<u64>,
    /// Repositories whose explicit PM-capable pane close has been accepted but
    /// whose durable deregistration is still running. Automatic ensure must
    /// not reload the predecessor registration and respawn it in this gap.
    pub(crate) pending_pm_closes: HashMap<PathBuf, usize>,
    /// SPEC-3431 FR-020/FR-021: project root -> registered PM session id.
    /// A read-through cache of `agents.json` so the per-broadcast window view can
    /// mark the PM window without touching disk on every render. Refreshed
    /// wherever the registration is read or written.
    pub(crate) pm_sessions: HashMap<PathBuf, String>,
    /// One bounded append reader per Project; native file reads stay off tao.
    pub(crate) pm_conversation_reader: Arc<Mutex<gwt::pm_conversation::PmConversationReader>>,
    /// What the person said to the PM and it has not read yet.
    pub(crate) pm_words: Arc<Mutex<gwt::pm_words::PmWords>>,
    /// Apart from the PM's, so that reading an old Session does not make the
    /// PM conversation read its whole store again.
    pub(crate) session_history_reader: Arc<Mutex<gwt::pm_conversation::PmConversationReader>>,
    pub(crate) pm_reports_reader: Arc<Mutex<gwt::pm_current::PmReportsReader>>,
    /// SPEC-3431 T-093 (FR-012): per project, the monitor signal set the wake
    /// path has already seen. The first snapshot is a baseline; only signals
    /// beyond it can wake a quiet PM, so one event wakes at most once.
    pub(crate) pm_wake_seen: HashMap<PathBuf, std::collections::BTreeSet<String>>,
    /// What became of the questions that wait for the user, as the last
    /// scheduled read found it (scheduler FR-024, decision-queue FR-036).
    pub(crate) question_premises: gwt::decision_premises::Premises,
    pub(crate) pm_agent_idle_wakes: pm::AgentIdleWakes,
    /// Issue #3702: one coalesced wake waiting for the PM composer to submit
    /// or clear. Keyed by the live PM window id.
    pub(crate) pending_pm_wakes: HashMap<String, pm::PmWakeDecision>,
    /// The tasks that wait for a sign-in, as the last list said; `None` until
    /// this gwt saw a list.
    pub(crate) signed_out_tasks: Option<std::collections::BTreeSet<u64>>,
    /// Issue #4375: repositories whose PM worktree preparation is running on a
    /// blocking worker. Preparing the worktree is Git work that used to run on
    /// the GUI event loop, where it was atomic; this gate keeps a second ensure
    /// from starting a duplicate preparation — and therefore a second PM pane —
    /// while the first one is still in flight.
    pub(crate) pending_pm_worktree_preparations: HashSet<PathBuf>,
    pub(crate) project_index_bootstrap:
        crate::project_index_bootstrap::ProjectIndexBootstrapService,
    /// Issue #4433: latest Branch Cleanup status per cleanup surface, so a
    /// client that reconnects mid-cleanup can pull the in-flight operation's
    /// state instead of reporting a failure that never happened. Shared with
    /// the cleanup worker threads, and not persisted with the session state.
    pub(crate) branch_cleanup_operations: Arc<gwt::BranchCleanupOperationStore>,
    #[cfg(test)]
    pub(crate) continue_work_outcomes: HashMap<String, CachedContinueWorkOutcome>,
    pub(crate) update_auto_apply: gwt::update_drain::UpdateAutoApplyPlanner,
    pub(crate) context: ProjectContext,
    pub(crate) launch_wizard: Option<LaunchWizardSession>,
}

const NO_ACCOUNT_FOR_TASKS: &str =
    "No account on this computer can work on tasks yet. Add one in Tools and accounts, then turn this on.";

/// Tell the client that asked. Where nobody pressed just now, as for a start
/// that waited, everyone in the project hears of it.
fn tell_client_or_project(
    context: &ProjectContext,
    client_id: &str,
    event: BackendEvent,
) -> OutboundEvent {
    if client_id.is_empty() {
        OutboundEvent::project(context.project_key.clone(), event)
            .with_error_project_root(&context.project_root)
    } else {
        OutboundEvent::reply(client_id, event)
    }
}

pub(crate) fn initial_project_states(
    incarnations: &HashMap<String, ProjectIncarnation>,
) -> HashMap<gwt_core::repo_hash::ProjectKey, ProjectRuntimeState> {
    incarnations
        .iter()
        .map(|(tab_id, identity)| {
            let context = ProjectContext {
                tab_id: tab_id.clone(),
                project_key: identity.project_key.clone(),
                generation: identity.generation,
                project_root: identity.project_root.clone(),
            };
            let saved_pm_session = pm::registered_session(&context.project_root);
            (
                context.project_key.clone(),
                ProjectRuntimeState {
                    workspace_state_notice: None,
                    agent_roster_foreground: Arc::new(()),
                    agent_switch_snapshot: None,
                    pm_status_epoch: std::sync::atomic::AtomicU64::new(0),
                    project_owner_health: None,
                    project_owner_connection_id: 0,
                    project_owner_identity: None,
                    project_owner_execution_status: None,
                    owner_inventory_inflight: Default::default(),
                    owner_inventory_rerun: Default::default(),
                    close_project_nonces: HashMap::new(),
                    project_views: Default::default(),
                    pending_pm_launches: Default::default(),
                    failed_pm_windows: Default::default(),
                    saved_pm_session,
                    pm_fallback_restarts: Default::default(),
                    pm_place_looks: Default::default(),
                    pm_start_waits_until: None,
                    pm_to_bring_back: None,
                    startup_pm_wait_until: None,
                    seat_wait: Default::default(),
                    startup_pm_wait_issues: Default::default(),
                    pending_pm_closes: Default::default(),
                    pm_sessions: Default::default(),
                    pm_conversation_reader: Default::default(),
                    pm_words: Default::default(),
                    session_history_reader: Arc::new(Mutex::new(
                        gwt::pm_conversation::PmConversationReader::for_sessions(),
                    )),
                    pm_reports_reader: Default::default(),
                    pm_wake_seen: Default::default(),
                    question_premises: Default::default(),
                    pm_agent_idle_wakes: Default::default(),
                    pending_pm_wakes: Default::default(),
                    signed_out_tasks: Default::default(),
                    pending_pm_worktree_preparations: Default::default(),
                    pending_launch_wizard_materializations: HashMap::new(),
                    scheduler_scheduled_scans_in_flight: HashSet::new(),
                    scheduler_claim_renewals_in_flight: Default::default(),
                    scheduler_status_cache: Default::default(),
                    last_hub_autonomy: Default::default(),
                    scheduler_list_revision: Default::default(),
                    scheduler_status_revision: Default::default(),
                    scheduler_full_status_revision: Default::default(),
                    scheduler_inbox_revision: Default::default(),
                    scheduler_inbox_broadcast_revision: Default::default(),
                    scheduler_inbox_cache: Default::default(),
                    scheduler_list_requests: Default::default(),
                    project_attention_notice: Default::default(),
                    work_merged_branches: HashMap::new(),
                    work_items_cache: Arc::new(Mutex::new(
                        gwt_core::workspace_projection::WorkItemsCache::new(),
                    )),
                    active_work_projection_cache: std::cell::RefCell::new(HashMap::new()),
                    workspace_projection_revision: Default::default(),
                    workspace_projection_requested_revision: Default::default(),
                    workspace_patch_running: Default::default(),
                    workspace_patch_pending: Default::default(),
                    active_work_projection_payload_cache: std::cell::RefCell::new(HashMap::new()),
                    project_index_bootstrap: Default::default(),
                    branch_cleanup_operations: Arc::new(gwt::BranchCleanupOperationStore::new()),
                    context,
                    launch_wizard: None,
                    update_auto_apply: Default::default(),
                    #[cfg(test)]
                    continue_work_outcomes: HashMap::new(),
                },
            )
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProjectIncarnation {
    pub(crate) project_key: gwt_core::repo_hash::ProjectKey,
    pub(crate) generation: u64,
    pub(crate) project_root: PathBuf,
    pub(crate) migration_pending: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ProjectNavigationSource {
    Open {
        request_id: Option<String>,
    },
    /// The page of a closed project was opened, and waits for it.
    Route {
        project_key: gwt_core::repo_hash::ProjectKey,
        path: PathBuf,
    },
    /// gwt opens the overall PM's own place. Nobody navigates to it.
    OverallPm,
    Clone {
        client_id: String,
        workspace_home: PathBuf,
    },
    #[cfg(test)]
    Switch {
        tab_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProjectNavigationRequest {
    pub(crate) id: u64,
    pub(crate) source: ProjectNavigationSource,
    pub(crate) target_incarnation: Option<ProjectIncarnation>,
}

#[derive(Debug, Clone)]
pub(crate) struct PreparedProjectOpen {
    pub(crate) target: ProjectOpenTarget,
    pub(crate) project_key: gwt_core::repo_hash::ProjectKey,
    pub(crate) workspace: gwt::PersistedWindowRegistry,
    pub(crate) window_restores: Vec<PreparedProjectWindowRestore>,
    pub(crate) recent_path: PathBuf,
    pub(crate) migration: Option<PreparedMigrationSnapshot>,
}

#[derive(Debug, Clone)]
pub(crate) enum PreparedProjectWindowRestore {
    Agent {
        window_id: String,
        session: Box<gwt_agent::Session>,
        workspace_resume_context: Option<WorkspaceResumeContext>,
    },
    Process {
        window_id: String,
        preset: WindowPreset,
    },
}

#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PreparedProjectSwitch {
    pub(crate) tab_id: String,
    pub(crate) project_key: gwt_core::repo_hash::ProjectKey,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PreparedMigrationSnapshot {
    pub(crate) branch: Option<String>,
    pub(crate) has_dirty: bool,
    pub(crate) locked_worktrees: Vec<String>,
    pub(crate) has_submodules: bool,
    pub(crate) leftover: Box<gwt_core::migration::Leftover>,
}

#[derive(Debug, Clone)]
pub(crate) enum ProjectNavigationPayload {
    Open(PreparedProjectOpen),
    #[cfg(test)]
    Switch(PreparedProjectSwitch),
}

#[derive(Debug, Clone)]
pub(crate) struct ProjectNavigationPrepared {
    pub(crate) request: ProjectNavigationRequest,
    pub(crate) result: Result<ProjectNavigationPayload, String>,
    /// How the folder was found, when a page waits for a project that did
    /// not open.
    pub(crate) folder: Option<gwt::ProjectFolderState>,
}

/// SPEC-3075 FR-006: at most this many Workspaces get an AI-polished summary per
/// scan, bounding both the git calls and the AI prompt size for large repos.
const AI_SUMMARY_BRANCH_CAP: usize = 40;

/// Issue #3604: minimum spacing between two repository-wide PR-title
/// enumerations for the same project.
///
/// Each enumeration is a `gh pr list --state all --limit 999` — up to ten
/// GraphQL requests out of a 5000-point hourly budget — and it used to ride the
/// 30s ingest throttle, so a GUI in ordinary use re-enumerated every PR in the
/// repository twice a minute. Bounded staleness is the right trade here: the
/// rail falls back to the branch's tip commit subject until the title arrives,
/// and a project-open refresh bypasses the window entirely
/// ([`AppRuntime::spawn_work_events_ingest`]).
pub(crate) const WORK_PR_TITLES_SCAN_WINDOW: std::time::Duration =
    std::time::Duration::from_secs(5 * 60);

/// SPEC-3075 FR-006: a tip commit subject that carries no real purpose — merge
/// commits and release-version bumps. These are the cases the AI polish targets
/// (it reads the underlying feature commits instead).
fn is_summary_noise(subject: &str) -> bool {
    let s = subject.trim();
    s.is_empty()
        || s.starts_with("Merge pull request")
        || s.starts_with("Merge branch")
        || s.starts_with("Merge remote-tracking")
        || s.starts_with("Merge tag")
        || s.starts_with("merge:")
        || s.starts_with("chore: merge")
        || s.starts_with("chore(release):")
        || s.starts_with("chore(deps):")
}

/// SPEC-3075 FR-006: build the AI-summary inputs for a project. For every
/// non-terminal Workspace whose branch tip is merge/release noise, gather the
/// recent non-merge commit subjects (the real work) plus the owner. Only the
/// noisy Workspaces are included (PR titles / clean commit subjects need no
/// polish), and the count is capped. Pure structured meta — no transcript.
fn build_ai_summary_inputs(project_root: &Path, cap: usize) -> Vec<gwt_ai::WorkSummaryInput> {
    let Ok(projection) =
        gwt_core::workspace_projection::load_or_synthesize_workspace_work_items(project_root)
    else {
        return Vec::new();
    };
    let tip_subjects = gwt_git::refs::branch_tip_subjects(project_root).unwrap_or_default();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut inputs = Vec::new();
    for item in &projection.work_items {
        if item.is_terminal() || inputs.len() >= cap {
            continue;
        }
        let Some(branch) = item
            .execution_containers
            .iter()
            .find_map(|container| container.branch.as_deref())
            .map(crate::runtime_support::normalize_branch_name)
            .filter(|branch| !branch.is_empty())
        else {
            continue;
        };
        if !seen.insert(branch.clone()) {
            continue;
        }
        let tip = tip_subjects
            .get(&branch)
            .or_else(|| tip_subjects.get(&format!("origin/{branch}")))
            .map(String::as_str)
            .unwrap_or("");
        // Only polish the noisy ones — a clean tip subject is already a usable
        // summary, and a missing branch has nothing to read.
        if !is_summary_noise(tip) {
            continue;
        }
        let mut signals =
            gwt_git::commit::branch_recent_subjects(project_root, &branch, 5).unwrap_or_default();
        if signals.is_empty() {
            signals = gwt_git::commit::branch_recent_subjects(
                project_root,
                &format!("origin/{branch}"),
                5,
            )
            .unwrap_or_default();
        }
        signals.retain(|subject| !is_summary_noise(subject));
        if signals.is_empty() {
            continue;
        }
        inputs.push(gwt_ai::WorkSummaryInput {
            branch,
            owner: item.owner.clone(),
            signals,
        });
    }
    inputs
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ApprovalPromptLatch {
    pub(crate) active_fingerprint: Option<u64>,
    pub(crate) resolving_fingerprint: Option<u64>,
    pub(crate) resolution_started: bool,
    pub(crate) pending_settle_token: Option<u64>,
}

/// Issue #3616: a quota notice seen on a live pane, awaiting confirmation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ProviderQuotaCandidate {
    /// When this uninterrupted run of the notice began. Reset whenever the
    /// notice leaves the screen or the agent shows activity, so the settle
    /// window always measures continuous silence.
    pub(crate) first_seen: gwt_core::timestamp::UtcTimestamp,
}

/// Durable Issues outcome produced by a detached window-close
/// finalizer. Only the already-computed result returns to Tao; transport,
/// prefs locks, cache scans, and persistence all stay on the worker.
#[derive(Debug, Clone)]
pub(crate) enum WindowCloseMonitorResult {
    Noop,
    Failed(WindowCloseFailure),
}

/// What an accepted close could not finish. The window is gone either way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WindowCloseFailure {
    /// How far the clean-up came: `cancel_launch`, `owner_close` or `after_close`.
    pub(crate) stage: &'static str,
    pub(crate) error: String,
    /// Nobody confirmed that the program of the window ended.
    pub(crate) process_may_remain: bool,
    pub(crate) window: ClosedWindow,
}

/// The closed window as the person knew it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ClosedWindow {
    pub(crate) title: String,
    pub(crate) issue_number: Option<u64>,
    /// Its program had ended before the close, so none can be left.
    pub(crate) had_ended: bool,
}

impl WindowCloseFailure {
    /// The one alert of launch-flow-responsiveness AC-075.
    pub(crate) fn message(&self) -> String {
        let window = match self.window.title.trim() {
            "" => "A window".to_string(),
            title => format!("“{title}”"),
        };
        let said = if self.process_may_remain {
            gwt::notices::CLOSED_PROGRAM_MAY_RUN
        } else {
            gwt::notices::CLOSED_CLEANUP_FAILED
        };
        format!("{window} {said} ({})", self.error)
    }
}

pub struct AppRuntime {
    /// Revoke mobile authority before dropping the remaining runtime fields.
    pub(crate) mobile_host: gwt::mobile_host::MobileHost,
    #[cfg(test)]
    pub(crate) test_project_owners:
        HashMap<PathBuf, Arc<gwt::project_runtime::test_support::ProjectOwnerHarness>>,
    // One background collector per GUI lifetime, independent of open projects.
    pub(crate) _runtime_namespace_gc: Option<gwt::runtime_gc::RuntimeNamespaceGcTask>,
    pub(crate) project_states: HashMap<gwt_core::repo_hash::ProjectKey, ProjectRuntimeState>,
    pub(crate) project_aggregates: HashMap<gwt_core::repo_hash::ProjectKey, ProjectAggregateState>,
    /// The navigation's list as every connected page has it.
    pub(crate) sent_side_list: Option<side_list::SideList>,
    /// How the tasks of each open project stood when its pages heard last.
    pub(crate) sent_standings: HashMap<gwt_core::repo_hash::ProjectKey, side_list::Standings>,
    /// When each agent came to rest, as far as this process saw it.
    pub(crate) agent_rests: HashMap<String, side_list::AgentRest>,
    pub(crate) task_sites: task_sites::TaskSites,
    /// The notices of every project (notification-toast-center FR-033).
    pub(crate) notices: gwt::notices::NoticeList,
    /// Projects that were asked whether their older Board copy ended.
    pub(crate) board_copies_looked_at: HashSet<String>,
    pub(crate) next_project_aggregate_revision: u64,
    pub(crate) notification_coordinator: gwt::project_notifications::NotificationCoordinator,
    pub(crate) tabs: Vec<ProjectTabRuntime>,
    #[cfg(test)]
    pub(crate) active_tab_id: Option<String>,
    /// Canonical ProjectKey plus process-lifetime incarnation for every open
    /// tab. Kept outside `ProjectTabRuntime` so persisted/test tab fixtures do
    /// not grow a second identity field.
    pub(crate) project_tab_incarnations: HashMap<String, ProjectIncarnation>,
    pub(crate) next_project_incarnation: u64,
    pub(crate) project_navigation_request: u64,
    pub(crate) pending_project_navigation: Option<ProjectNavigationRequest>,
    pub(crate) project_picker: project_tabs::ProjectPickerState,
    /// Issue #4538: `/p/<hash>` resolution cache and `gwt open` waiters.
    pub(crate) project_route: project_route::ProjectRouteState,
    pub(crate) recent_projects: Vec<gwt::RecentProjectEntry>,
    pub(crate) profile_selections: HashMap<String, String>,
    pub(crate) profile_config_path: Option<PathBuf>,
    pub(crate) runtimes: HashMap<String, WindowRuntime>,
    pub(crate) window_details: HashMap<String, String>,
    pub(crate) launch_error_terminal_details: HashMap<String, String>,
    pub(crate) window_lookup: HashMap<String, WindowAddress>,
    /// Process-local incarnation fence for detached window lifecycle work.
    /// Entries intentionally survive logical removal until the finalizer
    /// settles, so a same-id successor can invalidate the stale worker.
    pub(crate) window_lifecycle_generations: Arc<Mutex<HashMap<String, u64>>>,
    pub(crate) board_all_view_windows: HashSet<String>,
    /// Process-local Recovery Center row capabilities for the latest
    /// generation. Values contain only an optional public Board entry id.
    pub(crate) session_state_path: PathBuf,
    pub(crate) log_dir: PathBuf,
    pub(crate) project_log_router: Option<gwt_core::logging::ProjectLogRouter>,
    pub(crate) project_log_scopes: HashMap<String, gwt_core::logging::ProjectLogScope>,
    pub(crate) proxy: AppEventProxy,
    pub(crate) blocking_tasks: BlockingTaskSpawner,
    pub(crate) hook_doctor_in_flight: Arc<Mutex<HashSet<PathBuf>>>,
    /// Issue #7869 AC-2: hydration reads in flight, keyed by request.
    pub(crate) coalesced_reads: read_coalescing::CoalescedReads,
    pub(crate) agent_maintenance: agent_maintenance::AgentMaintenanceState,
    pub(crate) sessions_dir: PathBuf,
    pub(crate) launch_wizard_cache: LaunchWizardMemoryCache,
    pub(crate) pending_workspace_resume_contexts: HashMap<String, WorkspaceResumeContext>,
    pub(crate) pending_launch_feedback_contexts: HashMap<String, LaunchFeedbackContext>,
    pub(crate) pending_launch_delivery_acks:
        HashMap<String, scheduler_delivery_ack::PendingLaunchDeliveryAck>,
    pub(crate) pending_launch_completions: HashMap<String, launch::PendingLaunchCompletion>,
    /// SPEC #3200 FR-052: daemon launch requests are at-least-once deliveries.
    /// Remember materialization and terminal ACK state by delivery id so a
    /// replay never creates a second agent window and can re-ACK after a
    /// transient daemon disconnect.
    pub(crate) scheduler_launch_deliveries: HashMap<String, SchedulerLaunchDeliveryState>,
    /// Last consecutive launch failure per project, independent of delivery identity.
    pub(crate) scheduler_launch_failure_causes: HashMap<PathBuf, String>,
    pub(crate) scheduler_launch_preparations: HashSet<wizard::SchedulerLaunchPreparationKey>,
    pub(crate) scheduler_launch_attempts: HashMap<wizard::SchedulerLaunchPreparationKey, u8>,
    pub(crate) scheduler_stale_retry_at:
        HashMap<(gwt_core::repo_hash::ProjectKey, u64), std::time::Instant>,
    pub(crate) scheduler_cleanup_retries: HashMap<String, SchedulerCleanupRetry>,
    pub(crate) scheduler_launch_queue: Vec<wizard::PendingSchedulerLaunch>,
    pub(crate) scheduler_materializer_id: String,
    /// Issue #3878: budget for one local fallback commit of Issues
    /// prefs. Injected at construction so a test runtime owns its budget
    /// instead of inheriting the GUI-thread one through process state.
    pub(crate) scheduler_fallback_commit_timeout: std::time::Duration,
    pub(crate) scheduler_profile_saves:
        HashMap<gwt_core::repo_hash::ProjectKey, SchedulerProfileSaveLane>,
    /// Keep Max active saves and queue operations owned across project close and reopen.
    pub(crate) scheduler_control_lanes:
        HashMap<gwt_core::repo_hash::ProjectKey, SchedulerControlLane>,
    pub(crate) runtime_hook_agent_failures_in_flight:
        HashMap<String, RuntimeHookAgentFailureIdentity>,
    /// Issue #3676 AC-2: credential preflight consulted before any Issue
    /// Monitor launch spawns a terminal. Injected at construction so tests
    /// control ambient credential facts without mutating process state; only
    /// a definitive `Unauthenticated` verdict refuses a launch.
    pub(crate) scheduler_provider_auth_probe: fn(&str) -> gwt::scheduler::ProviderAuthState,
    /// Issue #3633: the runtime daemons this GUI started. Nothing in
    /// production used to start one, so the daemon-only control lane
    /// (`scan_now`, `daemon.subscribe`) was permanently unavailable. The
    /// supervisor is driven from the scheduled tick, which makes the restart
    /// of a crashed daemon fall out of the same idempotent call.
    pub(crate) daemon_supervisor: Arc<gwt::daemon_supervisor::DaemonSupervisor>,
    /// Prepared producing continuations keyed by their pending/active window.
    /// The entry remains until an authenticated SessionStart finalizes the
    /// generation + Work transaction and promotes the same bearer.
    pub(crate) pending_continue_work: HashMap<String, PendingContinueWork>,
    /// Fresh linked-owner launches prepared from legacy Blocked authority.
    /// Like Continue work, these remain non-producing until SessionStart
    /// proves the exact candidate binding and the successor CAS commits.
    pub(crate) pending_fresh_execution_launches: HashMap<String, PendingFreshExecutionLaunch>,
    /// Process-local fast replay for a lost client response. Durable
    /// reconciliation still uses the owner ledger + Work commit receipt.
    /// Additional WebSocket clients waiting on an in-flight operation after
    /// reconnect/retry. The original requester remains on PendingContinueWork.
    /// SPEC-2359 W-17 (FR-398, Issue #3034): launches whose window is
    /// registered but whose agent session is not live yet, keyed by
    /// (tab, branch, working dir). A re-click in this window focuses the
    /// pending window instead of spawning a duplicate. Entries clear on
    /// launch completion/failure or after a TTL.
    pub(crate) inflight_launches: HashMap<String, (String, std::time::Instant)>,
    /// The start screen that waits for each permission check, by the marker
    /// of that check in `inflight_launches`.
    pub(crate) permission_check_wizards: HashMap<String, String>,
    /// How far each queued launch has come, kept until its agent runs.
    pub(crate) window_launches: HashMap<String, gwt::launch_stage::WindowLaunchView>,
    /// Agents gwt did not bring back, by Session, until they are started again.
    pub(crate) not_resumed: HashMap<String, gwt::session_history::SessionNotResumedView>,
    /// Initial launch threads owned by the current window generation. A normal
    /// return leaves `None` until its queued completion reaches the GUI.
    pub(crate) initial_launch_workers: HashMap<String, Option<std::thread::JoinHandle<()>>>,
    /// Issue #4145 AC-1: the navigation request id and start instant of the
    /// project open in flight. Opening spans a synchronous reserve, a
    /// blocking-pool prepare and an event-loop commit, and
    /// `ProjectNavigationRequest` is cloned into the worker and compared for
    /// identity, so the instant is parked here instead.
    pub(crate) project_open_started: Option<(u64, std::time::Instant)>,
    /// SPEC-3431 FR-002: tabs whose PM ensure was queued at bootstrap and
    /// runs once the frontend reports its initial surfaces ready (same deferral rule as
    /// startup auto-resume — agent panes never spawn before the frontend is
    /// ready).
    pub(crate) pending_startup_pm_tabs: Vec<String>,
    /// Issue #7664: tabs whose PM launch was refused for a transient machine
    /// capacity reason. The scheduled tick re-runs their automatic ensure.
    pub(crate) pending_pm_launch_retry_tabs: Vec<String>,
    /// Projects whose PM did not start because its tool is not installed.
    pub(crate) pm_tabs_without_a_tool: Vec<String>,
    /// Projects whose PM waits for the person's answer to Claude Code's notice.
    pub(crate) pms_without_an_answer: pm::PmsWithoutAnAnswer,
    /// Issue #7702: FrontendReady owner snapshots that did not fit in this
    /// event-loop slice. A fresh budget emits them on `GuiSliceContinue`.
    pub(crate) pending_frontend_ready_snapshots: Vec<gui_slice::PendingFrontendSnapshots>,
    /// Coalesces `UserEvent::GuiSliceContinue` so one slice queues at most one
    /// continuation and terminal input already queued can run between slices.
    pub(crate) gui_slice_continue_queued: bool,
    /// Issue #4378 / Issue #4804: hold deliveries until the generation reaper
    /// finishes and surface readiness registers the startup restore inventory.
    pub(crate) deferred_scheduler_launches: Option<Vec<DeferredSchedulerLaunch>>,
    pub(crate) startup_generation_reaper_pending: bool,
    /// Issue #4398 AC-3: each project's worktree listing from bootstrap, held
    /// until the startup index status probe takes the active project's one.
    pub(crate) startup_worktree_inventories:
        HashMap<PathBuf, std::sync::Arc<Vec<gwt::worktree_inventory::WorktreeEntry>>>,
    /// Issue #4038 (AC-4): tab ids whose project was open when the update
    /// apply began. Their sessions bypass the 24h startup auto-resume
    /// freshness gate on the launch that settles the resume marker.
    pub(crate) update_resume_tab_ids: HashSet<String>,
    /// Issue #3906 AC-2 / AC-7 / AC-8: the automatic apply's pure state
    /// (quiescence streak, long-drain notice cadence, cancel grace) for the
    /// active project's `Auto` update drain. Advanced by
    /// [`AppRuntime::update_drain_tick_events`].
    /// Issue #4038 (AC-4 / AC-5): project hashes whose `update_drain` hold
    /// (#4037) the settling bootstrap released. Issues hold itself
    /// lands with #4037; this is the seam it reads.
    pub(crate) update_drain_released_projects: Vec<String>,
    /// Issue #4038 (AC-4 / AC-5): `(level, message)` recorded into the
    /// notification center once the frontend surfaces are ready.
    pub(crate) pending_update_resume_notice: Option<(String, String)>,
    pub(crate) pending_auto_resume_sources: HashMap<String, String>,
    /// Startup restore decisions taken before frontend readiness. The drain
    /// picks them up and emits one summary once the asynchronous spawns have
    /// settled (Issue #4305 AC-5).
    pub(crate) pending_startup_restore_log: Option<startup::RestoreAdmissionLog>,
    pub(crate) pending_restore_summaries: Vec<startup::PendingRestoreSummary>,
    /// Issue #4143 (AC-3): windows spawned by an *automatic* restore (startup
    /// auto-resume / Open Project) whose launch has not reached PTY start yet,
    /// mapped to the restored Session id. Nobody is watching such a window, so
    /// a pre-PTY failure would leave an empty `Launch failed before PTY
    /// started.` pane that the next generation restores again, and the
    /// failures pile up across generations. A restart the operator asked for
    /// is deliberately absent: that pane is the diagnostic they are waiting
    /// for. Consumed by the authenticated owner launch completion and dropped once
    /// the PTY is live or the window closes.
    pub(crate) restore_launch_windows: HashMap<String, Option<String>>,
    /// Words for the resume that this very call queues; empty between calls.
    pub(crate) launch_first_message: std::cell::RefCell<Option<String>>,
    pub(crate) pending_startup_auto_resume_sessions: Vec<PendingStartupAutoResumeSession>,
    /// Issue #5379: a blocking worker holds the queued startup restores while
    /// it evaluates their Project admission off the GUI thread.
    pub(crate) startup_admission_session_ids: HashSet<String>,
    pub(crate) startup_auto_resume_ready_pending: bool,
    pub(crate) home_start: home_start::HomeStart,
    /// The startup restore drain phase, closed by the drain's tail.
    pub(crate) startup_restore_drain_phase: Option<gwt::perf::startup::PhaseTimer>,
    pub(crate) active_agent_sessions: HashMap<String, ActiveAgentSession>,
    pub(crate) pool_account_logins:
        HashMap<String, execution_environments::PoolAccountLoginTerminal>,
    pub(crate) phone_pages: execution_environments::PhonePages,
    /// Issue #7742: decision answers whose pane write this process confirmed,
    /// so a tick racing the durable receipt never submits one twice.
    pub(crate) decision_answers_sent: HashSet<String>,
    /// Decision answers handed to a pane owner and not acknowledged yet.
    pub(crate) decision_answers_in_flight: HashMap<u64, pm_chat::DecisionAnswerInFlight>,
    /// Since when an answer waits for an agent that is still starting.
    pub(crate) decision_answers_held: HashMap<String, ((String, u64), std::time::Instant)>,
    pub(crate) decision_answer_sequence: u64,
    pub(crate) waiting_decisions: waiting_decisions::WaitingDecisionsState,
    /// The overall PM and what waits for any PM (#8152).
    pub(crate) overall_pm: overall_pm::OverallPmRuntime,
    /// Issue #3927 (SPEC #3340 FR-045): grace candidates for runtime-owned
    /// terminal close, keyed by combined window id. Process-local only.
    /// Issue #4084: agent windows launched as independent review dispatches
    /// (Issue #4041), so an idle one with a published verdict can be told from
    /// an idle implementation window. Process-local: a window whose runtime
    /// restarted classifies as unknown and is never released automatically.
    pub(crate) scheduler_review_dispatch_windows: HashSet<String>,
    pub(crate) terminal_close_candidates:
        HashMap<String, terminal_convergence::TerminalCloseCandidate>,
    /// The launch (Session and lifecycle generation) each window had while its
    /// Issue was not stopped.
    pub(crate) windows_seen_before_a_stop: HashMap<String, (String, Option<u64>)>,
    /// One background terminal-convergence scan at a time.
    pub(crate) terminal_convergence_scan_in_flight: bool,
    /// When a scan last looked for seats without work.
    pub(crate) idle_seats_checked_at: Option<Instant>,
    pub(crate) update_drain_scan_in_flight: bool,
    pub(crate) quiet_executions: gwt::update_drain::QuietExecutions,
    pub(crate) update_hours: gwt::update_settings::UpdateHoursGate,
    pub(crate) automatic_update_watch: gwt::update_settings::AutomaticUpdateWatch,
    pub(crate) project_marks: std::cell::OnceCell<side_list::ProjectMarks>,
    pub(crate) update_drain_host_blockers: Option<Vec<gwt::update_drain::UpdateBlocker>>,
    /// The GitHub limit the pages were last told about.
    pub(crate) github_limit: std::cell::RefCell<Option<gwt_core::github_budget::GithubRefusal>>,
    /// What the pages were last told of the person's GitHub sign-in.
    pub(crate) github_sign_in: std::cell::RefCell<Option<gwt_core::github_sign_in::SignInProblem>>,
    /// The GitHub App that gets no token now, as the pages know it.
    pub(crate) github_app_stop: std::cell::RefCell<gwt::github_apps::StopWatch>,
    /// Grace applied to terminal close candidates; refreshed from Agent
    /// settings by every observer scan.
    pub(crate) terminal_close_grace: std::time::Duration,
    /// SPEC-3170 FR-075: normalized branches whose materialized worktree was
    /// dirty during the latest background merge scan. Projection rendering
    /// consumes this cache instead of probing every worktree on the event
    /// loop.
    pub(crate) work_dirty_branches: HashMap<PathBuf, HashSet<String>>,
    /// SPEC-3170 FR-076: normalized branches whose worktrees contain a live
    /// process cwd according to the latest background merge scan. Projection
    /// consumes only this cache and never enumerates OS processes.
    pub(crate) work_live_process_branches: HashMap<PathBuf, HashSet<String>>,
    /// Immutable merge verdicts shared by successive workers for each repo.
    pub(crate) work_merge_status_cache:
        std::cell::RefCell<HashMap<PathBuf, Arc<std::sync::Mutex<WorkMergeScanCache>>>>,
    pub(crate) work_merge_scan_queue: Arc<WorkMergeScanQueue>,
    /// Issue #3611: short branch names (`work/x`, `origin/work/x`) present in
    /// the latest background ref snapshot, per project. The projection resolves
    /// Session resumability from this set instead of spawning
    /// `git rev-parse --git-common-dir` + `git show-ref` per Session on the
    /// event loop. Absent until the first scan lands; see
    /// [`workspace_views::ResumeBranchIndex`] for the unscanned semantics.
    pub(crate) work_known_branch_refs: HashMap<PathBuf, HashSet<String>>,
    /// SPEC-2359 US-84: per-project cleanup-ready branches and their reason.
    /// This includes merged branches and branches with no effective tree diff
    /// from the canonical base. Runtime-only; never persisted.
    pub(crate) work_cleanup_ready_branches: HashMap<PathBuf, HashMap<String, String>>,
    /// SPEC-3075: per-project `branch short name -> tip commit subject`, resolved
    /// off the hot path by [`AppRuntime::spawn_work_tip_subjects_scan`] (one
    /// `for-each-ref` spawn). Fills the Workspace rail summary for historical
    /// Works that never recorded a `title-summary` purpose.
    pub(crate) work_tip_subjects: HashMap<PathBuf, HashMap<String, String>>,
    /// SPEC-3075: per-project `branch (PR head ref) -> PR title`, resolved off
    /// the hot path by [`AppRuntime::spawn_work_pr_titles_scan`] (one `gh pr
    /// list` call). The PR title is the human-written purpose, so it is the
    /// top-priority Workspace rail summary. Empty when offline / `gh` absent.
    pub(crate) work_pr_titles: HashMap<PathBuf, HashMap<String, String>>,
    /// SPEC-3075 FR-006: per-project `branch -> AI-polished summary`, generated
    /// off the hot path by [`AppRuntime::spawn_work_ai_summaries_scan`] only when
    /// AI is enabled (`summary_enabled` + valid endpoint/model). The AI cleans
    /// merge/release commit noise into a human purpose; it fills the gap above
    /// the raw commit subject but below PR title / agent title-summary. Empty
    /// when AI is disabled — the non-AI chain then stands unchanged.
    pub(crate) work_ai_summaries: HashMap<PathBuf, HashMap<String, String>>,
    /// Incremental loader for the machine-local session ledger; keeps
    /// projection rebuilds from re-parsing thousands of unchanged TOMLs
    /// (window-close latency fix, 2026-06-11). Issue #4406: shared rather than
    /// `RefCell`, because the projection build now runs off the event loop.
    pub(crate) session_ledger_cache: Arc<Mutex<crate::session_ledger_cache::SessionLedgerCache>>,
    pub(crate) roster_ledger_reads: Arc<workspace_views::RosterLedgerReads>,
    /// Issue #3777: project-scoped latest-wins Work projection preparation.
    /// All disk-backed projection work is owned by its single background worker.
    pub(crate) active_work_projection_refresh:
        std::cell::RefCell<ActiveWorkProjectionRefreshBroker>,
    pub(crate) active_work_session_ledger_cache:
        Arc<Mutex<crate::session_ledger_cache::SessionLedgerCache>>,
    /// SPEC-2359 W-16 (FR-387): last work-events ingest per project — the
    /// 30s throttle for tab-change / post-launch triggers.
    pub(crate) last_work_events_ingest: std::cell::RefCell<HashMap<PathBuf, std::time::Instant>>,
    pub(crate) work_events_ingest_queue: Arc<crate::work_events_ingest::WorkEventsIngestQueue>,
    /// Projects whose ingest came too soon after the last one, and is owed.
    pub(crate) deferred_work_events_ingests: std::cell::RefCell<HashSet<PathBuf>>,
    /// Projects that were opened and whose AI summaries were not asked for yet.
    pub(crate) work_ai_summaries_due: std::cell::RefCell<HashSet<PathBuf>>,
    /// Issue #3604: last full PR-title enumeration per project. Kept separate
    /// from `last_work_events_ingest` because the local part of that ingest is
    /// cheap while this one costs a repository-wide `gh pr list`.
    pub(crate) last_work_pr_titles_scan: std::cell::RefCell<HashMap<PathBuf, std::time::Instant>>,
    /// SPEC-2359 W16-3 (FR-390): normalized branch names that currently have
    /// a LOCAL worktree, per project — refreshed by the worktree reconcile.
    /// The view marks `remote_only` by cache lookup alone (no git spawn on
    /// the projection build path).
    pub(crate) local_worktree_branches:
        std::cell::RefCell<HashMap<PathBuf, std::collections::HashSet<String>>>,
    pub(crate) window_pty_statuses: HashMap<String, WindowProcessStatus>,
    /// Issue #3475: PTY output bytes seen per window, counted monotonically
    /// for as long as the window keeps its runtime state tracking. The
    /// authenticated SessionStart readiness deadline compares it against the
    /// count captured when the deadline was armed, so it only ever needs the
    /// delta — an in-place agent restart reusing the same window is fine.
    /// Runtime-only; never persisted.
    pub(crate) window_output_bytes: HashMap<String, u64>,
    pub(crate) pending_runtime_outputs: HashMap<String, runtime_events::PendingRuntimeOutput>,
    /// Latest parsed preview received from another runtime owner; never persisted.
    pub(crate) remote_terminal_previews: HashMap<String, String>,
    /// Issue #4608: when each pane last wrote to its terminal. The Monitor's
    /// hook-independent liveness signal (see
    /// `SchedulerWindowObservation::last_output_at`). Runtime-only.
    pub(crate) window_last_output_at: HashMap<String, gwt_core::timestamp::UtcTimestamp>,
    pub(crate) window_hook_states: HashMap<String, WindowProcessStatus>,
    /// Live Agent panes whose rendered provider UI is blocked on a human tool
    /// approval. Runtime-only and never persisted. A remote daemon overlay has
    /// no fingerprint; a locally classified prompt records only its u64
    /// identity, never screen text.
    pub(crate) window_approval_waiting: HashMap<String, ApprovalPromptLatch>,
    pub(crate) approval_settle_epoch: u64,
    pub(crate) recoverable_agent_error_windows: HashSet<String>,
    /// Issue #3616: agent windows whose provider ran out of quota, with the
    /// typed failure that was classified from the provider's own notice.
    ///
    /// Runtime-only. Holding the classified value rather than re-deriving it
    /// from the window detail keeps the decision made once, at the one moment
    /// the provider's wording is on screen.
    pub(crate) provider_quota_holds: HashMap<String, gwt::SchedulerFailure>,
    /// Issue #3616: quota notices seen on a *live* pane's screen, not yet
    /// confirmed as a block.
    ///
    /// Claude does not exit when its quota runs out — the pane stays alive
    /// showing the notice and stops responding — so the exit path cannot see
    /// that shape at all. A candidate is only promoted once it has survived
    /// [`PROVIDER_QUOTA_SETTLE_SECS`] with no agent activity, or once the usage
    /// poller independently reports the same account exhausted. That gate is
    /// what keeps an agent whose own output *contains* the sentence from being
    /// released out from under itself.
    pub(crate) provider_quota_candidates: HashMap<String, ProviderQuotaCandidate>,
    pub(crate) released_provider_quota_notices:
        HashMap<String, gwt_core::usage::ProviderLimitNotice>,
    /// Issue #4584: panes whose turn ended on a provider API error, keyed by
    /// combined window id.
    ///
    /// No candidate stage and no settle window, unlike the quota maps above.
    /// A quota hold releases the Monitor's launch slot, so it has to be sure
    /// before it acts; this only changes what the pane reports. The detector
    /// re-runs on every output chunk, so a pane that is still working clears
    /// its own entry on the next write, and an entry can only survive while
    /// output has genuinely stopped — which is exactly the state being
    /// reported.
    pub(crate) provider_api_error_holds: HashMap<String, gwt_core::usage::ProviderApiError>,
    /// Why the turn of an agent ended before its end, as its owner says.
    pub(crate) window_early_stops: HashMap<String, String>,
    /// Issue #3616: the newest account-level usage snapshot, used only to
    /// corroborate a screen notice. Never a trigger on its own: the poller is
    /// silent while no client is connected and Claude's account read is opt-in.
    pub(crate) provider_usage_accounts: Vec<gwt_core::usage::ProviderUsage>,
    /// SPEC-3431 FR-068: when each agent window last showed activity, so the
    /// heartbeat published to Issues can be throttled instead of
    /// firing a daemon control on every hook. Keyed by combined window id.
    pub(crate) last_agent_activity: HashMap<String, gwt_core::timestamp::UtcTimestamp>,
    /// Issue #4608: when each window's heartbeat was last let through the
    /// throttle. Kept apart from `last_agent_activity`, which every arrival
    /// refreshes: throttling on that starved a steadily working agent.
    pub(crate) last_scheduler_heartbeat: HashMap<String, gwt_core::timestamp::UtcTimestamp>,
    pub(crate) agent_capability_issuer: Option<AgentCapabilityIssuer>,
    /// Issue-time opaque agent capability keyed by combined window id.
    ///
    /// Kept separately from [`ActiveAgentSession`] so stop/failure cleanup
    /// never needs to reconstruct authority from a mutable filesystem path.
    pub(crate) agent_capability_tokens: HashMap<String, String>,
    /// Accepted correlated self-closes waiting for the origin WebSocket task
    /// to finish its bounded direct ACK attempt. Entries are keyed by an
    /// unguessable process-local ticket, never by wire correlation data.
    pub(crate) issue_link_cache_dir: PathBuf,
    /// SPEC #3170 FR-102: latest related-work snapshot per project root,
    /// captured by full load/search/refresh augmentation and reused verbatim
    /// by the detail-only selection path.
    pub(crate) knowledge_related_snapshot: knowledge::KnowledgeRelatedSnapshot,
    /// SPEC #3214 Phase 15: latest complete Issues projection per
    /// project root, joined into cache-backed Knowledge rows by issue number.
    pub(crate) knowledge_monitor_snapshot: knowledge::KnowledgeMonitorSnapshot,
    pub(crate) issue_client_factory: RuntimeIssueClientFactory,
    /// Cached update state so late-connecting WebView clients get the toast.
    pub(crate) pending_update: Option<gwt_core::update::UpdateState>,
    pub(crate) update_check_in_flight: bool,
    /// Initiator of the shared download, or None when its worker is idle.
    pub(crate) update_download_in_flight: Option<ClientId>,
    pub(crate) update_download_cancel: Option<tokio::sync::watch::Sender<bool>>,
    pub(crate) update_download_retry: Option<(gwt_core::update::UpdateState, ClientId)>,
    /// Failed automatic download waiting for its next attempt.
    pub(crate) automatic_update_retry: Option<crate::update_front_door::AutomaticDownloadRetry>,
    pub(crate) pending_update_version_resolutions: HashMap<(ClientId, String), Arc<()>>,
    pub(crate) last_download_manifest: Option<gwt_core::update::PendingUpdateManifest>,
    /// Newest discovery to retry if the active download fails.
    pub(crate) deferred_update_discovery: Option<gwt_core::update::UpdateState>,
    /// Browser-uploaded attachment temp files waiting to be staged under the
    /// active worktree.
    pub(crate) attachment_uploads: AttachmentUploadStore,
    /// Async writer that flushes session/workspace snapshots off the event
    /// loop thread (Issue #2694 Phase B).
    pub(crate) persist_dispatcher: Arc<persist_dispatcher::PersistDispatcher>,
    /// SPEC-2009 amendment: per-window selected worktree root for File Tree
    /// windows. Reset every time the user reopens the picker, so this is a
    /// transient in-memory map and is not persisted with the session state.
    /// SPEC-2785 FR-E: embedded server URL captured after the axum bind so
    /// `open_server_url_events` can reject requests whose origin differs from
    /// the bound URL. `None` before the server is started (e.g. during early
    /// AppRuntime construction or unit tests that never call
    /// `set_server_url`).
    pub(crate) server_url: Option<String>,
    /// SPEC-2970: notifies the background usage poller to refresh immediately
    /// (e.g. after the Claude opt-in toggle changes). `None` in unit tests and
    /// before `set_usage_refresh` is called during startup wiring.
    pub(crate) usage_refresh: Option<std::sync::Arc<crate::usage_poller::UsageRefresh>>,
    /// SPEC-3064 FR-002: monotonic sequence feeding image paste / attachment
    /// unique tokens (formerly the `IMAGE_PASTE_SEQUENCE` module static in
    /// `attachments.rs`). Per-runtime-instance; `AppRuntime` is constructed
    /// once per process in production, so observable behavior is unchanged.
    pub(crate) image_paste_sequence: std::sync::atomic::AtomicU64,
    /// SPEC-3064 FR-002: per-spawn correlation id source for the SPEC-2809
    /// launch stage banners (formerly the `AGENT_LAUNCH_STAGE_COUNTER`
    /// module static).
    /// Latest asynchronous backend connection probe per `(client, agent)`.
    /// Completion events are accepted only when their generation still
    /// matches this map, preventing a slower older request from rolling back
    /// the Settings UI after a newer request has completed.
    pub(crate) agent_backend_probe_generation: u64,
    /// Projects whose layout is being changed right now, and how far it got.
    pub(crate) migrations_running: HashMap<PathBuf, (gwt_core::migration::MigrationPhase, u8)>,
    pub(crate) agent_backend_latest_probe_generations:
        HashMap<(ClientId, gwt_agent::BuiltinAgentId), u64>,
}

impl ProjectTabRuntime {
    pub(crate) fn from_persisted(
        tab: gwt::PersistedSessionTabState,
        workspace: gwt::PersistedWindowRegistry,
    ) -> Self {
        let migration_pending = tab.kind == gwt::ProjectKind::Git
            && !gwt::overall_pm::is_home(&tab.project_root)
            && (tab.migration_pending && tab.project_root.join(".git").is_dir()
                || !matches!(
                    gwt_core::migration::journal::leftover(&tab.project_root),
                    gwt_core::migration::Leftover::None
                ));
        Self {
            id: tab.id,
            title: tab.title,
            project_root: tab.project_root,
            kind: tab.kind,
            workspace: WindowRegistry::from_persisted(workspace),
            // A change that was put off, or that gwt did not live to finish,
            // is still asked for (SPEC-1934 FR-057, FR-065).
            migration_pending,
            main_worktree_root_cache: std::sync::Arc::new(std::sync::OnceLock::new()),
        }
    }
}

/// GUI-local controls project cached state; background workers own scans.
/// Tests retain the legacy full pass to exercise scan/commit reconciliation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SchedulerScanPolicy {
    #[cfg(test)]
    Scan,
    CacheOnly,
}

use gwt::project_runtime::installation::local_scheduler_fallback_projection_timeout;

/// Wall-clock budget for one GUI-thread local fallback commit of the Issue
/// Monitor prefs: lock wait, authority fence check, read, mutate and the
/// durable (fsync + rename) write. The daemon is the primary control
/// transport; this bounds how long the GUI thread blocks when that transport
/// is unavailable and the prefs lock is held elsewhere. Expiry surfaces as
/// `Rejected`, which delivery claim/mark callers treat as "not the owner".
pub(crate) const SCHEDULER_FALLBACK_COMMIT_TIMEOUT: std::time::Duration =
    std::time::Duration::from_millis(250);

/// Issue #3878: the fallback commit budget a test runtime owns explicitly.
/// A durable delivery spends several commits, each with two fsyncs, inside
/// [`SCHEDULER_FALLBACK_COMMIT_TIMEOUT`]; under CI parallel load that
/// budget expires and the delivery silently stays unmaterialized. Tests that
/// assert the production budget itself set
/// [`SCHEDULER_FALLBACK_COMMIT_TIMEOUT`] on their runtime instead.
#[cfg(test)]
pub(crate) const TEST_SCHEDULER_FALLBACK_COMMIT_TIMEOUT: std::time::Duration =
    std::time::Duration::from_secs(10);

#[cfg(test)]
thread_local! {
    /// Per-test budget for the GUI-local prefs helpers (Issue #4045).
    ///
    /// The same shape as the daemon's Issue #4033 seam: thread-local rather
    /// than an environment variable, because sibling tests hold the prefs
    /// lock and depend on the *default* budget expiring quickly without
    /// taking the process-wide env lock. One test per thread keeps the
    /// override exact.
    static LOCAL_SCHEDULER_PREFS_TIMEOUT_OVERRIDE: std::cell::Cell<Option<std::time::Duration>> =
        const { std::cell::Cell::new(None) };
}

/// Pin the GUI-local prefs helper budget for the current test thread until
/// dropped.
#[cfg(test)]
pub(crate) struct ScopedLocalSchedulerPrefsTimeout {
    previous: Option<std::time::Duration>,
}

#[cfg(test)]
impl ScopedLocalSchedulerPrefsTimeout {
    pub(crate) fn set(timeout: std::time::Duration) -> Self {
        Self {
            previous: LOCAL_SCHEDULER_PREFS_TIMEOUT_OVERRIDE
                .with(|current| current.replace(Some(timeout))),
        }
    }
}

#[cfg(test)]
impl Drop for ScopedLocalSchedulerPrefsTimeout {
    fn drop(&mut self) {
        LOCAL_SCHEDULER_PREFS_TIMEOUT_OVERRIDE.with(|current| current.set(self.previous));
    }
}

/// Store one background Work scan value for `root`; true when the value it
/// replaced was equal, i.e. the scan found nothing new.
fn store_work_scan_value<V: PartialEq>(
    values: &mut HashMap<PathBuf, V>,
    root: &Path,
    value: V,
) -> bool {
    let previous = values.insert(root.to_path_buf(), value);
    previous.as_ref() == values.get(root)
}

/// Issue #8121: count the applied scan results that carried no change and the
/// ones that spared an Active Work rebuild.
fn note_work_scan_result(scan: &'static str, unchanged: bool, rebuild_requested: bool) {
    tracing::info!(
        scan,
        unchanged,
        rebuild_requested,
        "work scan result applied"
    );
}

/// The single seam for the budget of the GUI-local prefs helpers below
/// (initial load, observer rebase, and the fenced fallback commit).
///
/// Issue #4045: these helpers used to hard-code 250 ms each, so a test that
/// asserted on a transaction's outcome was asserting on how fast the runner's
/// fsync happened to be that minute. A saturated Windows runner expired the
/// durable rename and the helper silently kept an in-memory proposal that
/// disk never saw. Production keeps the fallback commit budget; tests pin
/// it through `ScopedLocalSchedulerPrefsTimeout`.
fn local_scheduler_prefs_timeout() -> std::time::Duration {
    #[cfg(test)]
    if let Some(timeout) = LOCAL_SCHEDULER_PREFS_TIMEOUT_OVERRIDE.with(std::cell::Cell::get) {
        return timeout;
    }
    SCHEDULER_FALLBACK_COMMIT_TIMEOUT
}

#[cfg(test)]
thread_local! {
    static LOCAL_SCHEDULER_REMOTE_SCANS: std::cell::Cell<usize> = const {
        std::cell::Cell::new(0)
    };
}

#[cfg(test)]
type ScheduledScanCommitTestHook = Box<dyn FnOnce() + Send + 'static>;

#[cfg(test)]
fn scheduled_scan_commit_test_hook() -> &'static Mutex<Option<ScheduledScanCommitTestHook>> {
    static HOOK: std::sync::OnceLock<Mutex<Option<ScheduledScanCommitTestHook>>> =
        std::sync::OnceLock::new();
    HOOK.get_or_init(|| Mutex::new(None))
}

#[cfg(test)]
fn set_scheduled_scan_after_lease_before_commit_test_hook(hook: impl FnOnce() + Send + 'static) {
    let mut slot = scheduled_scan_commit_test_hook()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    assert!(slot.replace(Box::new(hook)).is_none());
}

#[cfg(test)]
fn run_scheduled_scan_after_lease_before_commit_test_hook() {
    let hook = scheduled_scan_commit_test_hook()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    if let Some(hook) = hook {
        hook();
    }
}

#[cfg(test)]
type LocalCompletionProbeTestHook = Box<
    dyn FnMut(u64) -> Result<bool, gwt::scheduler_worker::SchedulerCompletionProbeFailure> + Send,
>;

#[cfg(test)]
fn local_completion_probe_test_hook() -> &'static Mutex<Option<LocalCompletionProbeTestHook>> {
    static HOOK: std::sync::OnceLock<Mutex<Option<LocalCompletionProbeTestHook>>> =
        std::sync::OnceLock::new();
    HOOK.get_or_init(|| Mutex::new(None))
}

/// Clears the completion-probe hook when the installing test finishes.
#[cfg(test)]
struct LocalCompletionProbeTestHookGuard;

#[cfg(test)]
impl Drop for LocalCompletionProbeTestHookGuard {
    fn drop(&mut self) {
        local_completion_probe_test_hook()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
    }
}

/// Issue #3528: replace the merged-PR completion probe of the GUI-local scan
/// drivers for one test. The seam sits exactly where the production probe
/// spawns `gh`, so the frontier walk, the deadline classification, and the
/// commit contract around it run unchanged.
#[cfg(test)]
fn set_local_completion_probe_test_hook(
    hook: impl FnMut(u64) -> Result<bool, gwt::scheduler_worker::SchedulerCompletionProbeFailure>
        + Send
        + 'static,
) -> LocalCompletionProbeTestHookGuard {
    let mut slot = local_completion_probe_test_hook()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    assert!(slot.replace(Box::new(hook)).is_none());
    LocalCompletionProbeTestHookGuard
}

#[cfg(test)]
fn reset_local_scheduler_fallback_commit_count() {
    gwt::project_runtime::installation::reset_local_scheduler_fallback_commit_count();
}

#[cfg(test)]
fn local_scheduler_fallback_commit_count() -> usize {
    gwt::project_runtime::installation::local_scheduler_fallback_commit_count()
}

#[cfg(test)]
fn reset_local_scheduler_remote_scan_count() {
    LOCAL_SCHEDULER_REMOTE_SCANS.set(0);
}

#[cfg(test)]
fn local_scheduler_remote_scan_count() -> usize {
    LOCAL_SCHEDULER_REMOTE_SCANS.get()
}

fn load_mutate_and_persist_scheduler_state<T: Default>(
    prefs_path: &Path,
    mutation: impl FnOnce(&mut gwt::SchedulerState) -> T,
) -> (gwt::SchedulerState, T) {
    let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
        std::time::Instant::now() + local_scheduler_prefs_timeout(),
    );
    let mut mutation = Some(mutation);
    let mut monitor = None;
    let mut result = None;
    let recovery_baseline = gwt::SchedulerPrefs::recovery_default();
    let transaction =
        gwt::mutate_scheduler_prefs_recovering(prefs_path, &recovery_baseline, |prefs| {
            let mut latest =
                gwt::SchedulerState::with_prefs(gwt::SchedulerConfig::default(), prefs.clone());
            let apply = mutation.take().expect("Issues prefs mutation runs once");
            result = Some(apply(&mut latest));
            *prefs = latest.prefs();
            monitor = Some(latest);
        });
    if let Err(error) = transaction {
        tracing::warn!(
            error = %error,
            "Issues GUI prefs transaction failed"
        );
        // Issue #4045: the closure may already have run when the durable
        // write expired the budget. Nothing reached disk, so drop the
        // snapshot together with its result instead of rendering it as won.
        monitor = None;
        result = None;
    }
    let monitor = monitor.unwrap_or_else(|| {
        let prefs = gwt::load_scheduler_prefs(prefs_path)
            .unwrap_or_else(|_| gwt::SchedulerPrefs::recovery_default());
        gwt::SchedulerState::with_prefs(gwt::SchedulerConfig::default(), prefs)
    });
    // A timed-out/failed transaction did not commit authority. Never render a
    // volatile mutation as if it had won: callers receive canonical disk state
    // and a neutral result while the original closure is dropped unapplied.
    (monitor, result.unwrap_or_default())
}

/// Prepare a GUI proposal without the writer lock, then commit only if its
/// complete source snapshot is still current, under the GUI-local budget.
///
/// Issue #4045: a failed commit — whether the budget expired while waiting
/// for the lock or during the durable rename — restores `monitor` from
/// canonical disk state and returns the error. The caller never keeps a
/// mutation disk never saw.
fn rebase_mutate_and_persist_scheduler_state<T>(
    prefs_path: &Path,
    monitor: &mut gwt::SchedulerState,
    mutation: impl FnOnce(&mut gwt::SchedulerState) -> T,
) -> std::io::Result<T> {
    let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
        std::time::Instant::now() + local_scheduler_prefs_timeout(),
    );
    let recovery_baseline = monitor.prefs();
    let transaction = (|| {
        let observed = match gwt::load_scheduler_prefs(prefs_path) {
            Ok(prefs) => prefs,
            Err(error) if error.kind() == std::io::ErrorKind::InvalidData => {
                gwt::mutate_scheduler_prefs_recovering(prefs_path, &recovery_baseline, |_| {})?.0
            }
            Err(error) => return Err(error),
        };
        monitor.rebase_gui_observer_prefs(&observed);
        // Scan callbacks read usage rollouts, Git and owner ledgers. They are
        // proposals: no writer lock may span those reads. Compare the complete
        // source snapshot at commit so a concurrent control is never lost.
        let result = mutation(monitor);
        monitor.synchronize_agent_roster_capacity(prefs_path)?;
        let proposed = monitor.prefs();
        gwt::try_mutate_scheduler_prefs(prefs_path, |disk| {
            if *disk != observed {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WouldBlock,
                    "Issues GUI proposal snapshot changed before commit",
                ));
            }
            *disk = proposed;
            Ok(result)
        })
    })();
    match transaction {
        Ok((_, result)) => Ok(result),
        Err(error) => {
            let prefs =
                gwt::load_scheduler_prefs(prefs_path).unwrap_or_else(|_| recovery_baseline.clone());
            let mut restored =
                gwt::SchedulerState::with_prefs(gwt::SchedulerConfig::default(), prefs);
            restored.inherit_source_repository(monitor);
            *monitor = restored;
            Err(error)
        }
    }
}

/// Commit one GUI-local fallback transition only while daemon authority is
/// still absent. On rejection the caller's in-memory view is restored from
/// canonical disk state so a volatile queue/effect is never rendered as won.
fn try_rebase_mutate_and_persist_scheduler_state_without_authority_fence<T>(
    prefs_path: &Path,
    monitor: &mut gwt::SchedulerState,
    mutation: impl FnOnce(&mut gwt::SchedulerState) -> T,
) -> std::io::Result<T> {
    let _deadline = gwt_core::operation_deadline::current().is_none().then(|| {
        gwt_core::operation_deadline::ScopedOperationDeadline::enter(
            std::time::Instant::now() + local_scheduler_prefs_timeout(),
        )
    });
    let recovery_baseline = monitor.prefs();
    let transaction = gwt::try_mutate_scheduler_prefs_without_authority_fence(prefs_path, |disk| {
        monitor.rebase_gui_observer_prefs(disk);
        let result = mutation(monitor);
        *disk = monitor.prefs();
        Ok(result)
    });
    match transaction {
        Ok((_prefs, result)) => Ok(result),
        Err(error) => {
            let prefs =
                gwt::load_scheduler_prefs(prefs_path).unwrap_or_else(|_| recovery_baseline.clone());
            let mut restored =
                gwt::SchedulerState::with_prefs(gwt::SchedulerConfig::default(), prefs);
            restored.inherit_source_repository(monitor);
            *monitor = restored;
            Err(error)
        }
    }
}

/// Only scan preparation may perform slow observations. Keep claim-attempt and
/// result transitions on the atomic helper above; a scan can retry its proposal.
fn prepare_and_persist_scheduler_scan_without_authority_fence<T>(
    prefs_path: &Path,
    monitor: &mut gwt::SchedulerState,
    mut mutation: impl FnMut(&mut gwt::SchedulerState) -> T,
) -> std::io::Result<T> {
    let _deadline = gwt_core::operation_deadline::current().is_none().then(|| {
        gwt_core::operation_deadline::ScopedOperationDeadline::enter(
            std::time::Instant::now() + local_scheduler_prefs_timeout(),
        )
    });
    let recovery_baseline = monitor.prefs();
    // Each attempt keeps the original canvas/read observations, never the
    // mutations of a rejected proposal or a prefs-only reconstruction.
    let preparation_baseline = monitor.clone();
    let mut attempts = 0;
    loop {
        attempts += 1;
        let transaction = (|| {
            // The commit repeats this authority check under the writer lock.
            // This first check avoids preparing work for an existing daemon.
            if !matches!(
                gwt::load_scheduler_authority_fence(prefs_path)?,
                gwt::SchedulerAuthorityFenceState::Missing
            ) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WouldBlock,
                    "Issues daemon authority fence appeared before local fallback commit",
                ));
            }
            let observed = gwt::load_scheduler_prefs(prefs_path)?;
            *monitor = preparation_baseline.clone();
            monitor.rebase_gui_observer_prefs(&observed);
            let result = mutation(monitor);
            monitor.reconcile_unowned_excluded_launches(observed.last_scan_at.as_deref());
            let proposed = monitor.prefs();
            // A long scan's budget does not grant a long writer-lock wait.
            let _commit_deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
                gwt_core::operation_deadline::now() + std::time::Duration::from_secs(1),
            );
            gwt::try_mutate_scheduler_prefs_without_authority_fence(prefs_path, |disk| {
                if *disk != observed {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::WouldBlock,
                        "Issues GUI proposal snapshot changed before commit",
                    ));
                }
                *disk = proposed;
                Ok(result)
            })
        })();
        match transaction {
            Ok((_prefs, result)) => return Ok(result),
            Err(error) => {
                let prefs = gwt::load_scheduler_prefs(prefs_path)
                    .unwrap_or_else(|_| recovery_baseline.clone());
                let mut restored =
                    gwt::SchedulerState::with_prefs(gwt::SchedulerConfig::default(), prefs);
                restored.inherit_source_repository(monitor);
                *monitor = restored;
                let retryable = matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                );
                if attempts >= 3
                    || !retryable
                    || !matches!(
                        gwt::load_scheduler_authority_fence(prefs_path),
                        Ok(gwt::SchedulerAuthorityFenceState::Missing)
                    )
                    || gwt_core::operation_deadline::ensure_remaining("Issues scan commit retry")
                        .is_err()
                {
                    return Err(error);
                }
            }
        }
    }
}

fn record_scheduler_scan_failures(
    monitor: &mut gwt::SchedulerState,
    now: &str,
    merge_reconciliation_error: Option<String>,
    launch_failures: Vec<(u64, String)>,
) {
    if let Some(error) = merge_reconciliation_error {
        tracing::warn!(error = %error, "Issues merge reconciliation failed");
        monitor.record_scan_error(now, error);
    }
    for (issue_number, message) in launch_failures {
        monitor.record_launch_failed(issue_number, message);
    }
}

#[cfg_attr(unix, allow(dead_code))]
fn prepare_local_scheduler_claim_proposals(
    monitor: &mut gwt::SchedulerState,
    loaded: &gwt::scheduler_worker::LoadedSchedulerCandidates,
    monitor_owner: &str,
    now: &str,
    observations: &std::collections::BTreeMap<u64, bool>,
) {
    if !loaded.authorizes_remote_effects()
        || !monitor.config.enabled
        || !monitor.has_launch_profile()
    {
        return;
    }
    let active_cap = monitor.effective_max_active_agents();
    if monitor.active_count() >= active_cap {
        return;
    }
    monitor.prepare_claim_effects_with_observations(monitor_owner, now, active_cap, observations);
}

enum LocalSchedulerEffectOutcome {
    Claim(
        gwt_github::client::OwnerMutationResult<gwt_github::issue_auto_claim::ClaimAcquireOutcome>,
    ),
    Renew(gwt_github::client::OwnerMutationResult<gwt_github::issue_auto_claim::ClaimRenewOutcome>),
    Revoked(
        gwt_github::client::OwnerMutationResult<gwt_github::issue_auto_claim::ClaimReleaseOutcome>,
    ),
    Release(
        gwt_github::client::OwnerMutationResult<gwt_github::issue_auto_claim::ClaimReleaseOutcome>,
    ),
}

fn begin_local_scheduler_effect_attempt(
    prefs_path: &Path,
    monitor: &mut gwt::SchedulerState,
    renewals_only: bool,
    project_root: Option<&Path>,
) -> std::io::Result<Option<gwt::PendingSchedulerEffect>> {
    let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds();
    let eligible = |effect: &gwt::PendingSchedulerEffect| match effect.payload {
        gwt::SchedulerEffectPayload::RenewClaim { .. } => true,
        gwt::SchedulerEffectPayload::AcquireClaim { .. } => {
            !renewals_only
                && (effect.state == gwt::SchedulerEffectState::Attempting
                    || match project_root {
                        Some(root) => {
                            gwt::project_execution_policy::monitor_claim_permitted(root, effect)
                        }
                        #[cfg(test)]
                        None => true, // Custom-executor units have no physical Project.
                        #[cfg(not(test))]
                        None => false,
                    })
        }
        gwt::SchedulerEffectPayload::ReleaseClaim { .. } => !renewals_only,
        _ => false,
    };
    try_rebase_mutate_and_persist_scheduler_state_without_authority_fence(
        prefs_path,
        monitor,
        |latest| {
            let effect = latest
                .pending_effects()
                .iter()
                .filter(|effect| eligible(effect) && latest.effect_attempt_is_ready(effect, &now))
                .min_by_key(|effect| {
                    let priority = match effect.payload {
                        gwt::SchedulerEffectPayload::ReleaseClaim { .. } => 0,
                        gwt::SchedulerEffectPayload::RenewClaim { .. } => 1,
                        _ => 2,
                    };
                    (
                        priority,
                        effect.state != gwt::SchedulerEffectState::Attempting,
                    )
                })
                .cloned()?;
            if effect.state == gwt::SchedulerEffectState::Attempting {
                return Some(effect);
            }
            let key = effect.attempt_key();
            if !latest.mark_pending_effect_attempting_at(&key, Some(&now)) {
                return None;
            }
            latest
                .pending_effects()
                .iter()
                .find(|pending| {
                    pending.state == gwt::SchedulerEffectState::Attempting
                        && pending.attempt_key() == key
                })
                .cloned()
        },
    )
}

fn commit_local_scheduler_effect_result(
    prefs_path: &Path,
    monitor: &mut gwt::SchedulerState,
    effect: gwt::PendingSchedulerEffect,
    outcome: LocalSchedulerEffectOutcome,
    now_text: &str,
) -> std::io::Result<u8> {
    use gwt_github::client::OwnerMutationError;
    use gwt_github::issue_auto_claim::ClaimAcquireOutcome;

    let remote_error = match &outcome {
        LocalSchedulerEffectOutcome::Claim(Err(error))
        | LocalSchedulerEffectOutcome::Renew(Err(error))
        | LocalSchedulerEffectOutcome::Revoked(Err(error))
        | LocalSchedulerEffectOutcome::Release(Err(error)) => Some(error.to_string()),
        _ => None,
    };
    if let Some(error) = &remote_error {
        tracing::warn!(%error, "local Issues claim mutation did not complete cleanly");
    }

    let record_refusal =
        |latest: &mut gwt::SchedulerState, what: &str, error: &OwnerMutationError| {
            if matches!(
                error,
                OwnerMutationError::PreSubmit(gwt_github::client::ApiError::Unauthorized)
            ) {
                latest.record_launch_auth_required(now_text);
            } else {
                latest.record_scan_error(now_text, format!("{what}: {error}"));
            }
        };

    let key = effect.attempt_key();
    try_rebase_mutate_and_persist_scheduler_state_without_authority_fence(
        prefs_path,
        monitor,
        |latest| {
            if !latest.pending_effects().iter().any(|pending| {
                pending.state == gwt::SchedulerEffectState::Attempting
                    && pending.attempt_key() == key
            }) {
                return 0_u8;
            }
            let authority_current = latest.effect_authority_epoch() == key.authority_epoch;
            let current = authority_current && latest.config.enabled;
            match &outcome {
                LocalSchedulerEffectOutcome::Claim(result) if current => {
                    latest.record_claim_acquisition_result(&effect.payload, result, now_text)
                }
                LocalSchedulerEffectOutcome::Renew(result) if current => {
                    latest.record_claim_renewal_result(&effect.payload, result, now_text)
                }
                LocalSchedulerEffectOutcome::Release(result) if authority_current => {
                    latest.record_claim_release_result(&effect.payload, result, now_text)
                }
                _ => {}
            }
            match (&effect.payload, outcome) {
                (
                    gwt::SchedulerEffectPayload::RenewClaim { .. },
                    LocalSchedulerEffectOutcome::Renew(result),
                ) => {
                    if !current || result.is_ok() {
                        latest.complete_pending_effect(&key);
                        1
                    } else if matches!(result, Err(OwnerMutationError::PreSubmit(_))) {
                        latest.retry_pending_effect(&key);
                        2
                    } else {
                        // Retain Attempting until fresh readback reconciles it.
                        0
                    }
                }
                (
                    gwt::SchedulerEffectPayload::AcquireClaim {
                        issue_number,
                        owner,
                        ..
                    },
                    LocalSchedulerEffectOutcome::Claim(Ok(ClaimAcquireOutcome::Acquired(claim))),
                ) => {
                    latest.complete_pending_effect(&key);
                    if current {
                        latest.apply_confirmed_claim(
                            *issue_number,
                            claim.claim_id,
                            owner,
                            &effect.effect_id,
                            now_text,
                        );
                    }
                    1
                }
                (
                    gwt::SchedulerEffectPayload::AcquireClaim { issue_number, .. },
                    LocalSchedulerEffectOutcome::Claim(Ok(ClaimAcquireOutcome::Blocked(winner)))
                    | LocalSchedulerEffectOutcome::Claim(Ok(ClaimAcquireOutcome::Lost {
                        winning_claim: winner,
                        ..
                    })),
                ) => {
                    latest.complete_pending_effect(&key);
                    if current {
                        if let Some(issue) = latest
                            .inbox_item(*issue_number)
                            .map(|item| item.issue.clone())
                        {
                            latest.record_blocked_by_claim(
                                issue,
                                winner.owner.clone(),
                                winner.expires_at.clone(),
                                Some(winner.claim_id.as_str()),
                            );
                        }
                    }
                    1
                }
                (
                    gwt::SchedulerEffectPayload::AcquireClaim { .. },
                    LocalSchedulerEffectOutcome::Revoked(Ok(_)),
                )
                | (
                    gwt::SchedulerEffectPayload::ReleaseClaim { .. },
                    LocalSchedulerEffectOutcome::Release(Ok(_)),
                ) => {
                    latest.complete_pending_effect(&key);
                    1
                }
                (
                    gwt::SchedulerEffectPayload::ReleaseClaim { .. },
                    LocalSchedulerEffectOutcome::Release(Err(
                        error @ OwnerMutationError::PreSubmit(_),
                    )),
                ) => {
                    record_refusal(latest, "Issues claim cleanup failed", &error);
                    latest.retry_pending_effect(&key);
                    2
                }
                (
                    gwt::SchedulerEffectPayload::AcquireClaim { .. },
                    LocalSchedulerEffectOutcome::Claim(Err(
                        error @ OwnerMutationError::PreSubmit(_),
                    )),
                ) if current => {
                    record_refusal(latest, "Issues claim acquisition failed", &error);
                    latest.retry_pending_effect(&key);
                    2
                }
                (
                    gwt::SchedulerEffectPayload::AcquireClaim { .. },
                    LocalSchedulerEffectOutcome::Claim(Err(
                        error @ OwnerMutationError::PreSubmit(_),
                    ))
                    | LocalSchedulerEffectOutcome::Revoked(Err(
                        error @ OwnerMutationError::PreSubmit(_),
                    )),
                ) => {
                    record_refusal(latest, "Issues revoked claim cleanup failed", &error);
                    latest.complete_pending_effect(&key);
                    1
                }
                (
                    _,
                    LocalSchedulerEffectOutcome::Claim(Err(
                        error @ OwnerMutationError::RemoteOutcomeUnknown(_),
                    ))
                    | LocalSchedulerEffectOutcome::Revoked(Err(
                        error @ OwnerMutationError::RemoteOutcomeUnknown(_),
                    ))
                    | LocalSchedulerEffectOutcome::Release(Err(
                        error @ OwnerMutationError::RemoteOutcomeUnknown(_),
                    )),
                ) => {
                    latest.record_scan_error(
                        now_text,
                        format!("Issues claim mutation outcome is unknown: {error}"),
                    );
                    0
                }
                _ => 0,
            }
        },
    )
}

#[cfg(test)]
mod claim_renewal_tests {
    use super::*;

    #[test]
    fn issue8115_local_claim_requires_an_autonomous_reservation_before_submission() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root);
        let _budget = ScopedLocalSchedulerPrefsTimeout::set(gwt_core::deadline_budget::HANG_GUARD);
        let path = gwt::scheduler_prefs_path_for_repo_path(root);
        let now = "2026-11-29T05:14:00Z";
        let mut monitor = test_monitor_with_prefs(
            Default::default(),
            gwt::SchedulerPrefs {
                enabled: true,
                ..Default::default()
            },
        );
        monitor.terminal_queue_push(&[42], "operator", now);
        monitor.record_candidate(tests::owner_monitor_issue(42));
        monitor
            .prepare_pending_effect(
                "claim:42",
                gwt::SchedulerEffectPayload::AcquireClaim {
                    issue_number: 42,
                    claim_id: "claim-42".into(),
                    owner: "host/session".into(),
                    heartbeat_at: now.into(),
                    expires_at: "2026-11-29T06:14:00Z".into(),
                    launched_work_id: None,
                    bundle: Vec::new(),
                },
            )
            .unwrap();
        let remote = Arc::new(gwt_github::FakeIssueClient::new());
        remote.seed(gwt_github::IssueSnapshot {
            author_login: None,
            number: gwt_github::IssueNumber(42),
            title: "fixture".into(),
            body: String::new(),
            labels: Vec::new(),
            state: gwt_github::IssueState::Open,
            updated_at: gwt_github::UpdatedAt::new(now),
            comments: Vec::new(),
        });
        let factory: RuntimeIssueClientFactory = Arc::new({
            let remote = remote.clone();
            move |_, _| Ok(remote.clone())
        });
        for enabled in [false, true] {
            monitor.set_autonomous_mode(enabled);
            gwt::save_scheduler_prefs(&path, &monitor.prefs()).unwrap();
            execute_local_scheduler_claim_effects(
                &path,
                root,
                "owner",
                "repo",
                &mut monitor,
                &factory,
                false,
            )
            .unwrap();
            assert_eq!(
                remote
                    .call_log()
                    .iter()
                    .any(|call| call.starts_with("create_comment:")),
                enabled
            );
        }
    }

    #[test]
    fn local_project_claim_admission_keeps_cold_proposals_prepared_and_attempts_read_only() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let _budget = ScopedLocalSchedulerPrefsTimeout::set(std::time::Duration::from_secs(10));
        let prefs_path = temp.path().join("issue-monitor.json");
        let grant = gwt::PendingSchedulerEffect::prepared(
            "claim:42",
            7,
            gwt::SchedulerEffectPayload::AcquireClaim {
                issue_number: 42,
                claim_id: "claim-42".into(),
                owner: "host/session".into(),
                heartbeat_at: "2026-11-05T00:00:00Z".into(),
                expires_at: "2026-11-05T00:30:00Z".into(),
                launched_work_id: None,
                bundle: Vec::new(),
            },
        );
        let mut prefs = gwt::SchedulerPrefs {
            enabled: true,
            effect_authority_epoch: 7,
            pending_effects: vec![grant],
            terminal_queues: std::collections::BTreeMap::from([(
                gwt::process::current_hostname(),
                gwt::scheduler::SchedulerTerminalQueue {
                    entries: vec![gwt::scheduler::SchedulerTerminalQueueEntry {
                        number: 42,
                        queued_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
            )]),
            ..Default::default()
        };
        let remote = Arc::new(gwt_github::FakeIssueClient::new());
        remote.seed(gwt_github::IssueSnapshot {
            author_login: None,
            number: gwt_github::IssueNumber(42),
            title: "fixture".into(),
            body: String::new(),
            labels: Vec::new(),
            state: gwt_github::IssueState::Open,
            updated_at: gwt_github::UpdatedAt::new("2026-11-05T00:00:00Z"),
            comments: Vec::new(),
        });
        let factory: RuntimeIssueClientFactory = Arc::new({
            let remote = remote.clone();
            move |_, _| Ok(remote.clone())
        });
        gwt::save_scheduler_prefs(&prefs_path, &prefs).unwrap();
        let mut monitor = test_monitor_with_prefs(Default::default(), prefs.clone());
        execute_local_scheduler_claim_effects(
            &prefs_path,
            temp.path(),
            "owner",
            "repo",
            &mut monitor,
            &factory,
            false,
        )
        .unwrap();
        assert!(remote.call_log().is_empty());
        assert_eq!(
            monitor.pending_effects()[0].state,
            gwt::SchedulerEffectState::Prepared
        );
        prefs.pending_effects[0].state = gwt::SchedulerEffectState::Attempting;
        prefs.pending_effects[0].attempt = 1;
        gwt::save_scheduler_prefs(&prefs_path, &prefs).unwrap();
        monitor = test_monitor_with_prefs(Default::default(), prefs);
        execute_local_scheduler_claim_effects(
            &prefs_path,
            temp.path(),
            "owner",
            "repo",
            &mut monitor,
            &factory,
            false,
        )
        .unwrap();
        assert_eq!(remote.call_log(), vec!["fetch:#42"]);
        assert_eq!(
            monitor.pending_effects()[0].state,
            gwt::SchedulerEffectState::Attempting
        );
        assert!(monitor.prefs().pending_launch_deliveries.is_empty());
        gwt::project_runtime::test_support::seed_actual_project_view(temp.path()).unwrap();
        let mut admitted = monitor.prefs();
        admitted.claim_diagnostics.clear();
        gwt::save_scheduler_prefs(&prefs_path, &admitted).unwrap();
        monitor = test_monitor_with_prefs(Default::default(), admitted);
        execute_local_scheduler_claim_effects(
            &prefs_path,
            temp.path(),
            "owner",
            "repo",
            &mut monitor,
            &factory,
            false,
        )
        .unwrap();
        assert!(remote
            .call_log()
            .iter()
            .any(|call| call.starts_with("create_comment:")));
    }

    #[test]
    fn local_renewal_result_never_creates_launch_delivery() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        // The success contract concerns durable state, not host filesystem latency.
        let start = gwt_core::operation_deadline::now();
        let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(start);
        let prefs_path = temp.path().join("issue-monitor.json");
        let effect = gwt::PendingSchedulerEffect {
            effect_id: "renew:42:claim-42".to_string(),
            authority_epoch: 7,
            attempt: 1,
            state: gwt::SchedulerEffectState::Attempting,
            payload: gwt::SchedulerEffectPayload::RenewClaim {
                issue_number: 42,
                claim_id: "claim-42".to_string(),
                owner: "host/session".to_string(),
                generation_id: "generation-42".to_string(),
                ttl_secs: 1800,
            },
        };
        let prefs = gwt::SchedulerPrefs {
            enabled: true,
            effect_authority_epoch: 7,
            pending_effects: vec![effect.clone()],
            claim_identities: vec![gwt::SchedulerClaimIdentity {
                issue_number: 42,
                claim_id: "claim-42".to_string(),
                owner: "host/session".to_string(),
            }],
            ..Default::default()
        };
        gwt::save_scheduler_prefs(&prefs_path, &prefs).unwrap();
        let mut monitor = test_monitor_with_prefs(Default::default(), prefs);
        let result = Ok(
            gwt_github::issue_auto_claim::ClaimRenewOutcome::NotRenewed {
                reason: "the current execution holder ended".to_string(),
                conflicting_claims: Vec::new(),
            },
        );
        assert_eq!(
            commit_local_scheduler_effect_result(
                &prefs_path,
                &mut monitor,
                effect.clone(),
                LocalSchedulerEffectOutcome::Renew(result),
                "2026-10-08T00:05:00Z"
            )
            .unwrap(),
            1
        );
        let persisted = gwt::load_scheduler_prefs(&prefs_path).unwrap();
        assert!(persisted.pending_effects.is_empty());
        assert!(persisted.launching_issues.is_empty());
        assert!(persisted.pending_launch_deliveries.is_empty());
        assert_eq!(
            persisted.claim_diagnostics[&42].last_failure.as_deref(),
            Some("the current execution holder ended")
        );

        let mut prefs = persisted;
        prefs.pending_effects = vec![effect];
        prefs.claim_diagnostics.clear();
        gwt::save_scheduler_prefs(&prefs_path, &prefs).unwrap();
        let mut monitor = test_monitor_with_prefs(Default::default(), prefs);
        let deadline = start + std::time::Duration::from_secs(60);
        let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(deadline);
        let mut expired_clock = None;
        let error =
            drive_local_scheduler_claim_effects_with(&prefs_path, &mut monitor, |_, _, _, _| {
                expired_clock = Some(gwt_core::operation_deadline::ScopedOperationClock::set(
                    deadline,
                ));
                Ok(LocalSchedulerEffectOutcome::Renew(Err(
                    gwt_github::client::OwnerMutationError::RemoteOutcomeUnknown(
                        gwt_github::ApiError::Network("heartbeat timed out".to_string()),
                    ),
                )))
            })
            .expect_err("the expired remote deadline remains visible");
        assert!(error.contains("deadline"), "{error}");
        drop(expired_clock);
        let persisted = gwt::load_scheduler_prefs(&prefs_path).unwrap();
        assert_eq!(
            persisted.pending_effects[0].state,
            gwt::SchedulerEffectState::Attempting,
            "unknown PATCH outcomes remain fenced for fresh readback"
        );
        assert!(persisted.claim_diagnostics[&42]
            .last_failure
            .as_deref()
            .unwrap()
            .contains("heartbeat timed out"));
        assert!(persisted.launching_issues.is_empty());
        assert!(persisted.pending_launch_deliveries.is_empty());

        drop(_deadline);
        drop(_clock);
        let release_effect = gwt::PendingSchedulerEffect {
            effect_id: "release:42:claim-42".to_string(),
            authority_epoch: 7,
            attempt: 1,
            state: gwt::SchedulerEffectState::Attempting,
            payload: gwt::SchedulerEffectPayload::ReleaseClaim {
                issue_number: 42,
                claim_id: "claim-42".to_string(),
                owner: "host/session".to_string(),
            },
        };
        let mut prefs = persisted;
        prefs.enabled = false;
        prefs.pending_effects = vec![release_effect.clone()];
        gwt::save_scheduler_prefs(&prefs_path, &prefs).unwrap();
        let mut monitor = test_monitor_with_prefs(Default::default(), prefs);
        assert_eq!(
            commit_local_scheduler_effect_result(
                &prefs_path,
                &mut monitor,
                release_effect.clone(),
                LocalSchedulerEffectOutcome::Release(Ok(
                    gwt_github::issue_auto_claim::ClaimReleaseOutcome::AlreadyReleased(None),
                )),
                "2026-10-08T00:06:00Z",
            )
            .unwrap(),
            1,
        );
        let mut prefs = gwt::load_scheduler_prefs(&prefs_path).unwrap();
        assert_eq!(
            prefs.claim_diagnostics[&42].state,
            gwt::scheduler::SchedulerClaimHealth::Released,
            "disabled cleanup records same-epoch exact claim success"
        );
        prefs.pending_effects = vec![release_effect.clone()];
        gwt::save_scheduler_prefs(&prefs_path, &prefs).unwrap();
        let mut monitor = test_monitor_with_prefs(Default::default(), prefs);
        assert_eq!(
            commit_local_scheduler_effect_result(
                &prefs_path,
                &mut monitor,
                release_effect,
                LocalSchedulerEffectOutcome::Release(Err(
                    gwt_github::client::OwnerMutationError::PreSubmit(
                        gwt_github::ApiError::Network("release denied".to_string()),
                    ),
                )),
                "2026-10-08T00:07:00Z",
            )
            .unwrap(),
            2,
        );
        let prefs = gwt::load_scheduler_prefs(&prefs_path).unwrap();
        assert_eq!(
            prefs.claim_diagnostics[&42].state,
            gwt::scheduler::SchedulerClaimHealth::UpdateFailed,
        );
        assert!(prefs.claim_diagnostics[&42]
            .last_failure
            .as_deref()
            .unwrap()
            .contains("release denied"));
        assert!(prefs.launching_issues.is_empty());
        assert!(prefs.pending_launch_deliveries.is_empty());

        for outcome_unknown in [false, true] {
            let failed = gwt::PendingSchedulerEffect::prepared(
                "renew-fair:42",
                7,
                gwt::SchedulerEffectPayload::RenewClaim {
                    issue_number: 42,
                    claim_id: "claim-42".to_string(),
                    owner: "host/session".to_string(),
                    generation_id: "generation-42".to_string(),
                    ttl_secs: 1800,
                },
            );
            let mut healthy = failed.clone();
            healthy.effect_id = "renew-fair:43".to_string();
            if let gwt::SchedulerEffectPayload::RenewClaim {
                issue_number,
                claim_id,
                generation_id,
                ..
            } = &mut healthy.payload
            {
                *issue_number = 43;
                *claim_id = "claim-43".to_string();
                *generation_id = "generation-43".to_string();
            }
            let mut scenario = prefs.clone();
            scenario.enabled = true;
            scenario.pending_effects = vec![failed.clone(), healthy.clone()];
            scenario.claim_identities.push(gwt::SchedulerClaimIdentity {
                issue_number: 43,
                claim_id: "claim-43".to_string(),
                owner: "host/session".to_string(),
            });
            gwt::save_scheduler_prefs(&prefs_path, &scenario).unwrap();
            let mut monitor = test_monitor_with_prefs(Default::default(), scenario);
            let mut attempted = Vec::new();
            drive_local_scheduler_claim_effects_with(
                &prefs_path,
                &mut monitor,
                |effect, _, now, now_text| {
                    let gwt::SchedulerEffectPayload::RenewClaim {
                        issue_number,
                        claim_id,
                        owner,
                        ..
                    } = &effect.payload
                    else {
                        panic!("expected a renewal");
                    };
                    attempted.push(*issue_number);
                    let result = if *issue_number == 42 {
                        let source = gwt_github::ApiError::Network("renewal failed".to_string());
                        Err(if outcome_unknown {
                            gwt_github::client::OwnerMutationError::RemoteOutcomeUnknown(source)
                        } else {
                            gwt_github::client::OwnerMutationError::PreSubmit(source)
                        })
                    } else {
                        Ok(gwt_github::issue_auto_claim::ClaimRenewOutcome::Renewed {
                            claim: gwt_github::issue_auto_claim::ClaimComment {
                                comment_id: Some(gwt_github::CommentId(43)),
                                claim_id: claim_id.clone(),
                                owner: owner.clone(),
                                issue_number: *issue_number,
                                status: gwt_github::issue_auto_claim::ClaimStatus::Active,
                                heartbeat_at: now_text.to_string(),
                                expires_at: (*now + time::Duration::minutes(30))
                                    .to_rfc3339_seconds(),
                                launched_work_id: Some("work/issue-43".to_string()),
                            },
                            conflicting_claims: Vec::new(),
                        })
                    };
                    Ok(LocalSchedulerEffectOutcome::Renew(result))
                },
            )
            .unwrap();
            assert_eq!(
                attempted,
                vec![42, 43],
                "a failed claim cannot starve the next claim"
            );
            let persisted = gwt::load_scheduler_prefs(&prefs_path).unwrap();
            assert_eq!(persisted.pending_effects.len(), 1);
            let pending = &persisted.pending_effects[0];
            assert_eq!(
                pending.state,
                if outcome_unknown {
                    gwt::SchedulerEffectState::Attempting
                } else {
                    gwt::SchedulerEffectState::Prepared
                },
            );
            if outcome_unknown {
                assert_eq!(pending.attempt_key(), failed.attempt_key());
            }
            let failure_at = gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(
                persisted.claim_diagnostics[&42]
                    .last_failure_at
                    .as_deref()
                    .unwrap(),
            )
            .unwrap();
            assert!(!monitor.effect_attempt_is_ready(pending, &failure_at.to_rfc3339()));
            let next = failure_at
                + time::Duration::seconds(monitor.claim_heartbeat_interval_secs() as i64);
            assert!(monitor.effect_attempt_is_ready(pending, &next.to_rfc3339()));
            assert!(persisted.claim_diagnostics[&43].last_success_at.is_some());
            assert!(persisted.launching_issues.is_empty());
            assert!(persisted.pending_launch_deliveries.is_empty());
        }
    }
}

#[cfg(test)]
fn drive_local_scheduler_claim_effects_with(
    prefs_path: &Path,
    monitor: &mut gwt::SchedulerState,
    mut execute: impl FnMut(
        &gwt::PendingSchedulerEffect,
        bool,
        &gwt_core::timestamp::UtcTimestamp,
        &str,
    ) -> Result<LocalSchedulerEffectOutcome, String>,
) -> Result<(), String> {
    drive_local_scheduler_claim_effects_matching_with(
        prefs_path,
        monitor,
        false,
        None,
        &mut execute,
    )
}

fn drive_local_scheduler_claim_effects_matching_with(
    prefs_path: &Path,
    monitor: &mut gwt::SchedulerState,
    renewals_only: bool,
    project_root: Option<&Path>,
    mut execute: impl FnMut(
        &gwt::PendingSchedulerEffect,
        bool,
        &gwt_core::timestamp::UtcTimestamp,
        &str,
    ) -> Result<LocalSchedulerEffectOutcome, String>,
) -> Result<(), String> {
    let local_deadline =
        match gwt_core::operation_deadline::ensure_remaining("local Issues claim driver")
            .map_err(|error| error.to_string())?
        {
            Some(_) => None,
            None => Some(
                gwt_core::operation_deadline::ScopedOperationDeadline::enter(
                    std::time::Instant::now() + std::time::Duration::from_secs(60),
                ),
            ),
        };
    let _local_deadline = local_deadline;
    let initial_count = monitor.pending_effects().len();
    for _ in 0..initial_count.max(1) {
        let Some(effect) =
            begin_local_scheduler_effect_attempt(prefs_path, monitor, renewals_only, project_root)
                .map_err(|error| error.to_string())?
        else {
            break;
        };
        let renewal = matches!(
            effect.payload,
            gwt::SchedulerEffectPayload::RenewClaim { .. }
        );
        let authority_current = effect.authority_epoch == monitor.effect_authority_epoch()
            && monitor.config.enabled
            && (!matches!(
                effect.payload,
                gwt::SchedulerEffectPayload::RenewClaim { .. }
            ) || monitor.claim_renewal_is_current(&effect.payload));
        gwt_core::operation_deadline::ensure_remaining("local Issues remote effect submission")
            .map_err(|error| error.to_string())?;
        let now = gwt_core::timestamp::UtcTimestamp::now();
        let now_text = now.to_rfc3339_seconds();
        let outcome = execute(&effect, authority_current, &now, &now_text)?;
        let renewed = matches!(
            &outcome,
            LocalSchedulerEffectOutcome::Renew(Ok(
                gwt_github::issue_auto_claim::ClaimRenewOutcome::Renewed { .. }
            )),
        );
        let now_text = if renewal && !renewed {
            gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds()
        } else {
            now_text
        };
        if let Err(error) = gwt_core::operation_deadline::ensure_remaining(
            "local Issues remote effect result commit",
        ) {
            if matches!(
                effect.payload,
                gwt::SchedulerEffectPayload::RenewClaim { .. }
            ) {
                // An expired ambient deadline cannot be extended. Give only
                // this result's fenced prefs commit a fresh, bounded thread;
                // unknown PATCH outcomes still remain Attempting.
                std::thread::scope(|scope| {
                    scope
                        .spawn(|| {
                            let _deadline =
                                gwt_core::operation_deadline::ScopedOperationDeadline::enter(
                                    gwt_core::operation_deadline::now()
                                        + local_scheduler_prefs_timeout(),
                                );
                            commit_local_scheduler_effect_result(
                                prefs_path, monitor, effect, outcome, &now_text,
                            )
                        })
                        .join()
                })
                .map_err(|_| "claim heartbeat timeout result commit panicked".to_string())?
                .map_err(|error| error.to_string())?;
            }
            return Err(error.to_string());
        }
        let transition =
            commit_local_scheduler_effect_result(prefs_path, monitor, effect, outcome, &now_text)
                .map_err(|error| error.to_string())?;
        if transition != 1 && !renewal {
            break;
        }
    }
    Ok(())
}

fn execute_local_scheduler_claim_effects(
    prefs_path: &Path,
    project_root: &Path,
    owner: &str,
    repo: &str,
    monitor: &mut gwt::SchedulerState,
    issue_client_factory: &RuntimeIssueClientFactory,
    renewals_only: bool,
) -> Result<(), String> {
    use gwt_github::issue_auto_claim::{
        acquire_bundle_claim_mutation, observe_claim_acquisition, release_claim_mutation,
        ClaimComment, ClaimStatus,
    };
    // What an earlier version left to do ends under this computer's marker.
    gwt::process::current_claim_owner();
    monitor.set_source_repository(Some((owner, repo)));

    let mut execute = |effect: &gwt::PendingSchedulerEffect,
                       authority_current: bool,
                       now: &gwt_core::timestamp::UtcTimestamp,
                       now_text: &str| {
        let client = match issue_client_factory(owner, repo) {
            Ok(client) => client,
            Err(error) => {
                let error = gwt_github::client::OwnerMutationError::PreSubmit(error);
                return Ok(match &effect.payload {
                    gwt::SchedulerEffectPayload::RenewClaim { .. } => {
                        LocalSchedulerEffectOutcome::Renew(Err(error))
                    }
                    gwt::SchedulerEffectPayload::AcquireClaim { .. } if authority_current => {
                        LocalSchedulerEffectOutcome::Claim(Err(error))
                    }
                    gwt::SchedulerEffectPayload::AcquireClaim { .. } => {
                        LocalSchedulerEffectOutcome::Revoked(Err(error))
                    }
                    gwt::SchedulerEffectPayload::ReleaseClaim { .. } => {
                        LocalSchedulerEffectOutcome::Release(Err(error))
                    }
                    _ => return Err("unsupported local Issues effect".to_string()),
                });
            }
        };
        Ok(match &effect.payload {
            gwt::SchedulerEffectPayload::RenewClaim { .. } => {
                LocalSchedulerEffectOutcome::Renew(if authority_current {
                    gwt::scheduler_worker::execute_claim_renewal(
                        project_root,
                        &effect.payload,
                        client.as_ref(),
                        now_text,
                    )
                } else {
                    Ok(
                        gwt_github::issue_auto_claim::ClaimRenewOutcome::NotRenewed {
                            reason: "claim renewal authority was revoked".to_string(),
                            conflicting_claims: Vec::new(),
                        },
                    )
                })
            }
            gwt::SchedulerEffectPayload::AcquireClaim {
                issue_number,
                claim_id,
                owner,
                heartbeat_at,
                expires_at,
                launched_work_id,
                bundle,
            } if authority_current => {
                let ttl = gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(heartbeat_at)
                    .ok()
                    .zip(gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(expires_at).ok())
                    .and_then(|(start, end)| (end - start).whole_seconds().try_into().ok())
                    .filter(|ttl: &u64| *ttl > 0)
                    .unwrap_or(gwt::SchedulerConfig::default().claim_ttl_secs);
                let claim = ClaimComment {
                    comment_id: None,
                    claim_id: claim_id.clone(),
                    owner: owner.clone(),
                    issue_number: *issue_number,
                    status: ClaimStatus::Active,
                    heartbeat_at: now_text.to_string(),
                    expires_at: (*now + time::Duration::seconds(ttl as i64)).to_rfc3339_seconds(),
                    launched_work_id: launched_work_id.clone(),
                };
                LocalSchedulerEffectOutcome::Claim(
                    if gwt::project_execution_policy::monitor_claim_permitted(project_root, effect)
                    {
                        acquire_bundle_claim_mutation(
                            client.as_ref(),
                            gwt_github::IssueNumber(*issue_number),
                            claim,
                            bundle,
                            now_text,
                        )
                    } else {
                        observe_claim_acquisition(
                            client.as_ref(),
                            gwt_github::IssueNumber(*issue_number),
                            &claim,
                            now_text,
                        )
                    },
                )
            }
            gwt::SchedulerEffectPayload::AcquireClaim {
                issue_number,
                claim_id,
                owner,
                ..
            } => LocalSchedulerEffectOutcome::Revoked(release_claim_mutation(
                client.as_ref(),
                gwt_github::IssueNumber(*issue_number),
                claim_id,
                owner,
            )),
            gwt::SchedulerEffectPayload::ReleaseClaim {
                issue_number,
                claim_id,
                owner,
            } => LocalSchedulerEffectOutcome::Release(release_claim_mutation(
                client.as_ref(),
                gwt_github::IssueNumber(*issue_number),
                claim_id,
                owner,
            )),
            _ => return Err("unsupported local Issues effect".to_string()),
        })
    };
    drive_local_scheduler_claim_effects_matching_with(
        prefs_path,
        monitor,
        renewals_only,
        Some(project_root),
        &mut execute,
    )
}

fn run_local_scheduler_claim_renewals(
    project_root: &Path,
    prefs_path: &Path,
    issue_client_factory: &RuntimeIssueClientFactory,
) -> Result<(), String> {
    let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
        std::time::Instant::now() + std::time::Duration::from_secs(60),
    );
    let _lease = match gwt::try_acquire_scheduler_local_fallback_lease(prefs_path) {
        Ok(lease) => lease,
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => return Ok(()),
        Err(error) => return Err(error.to_string()),
    };
    let prefs = gwt::load_scheduler_prefs(prefs_path).map_err(|error| error.to_string())?;
    if !prefs.enabled {
        return Ok(());
    }
    let mut monitor = gwt::SchedulerState::with_prefs(Default::default(), prefs);
    let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds();
    let active_generations =
        gwt::scheduler_worker::live_claim_renewal_generations(project_root, &monitor, &now);
    if !active_generations.is_empty() {
        try_rebase_mutate_and_persist_scheduler_state_without_authority_fence(
            prefs_path,
            &mut monitor,
            |latest| {
                latest.prepare_claim_renewal_effects(&now, &active_generations);
            },
        )
        .map_err(|error| error.to_string())?;
    }
    if !monitor.pending_effects().iter().any(|effect| {
        matches!(
            effect.payload,
            gwt::SchedulerEffectPayload::RenewClaim { .. },
        )
    }) {
        return Ok(());
    }
    let (owner, repo) = match gwt::scheduler_worker::github_remote_owner_and_repo(project_root) {
        Ok(identity) => identity,
        Err(error) => {
            let error = error.to_string();
            let result = Err(gwt_github::client::OwnerMutationError::PreSubmit(
                gwt_github::ApiError::Network(error.clone()),
            ));
            try_rebase_mutate_and_persist_scheduler_state_without_authority_fence(
                prefs_path,
                &mut monitor,
                |latest| {
                    let pending = latest.pending_effects().to_vec();
                    for effect in pending {
                        latest.record_claim_renewal_result(&effect.payload, &result, &now);
                    }
                },
            )
            .map_err(|error| error.to_string())?;
            return Err(error);
        }
    };
    monitor.set_source_repository(Some((&owner, &repo)));
    execute_local_scheduler_claim_effects(
        prefs_path,
        project_root,
        &owner,
        &repo,
        &mut monitor,
        issue_client_factory,
        true,
    )
}

pub(crate) use gwt::project_runtime::launch::{
    default_issue_client_factory, RuntimeIssueClientFactory,
};

#[derive(Debug, Clone)]
pub(crate) enum ScheduledSchedulerScanOutcome {
    Applied(Box<gwt::SchedulerState>),
    DeferredToLiveDaemon,
}

/// The worker owns prefs reads, rebasing and frontend projections. Tao only
/// applies this snapshot after checking that its durable controls are current.
#[derive(Debug, Clone)]
pub(crate) struct PreparedScheduledSchedulerScan {
    project_root: PathBuf,
    prefs_path: PathBuf,
    now: String,
    source: Result<ScheduledSchedulerScanOutcome, String>,
    local_stop_revision: Option<(u64, u64)>,
    prefs_stamp: Option<(u64, std::time::SystemTime)>,
    monitor: Option<gwt::SchedulerState>,
    status: Option<gwt::SchedulerStatusView>,
    error: Option<String>,
    pm_tick: gwt::pm_quiet::Tick,
    question_premises: gwt::decision_premises::Premises,
}

impl PreparedScheduledSchedulerScan {
    fn with_pm_tick(mut self, inbox: Option<Vec<gwt::SchedulerInboxItem>>) -> Self {
        if let Some(monitor) = &self.monitor {
            let root = &self.project_root;
            let premises = &self.question_premises;
            self.pm_tick =
                gwt::pm_quiet::Tick::read(root, monitor, inbox, premises, &self.now, || {
                    pm::pm_standing_durable_work(root)
                });
        }
        self
    }
}

/// Metadata fence for scheduled-scan projections, which publish observational
/// fields such as `last_scan_at` and therefore must see every rewrite.
fn scheduler_prefs_metadata_stamp(path: &Path) -> Option<(u64, std::time::SystemTime)> {
    let metadata = std::fs::metadata(path).ok()?;
    Some((metadata.len(), metadata.modified().ok()?))
}

#[cfg(test)]
pub(crate) use gwt::project_runtime::installation::scheduler_prefs_content_digest;
pub(crate) use gwt::project_runtime::installation::SchedulerPrefsStamp;

fn scheduler_prefs_stamp(path: &Path) -> Option<SchedulerPrefsStamp> {
    SchedulerPrefsStamp::read(path).ok().flatten()
}

fn scheduler_prefs_stamp_is_current(path: &Path, expected: &Option<SchedulerPrefsStamp>) -> bool {
    SchedulerPrefsStamp::matches_current(expected.as_ref(), path)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SchedulerScanEnqueueError {
    AlreadyInFlight,
    WorkerUnavailable(String),
}

/// Issue #3528: probe merged-PR completion only as far as the claim planner
/// will walk. Each probe spawns `gh`, so the scan pays for the slots it can
/// actually fill instead of for every open issue. A completed candidate frees
/// no slot, so the walk continues past it exactly like the planner does.
///
/// Every answer is kept by Issue identity (SPEC #3200 FR-058): the commit
/// phase applies an outcome to the Issue it was observed for and defers any
/// candidate that has none, instead of reading "not probed" as "not
/// completed".
fn claim_candidate_completion_observations<E>(
    available: usize,
    candidates: Vec<u64>,
    mut completed_probe: impl FnMut(u64) -> Result<gwt::scheduler::ClaimProbeOutcome, E>,
) -> Result<std::collections::BTreeMap<u64, bool>, E> {
    use gwt::scheduler::ClaimProbeOutcome;

    let mut observations = std::collections::BTreeMap::new();
    let mut remaining = available;
    for issue_number in candidates {
        if remaining == 0 {
            break;
        }
        let completed = match completed_probe(issue_number)? {
            ClaimProbeOutcome::Completed => true,
            ClaimProbeOutcome::Claimable => false,
            ClaimProbeOutcome::Deferred => continue,
        };
        observations.insert(issue_number, completed);
        if !completed {
            remaining -= 1;
        }
    }
    Ok(observations)
}

/// The merged-PR completion probe of the GUI-local scan drivers.
fn local_completion_probe(
    owner: &str,
    repo: &str,
    issue: &gwt::SchedulerIssue,
    batch: Option<&gwt::scheduler_worker::LinkedPrProbeBatch>,
) -> Result<bool, gwt::scheduler_worker::SchedulerCompletionProbeFailure> {
    #[cfg(test)]
    {
        let mut slot = local_completion_probe_test_hook()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(hook) = slot.as_mut() {
            return hook(issue.number);
        }
    }
    gwt::scheduler_worker::try_issue_completed_by_merged_pr_classified_with(
        owner, repo, issue, batch,
    )
}

/// The bulk linked-PR read of one GUI-local scan (SPEC #4093 FR-005). Under a
/// test probe hook the batch stays empty so the hook answers every probe.
fn local_probe_batch<'a>(
    owner: &str,
    repo: &str,
    issues: impl Iterator<Item = &'a gwt::SchedulerIssue>,
    linked_prs: &std::collections::BTreeMap<u64, Vec<gwt::cli::LinkedPrSummary>>,
) -> gwt::scheduler_worker::LinkedPrProbeBatch {
    #[cfg(test)]
    {
        let hooked = local_completion_probe_test_hook()
            .lock()
            .map(|slot| slot.is_some())
            .unwrap_or(false);
        if hooked {
            return gwt::scheduler_worker::LinkedPrProbeBatch::default();
        }
    }
    gwt::scheduler_worker::LinkedPrProbeBatch::prefetch(owner, repo, issues, linked_prs)
}

/// The monitor owner of one GUI-local scan and the completion outcomes it
/// observed, keyed by Issue number (Issue #3528).
type LocalClaimObservation = (
    String,
    std::collections::BTreeMap<u64, bool>,
    std::collections::BTreeMap<u64, gwt::scheduler::SchedulerDependencyObservation>,
);

use gwt::project_runtime::installation::LocalSchedulerFallbackProjection;

/// Issue #3528 (SPEC #3200 FR-057..FR-059): observe merged-PR completion for
/// the claim frontier of one GUI-local scan. Shared by the scheduled fallback
/// and the non-Unix compatibility scan so both probe the same candidates and
/// classify a failure the same way (FR-061).
///
/// Returns the monitor owner and the identity-bound outcomes the commit phase
/// may plan from, `None` when this scan may not propose claims at all, or the
/// typed stage failure of an expired observation (FR-059) — every partial
/// outcome is dropped with it, and the caller records the failure inside the
/// commit so it survives the commit-time rescan.
fn observe_local_claim_candidates(
    monitor: &gwt::SchedulerState,
    loaded: &gwt::scheduler_worker::LoadedSchedulerCandidates,
    owner: &str,
    repo: &str,
) -> Result<Option<LocalClaimObservation>, gwt::scheduler_worker::SchedulerScanFailure> {
    use gwt::scheduler::ClaimProbeOutcome;

    if !loaded.authorizes_remote_effects() {
        return Ok(None);
    }
    // FR-057: no launch profile means no claim, so the frontier is empty and
    // the scan spends no probe on it — the same gate the daemon scan applies.
    let claimable_cap = if monitor.has_launch_profile() {
        monitor.effective_max_active_agents()
    } else {
        0
    };
    let (available, _) = monitor.claim_probe_plan(claimable_cap);
    let dependencies = monitor.dependency_probe_candidates(claimable_cap);
    if available == 0 && dependencies.is_empty() {
        return Ok(Some((
            gwt::process::current_claim_owner(),
            Default::default(),
            Default::default(),
        )));
    }
    let (_, queued) = monitor.claim_candidate_refresh_plan(claimable_cap);
    // One batch also covers candidates that dependency completion may release.
    let batch = local_probe_batch(
        owner,
        repo,
        queued
            .iter()
            .chain(&dependencies)
            .filter_map(|number| loaded.issues.iter().find(|issue| issue.number == *number)),
        &loaded.linked_prs,
    );
    let mut dependency_observations = std::collections::BTreeMap::new();
    for issue_number in dependencies {
        let observation = match loaded
            .issues
            .iter()
            .find(|issue| issue.number == issue_number)
        {
            Some(issue) => {
                let completed = match observe_local_issue_completion(owner, repo, issue, &batch)? {
                    Some(ClaimProbeOutcome::Completed) => Some(true),
                    Some(ClaimProbeOutcome::Claimable) => Some(false),
                    Some(ClaimProbeOutcome::Deferred) | None => None,
                };
                Some(gwt::scheduler::SchedulerDependencyObservation::new(
                    issue, completed,
                ))
            }
            None => monitor.dependency_observation(issue_number, None),
        };
        if let Some(observation) = observation {
            dependency_observations.insert(issue_number, observation);
        }
    }
    let mut ready_monitor = monitor.clone();
    ready_monitor.observe_dependency_completions(&dependency_observations);
    let (available, candidates) = ready_monitor.claim_probe_plan(claimable_cap);
    let observations =
        claim_candidate_completion_observations(available, candidates, |issue_number| {
            let Some(issue) = loaded
                .issues
                .iter()
                .find(|issue| issue.number == issue_number)
            else {
                return Ok(ClaimProbeOutcome::Claimable);
            };
            observe_local_issue_completion(owner, repo, issue, &batch)
                .map(|completed| completed.unwrap_or(ClaimProbeOutcome::Claimable))
        });
    let observations = observations.inspect_err(|failure| {
        tracing::warn!(error = %failure, "Issues completion probe expired");
    })?;
    gwt::scheduler_worker::ensure_scan_deadline(
        gwt::scheduler_worker::SchedulerScanStage::ClaimCompletionReadback,
    )?;
    Ok(Some((
        gwt::process::current_claim_owner(),
        observations,
        dependency_observations,
    )))
}

/// Issue #3528 (SPEC #3200 FR-059, #3165 FR-098): the deadline boundary of one
/// completion probe. An ordinary readback error returned while the observation
/// deadline is still valid keeps #3165's fail-open compatibility as an explicit
/// inconclusive outcome. Candidates treat it as negative; dependencies disable
/// that edge for this scan. A per-readback timeout defers its candidate without
/// spending a claim slot. An expired scan deadline discards the whole proposal.
fn observe_local_issue_completion(
    owner: &str,
    repo: &str,
    issue: &gwt::SchedulerIssue,
    batch: &gwt::scheduler_worker::LinkedPrProbeBatch,
) -> Result<Option<gwt::scheduler::ClaimProbeOutcome>, gwt::scheduler_worker::SchedulerScanFailure>
{
    use gwt::scheduler::ClaimProbeOutcome;
    use gwt::scheduler_worker::SchedulerCompletionProbeFailure;

    match local_completion_probe(owner, repo, issue, Some(batch)) {
        Ok(completed) => Ok(Some(ClaimProbeOutcome::from_completed(completed))),
        Err(SchedulerCompletionProbeFailure::Deadline(failure)) => Err(failure),
        Err(SchedulerCompletionProbeFailure::Operation(failure)) => {
            gwt::scheduler_worker::ensure_scan_deadline(failure.stage)?;
            if gwt::scheduler_worker::completion_probe_should_defer(&failure) {
                tracing::debug!(
                    issue = issue.number,
                    error = %failure,
                    "Issues completion probe deferred within scan budget"
                );
                return Ok(Some(ClaimProbeOutcome::Deferred));
            }
            tracing::debug!(
                issue = issue.number,
                error = %failure,
                "Issues completion probe failed within budget (fail-open)"
            );
            Ok(None)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_scheduled_scheduler_scan(
    project_root: &Path,
    expected_project_tab_id: Option<&str>,
    live_window_ids: Option<&std::collections::BTreeSet<String>>,
    window_snapshot: Option<&gwt::SchedulerWindowSnapshot>,
    window_snapshot_tabs: Option<&std::collections::BTreeSet<String>>,
    now: &str,
    issue_client_factory: &RuntimeIssueClientFactory,
    restoring_session_ids: &HashSet<String>,
) -> Result<ScheduledSchedulerScanOutcome, String> {
    run_scheduled_scheduler_scan_with_budgets(
        project_root,
        expected_project_tab_id,
        live_window_ids,
        window_snapshot,
        window_snapshot_tabs,
        now,
        issue_client_factory,
        SCHEDULER_SCAN_BUDGET,
        SCHEDULER_COMMIT_BUDGET,
        restoring_session_ids,
    )
}

/// Issue #4084 AC-1: hand the canvas snapshot to the live daemon, which owns
/// the scan in production. Failure is not an error: without a daemon this
/// process is the driver and classifies against the same snapshot itself.
///
/// Issue #4131: this was `#[cfg(unix)]`, which made it a no-op on the one
/// platform where it mattered most. The daemon runs on Windows too (named
/// pipe, Issue #3526) and takes scan authority there, so it classified every
/// scan against no canvas at all — and a launch whose pane an auto-update
/// restart killed held its slot until a PM stopped it by hand.
// Monitor APIs retain historical `canvas` census names for live pane observations.
// They contain process/session identity, never window geometry, camera or layout.
fn publish_scheduler_window_snapshot(
    project_root: &Path,
    snapshot: &gwt::SchedulerWindowSnapshot,
    project_tab_ids: &std::collections::BTreeSet<String>,
) {
    #[cfg(test)]
    let publication = gwt::daemon_publisher::publish_scheduler_window_snapshot_with_timeout(
        project_root,
        snapshot,
        project_tab_ids,
        TEST_SCHEDULER_FALLBACK_COMMIT_TIMEOUT,
    );
    #[cfg(not(test))]
    let publication = gwt::daemon_publisher::publish_scheduler_window_snapshot(
        project_root,
        snapshot,
        project_tab_ids,
    );
    if let Err(error) = publication {
        tracing::debug!(
            %error,
            "Issues window snapshot stayed local; no daemon accepted it"
        );
    }
}

/// One reading of the host for a waiting update. An expired reading is thrown
/// away, so a host that needs longer than this never applies the update. The
/// next reading starts only after this one has ended.
const UPDATE_DRAIN_SCAN_BUDGET: std::time::Duration = std::time::Duration::from_secs(30);

/// The read/probe phase's own budget. Exceeding it degrades the scan's
/// findings; it must never consume the budget the commit phase needs.
const SCHEDULER_SCAN_BUDGET: std::time::Duration = std::time::Duration::from_secs(60);

/// The authority lease + state commit budget, entered only after the
/// read/probe phase has released its own. Issue #3528: sharing one budget let
/// a slow scan expire before its own commit, so every tick threw away
/// everything it had just learned and the monitor never advanced.
const SCHEDULER_COMMIT_BUDGET: std::time::Duration = std::time::Duration::from_secs(30);

/// Recovery is independent of scan frequency, with no queued catch-up jobs.
const SCAN_GENERATION_REAPER_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);

#[derive(Default)]
struct ScanGenerationReaperState {
    running: bool,
    last_started: Option<Instant>,
}

impl ScanGenerationReaperState {
    fn try_reserve(&mut self, now: Instant) -> bool {
        if self.running
            || self.last_started.is_some_and(|last| {
                now.saturating_duration_since(last) < SCAN_GENERATION_REAPER_INTERVAL
            })
        {
            return false;
        }
        self.running = true;
        self.last_started = Some(now);
        true
    }
}

fn scan_generation_reapers() -> &'static Mutex<HashMap<PathBuf, ScanGenerationReaperState>> {
    static REAPERS: std::sync::OnceLock<Mutex<HashMap<PathBuf, ScanGenerationReaperState>>> =
        std::sync::OnceLock::new();
    REAPERS.get_or_init(|| Mutex::new(HashMap::new()))
}

struct ScanGenerationReaperFlight(PathBuf);

impl Drop for ScanGenerationReaperFlight {
    fn drop(&mut self) {
        if let Some(state) = scan_generation_reapers()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(&self.0)
        {
            state.running = false;
        }
        #[cfg(test)]
        scan_generation_reaper_completed().notify_all();
    }
}

/// The prefs path already identifies the canonical project store, so linked
/// worktrees and duplicate tabs share one reservation without another Git probe.
fn enqueue_scan_generation_reaper(
    project_root: &Path,
    prefs_path: &Path,
    restoring_session_ids: &HashSet<String>,
) {
    if !scan_generation_reapers()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .entry(prefs_path.to_path_buf())
        .or_default()
        .try_reserve(Instant::now())
    {
        return;
    }
    // Captured before spawn: even an OS spawn failure drops the reservation.
    // Unwinding the worker releases it as well, without queuing another worker.
    let flight = ScanGenerationReaperFlight(prefs_path.to_path_buf());
    let project_root = project_root.to_path_buf();
    let restoring_session_ids = restoring_session_ids.clone();
    #[cfg(test)]
    let user_home = gwt_config::home::user_home().expect("test user home");
    if let Err(error) = std::thread::Builder::new()
        .name("gwt-generation-reaper".to_string())
        .spawn(move || {
            let _flight = flight;
            // The recovery can outlive the scan fixture's process-global HOME.
            #[cfg(test)]
            let _home = gwt_core::test_support::ScopedGwtHome::set(user_home);
            reap_scan_defunct_active_generations(&project_root, &restoring_session_ids);
        })
    {
        tracing::warn!(%error, "could not schedule scan Active generation recovery");
    }
}

#[cfg(test)]
fn scan_generation_reaper_completed() -> &'static std::sync::Condvar {
    static COMPLETED: std::sync::Condvar = std::sync::Condvar::new();
    &COMPLETED
}

#[cfg(test)]
fn wait_scan_generation_reaper(prefs_path: &Path) {
    let states = scan_generation_reapers()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (states, _) = scan_generation_reaper_completed()
        .wait_timeout_while(states, std::time::Duration::from_secs(30), |states| {
            states.get(prefs_path).is_some_and(|state| state.running)
        })
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    assert!(
        !states.get(prefs_path).is_some_and(|state| state.running),
        "generation recovery did not finish"
    );
}

#[cfg(test)]
type ScanGenerationReaperTestHook = Arc<dyn Fn() + Send + Sync>;

#[cfg(test)]
fn scan_generation_reaper_test_hooks(
) -> &'static Mutex<HashMap<PathBuf, ScanGenerationReaperTestHook>> {
    static HOOKS: std::sync::OnceLock<Mutex<HashMap<PathBuf, ScanGenerationReaperTestHook>>> =
        std::sync::OnceLock::new();
    HOOKS.get_or_init(|| Mutex::new(HashMap::new()))
}

#[cfg(test)]
struct ScopedScanGenerationReaperTestHook(PathBuf);

#[cfg(test)]
impl ScopedScanGenerationReaperTestHook {
    fn set(prefs_path: &Path, hook: impl Fn() + Send + Sync + 'static) -> Self {
        assert!(scan_generation_reaper_test_hooks()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(prefs_path.to_path_buf(), Arc::new(hook))
            .is_none());
        Self(prefs_path.to_path_buf())
    }
}

#[cfg(test)]
impl Drop for ScopedScanGenerationReaperTestHook {
    fn drop(&mut self) {
        scan_generation_reaper_test_hooks()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.0);
    }
}

/// Issue #3934: recover generations after startup without changing the exact
/// liveness checks and execution leases used by startup recovery.
///
/// Restore sources have no live sidecar until asynchronous launch preparation
/// finishes. Preserve their admitted identity alongside ordinary runtime checks.
fn reap_scan_defunct_active_generations(
    project_root: &Path,
    restoring_session_ids: &HashSet<String>,
) {
    #[cfg(test)]
    {
        let hook = scan_generation_reaper_test_hooks()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&gwt::scheduler_prefs_path_for_repo_path(project_root))
            .cloned();
        if let Some(hook) = hook {
            hook();
        }
    }
    let list = || match gwt::worktree_inventory::worktree_paths(project_root) {
        Ok(paths) => Some(paths),
        Err(error) => {
            tracing::warn!(
                project_root = %project_root.display(),
                %error,
                "scan generation reaper worktree inventory failed; falling back to the project root"
            );
            None
        }
    };
    let summary = startup::reap_inspected_generations(
        &gwt_core::paths::gwt_sessions_dir(),
        || {
            gwt::cli::execution_state::inspect_project_active_generation_ledgers(
                project_root,
                Instant::now(),
                list,
            )
        },
        &[],
        restoring_session_ids,
        startup::GenerationReaperFailureLog::Debug,
    );
    if summary.reaped > 0 || summary.replayed > 0 {
        tracing::info!(
            project_root = %project_root.display(),
            inspected = summary.inspected,
            reaped = summary.reaped,
            replayed = summary.replayed,
            protected = summary.protected,
            unchanged = summary.unchanged,
            failures = summary.failures,
            "scan Active generation reaper completed"
        );
    }
}

// The scan's inputs are all independent facts about one tick (scope, canvas,
// clock, client factory, and the two budgets). Grouping them into a struct
// would only rename them, so the extra parameter is accepted here.
#[allow(clippy::too_many_arguments)]
fn run_scheduled_scheduler_scan_with_budgets(
    project_root: &Path,
    expected_project_tab_id: Option<&str>,
    live_window_ids: Option<&std::collections::BTreeSet<String>>,
    window_snapshot: Option<&gwt::SchedulerWindowSnapshot>,
    window_snapshot_tabs: Option<&std::collections::BTreeSet<String>>,
    now: &str,
    issue_client_factory: &RuntimeIssueClientFactory,
    scan_budget: std::time::Duration,
    commit_budget: std::time::Duration,
    restoring_session_ids: &HashSet<String>,
) -> Result<ScheduledSchedulerScanOutcome, String> {
    // Issue #3609: this runs on the worker thread `enqueue_scheduler_scan_worker`
    // spawned, so the prefs path is resolved from the process-global `HOME` here, not
    // from the caller's thread. A test that isolates its gwt home with the
    // `ScopedGwtHome` thread-local pin cannot reach this thread; such tests must hold
    // `env_test_lock()` and repoint `HOME` instead. The rule is enforced by
    // `crates/gwt/tests/bin_gwt_home_isolation_contract_test.rs`.
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(project_root);

    // Issue #4084 AC-1: publish the canvas before the authority probe. A live
    // daemon owns the scan in production and would otherwise never see the
    // window statuses this process is the only one able to read.
    if let Some(snapshot) = window_snapshot {
        let tabs = window_snapshot_tabs
            .cloned()
            .unwrap_or_else(|| std::collections::BTreeSet::from([snapshot.project_tab_id.clone()]));
        publish_scheduler_window_snapshot(project_root, snapshot, &tabs);
    }

    let prefs = gwt::load_scheduler_prefs(&prefs_path)
        .map_err(|error| format!("load Issues prefs failed: {error}"))?;
    // Issue #4975 AC-A3: worktree inventory and recovery have their own worker
    // so a slow holder inspection cannot delay this Monitor tick. Reserve
    // before the authority probe (#3964): daemon-owned scans still need local
    // recovery, which retains its exact liveness revalidation and own leases.
    if prefs.enabled {
        enqueue_scan_generation_reaper(project_root, &prefs_path, restoring_session_ids);
    }

    // Cheap authority probe before any remote I/O. The lease is intentionally
    // dropped before the side-effect-free GitHub scan so daemon startup is not
    // held off by a slow network. Authority is acquired again immediately
    // before the first durable proposal commit.
    match gwt::try_acquire_scheduler_local_fallback_lease(&prefs_path) {
        Ok(lease) => drop(lease),
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
            return Ok(ScheduledSchedulerScanOutcome::DeferredToLiveDaemon);
        }
        Err(error) => return Err(format!("Issues authority probe failed: {error}")),
    }

    let cleanup_only = !prefs.enabled && scheduler_prefs_need_local_claim_cleanup(&prefs);
    if !prefs.enabled && !cleanup_only {
        return Ok(ScheduledSchedulerScanOutcome::DeferredToLiveDaemon);
    }

    let mut monitor = gwt::SchedulerState::with_prefs(gwt::SchedulerConfig::default(), prefs);
    monitor.refresh_agent_capacity(project_root);
    // Issue #4084: this process is the local driver, so it classifies against
    // the canvas it just observed.
    if let Some(snapshot) = window_snapshot {
        let tabs = window_snapshot_tabs
            .cloned()
            .unwrap_or_else(|| std::collections::BTreeSet::from([snapshot.project_tab_id.clone()]));
        if let Some(started) = gwt::process::host_process_start_time(std::process::id()) {
            monitor.record_window_snapshot_from_host(
                snapshot.clone(),
                std::process::id(),
                started,
                tabs,
            );
        } else {
            monitor.record_window_snapshot_for_tabs(snapshot.clone(), tabs);
        }
        // Match restarted seats even when the candidate list cannot be read.
        monitor.observe_restore_candidates(project_root);
    }
    let mut loaded_for_commit = None;
    let mut idle_settlements = None;
    let mut merge_reconciliation_error = None;
    let mut completion_probe_error = None;
    let mut local_repo_identity = None;
    let mut local_claim_proposal = None;

    // The read/probe phase owns its budget alone. It is released before the
    // commit phase below so a slow scan degrades its findings instead of
    // discarding them (#3528).
    {
        let _scan_deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
            std::time::Instant::now() + scan_budget,
        );

        match gwt::scheduler_worker::github_remote_owner_and_repo(project_root) {
            Ok((owner, repo)) => {
                monitor.set_source_repository(Some((&owner, &repo)));
                local_repo_identity = Some((owner.clone(), repo.clone()));
                if cleanup_only {
                    // Disabling the monitor revokes acquisition authority but does
                    // not cancel its durable compensation journal. Cleanup owns no
                    // scan/proposal and may run while the monitor stays disabled.
                } else {
                    match gwt::scheduler_worker::load_open_scheduler_candidates_for_repo_path_with_provenance(
                project_root,
                &owner,
                &repo,
            ) {
                Ok(loaded) => {
                    let observations =
                        gwt::scheduler_worker::refresh_scheduler_execution_observations(
                            &mut monitor,
                            project_root,
                        );
                    monitor.reconcile_dead_terminal_launches(&observations, now);
                    idle_settlements = Some(observations);
                    gwt::scheduler_worker::scan_loaded_scheduler_candidates_for_project_tab(
                        &mut monitor,
                        &loaded,
                        project_root,
                        expected_project_tab_id,
                        now,
                    );
                    merge_reconciliation_error =
                        gwt::scheduler_worker::reconcile_scheduler_merges(
                            &mut monitor,
                            project_root,
                            &owner,
                            &repo,
                            &loaded.linked_prs,
                        )
                        .err()
                        .map(|error| {
                            format!("Issues merge reconciliation failed: {error}")
                        });
                    match observe_local_claim_candidates(&monitor, &loaded, &owner, &repo) {
                        Ok(proposal) => local_claim_proposal = proposal,
                        Err(failure) => completion_probe_error = Some(failure.to_string()),
                    }
                    loaded_for_commit = Some(loaded);
                }
                Err(error) => {
                    monitor.record_scan_error(now, format!("issue list failed: {error}"));
                }
            }
                }
            }
            Err(error) => monitor.record_scan_error(now, error.to_string()),
        }
    }

    // Issue #4084: read every launched Issue's execution record before taking
    // the prefs lock. The classification itself is pure; only this read is
    // I/O, and an unreadable record fails closed to `stuck_unknown`.
    let idle_settlements = idle_settlements.unwrap_or_else(|| {
        gwt::scheduler_worker::read_execution_observations(
            project_root,
            &monitor.execution_settlement_issue_numbers(),
        )
    });
    let live_launch_owners = window_snapshot
        .map(|snapshot| {
            gwt::scheduler_worker::verified_live_launch_owners(project_root, snapshot, now)
        })
        .unwrap_or_default();
    let live_launch_observed_at = window_snapshot
        .map(|snapshot| snapshot.observed_at.as_str())
        .unwrap_or(now);

    // A daemon may have started while the side-effect-free scan was running.
    // The second lease acquisition is the commit-time authority decision; the
    // lease remains held through Prepared -> Attempting -> remote result.
    let _commit_deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
        std::time::Instant::now() + commit_budget,
    );
    let _local_lease = match gwt::try_acquire_scheduler_local_fallback_lease(&prefs_path) {
        Ok(lease) => lease,
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
            return Ok(ScheduledSchedulerScanOutcome::DeferredToLiveDaemon);
        }
        Err(error) => return Err(format!("Issues authority commit check failed: {error}")),
    };
    #[cfg(test)]
    run_scheduled_scan_after_lease_before_commit_test_hook();
    let prepare = |latest: &mut gwt::SchedulerState| {
        latest.set_aside_unreadable_effects(now);
        latest.set_source_repository(
            local_repo_identity
                .as_ref()
                .map(|(owner, repo)| (owner.as_str(), repo.as_str())),
        );
        latest.refresh_agent_capacity(project_root);
        // The disk-authoritative rebase precedes this background preparation.
        // Observe here so recovery uses the sample that will actually persist.
        gwt::scheduler_worker::refresh_scheduler_child_activity(latest, project_root, now);
        latest.expire_stale_unbound_launches(now);
        // Retire exact dead terminal holders before duplicate-binding repair
        // can mistake their displaced projections for unfinished work.
        latest.reconcile_dead_terminal_launches(&idle_settlements, now);
        // Issue #3883 AC-2/AC-3: restore tracking for agent windows that
        // are still on the canvas, inside the transaction that persists
        // this scan. Same store, same generation as the restart restore
        // this closure just rebased on — a separate transaction was the
        // hole: it wrote durable state ahead of the authority probe and
        // the `enabled` gate above, so a live daemon or a disabled monitor
        // got a fork instead of a deferral.
        //
        // Ordered before the candidate pass below on purpose:
        // `record_candidate` reads `launched_windows`, so a re-adopted
        // Issue is recorded as Launched and never re-enters the queue.
        if let (Some(project_tab_id), Some(live_window_ids)) =
            (expected_project_tab_id, live_window_ids)
        {
            let reconciliation = latest.reconcile_launch_bindings(
                project_tab_id,
                live_window_ids,
                &live_launch_owners,
                live_launch_observed_at,
            );
            if !reconciliation.readopted.is_empty() {
                tracing::warn!(
                    issues = ?reconciliation.readopted,
                    "Issues recovered launches whose agent windows were still running"
                );
            }
        } else {
            latest.readopt_live_launch_bindings(&live_launch_owners, live_launch_observed_at);
        }
        if let Some(loaded) = &loaded_for_commit {
            gwt::scheduler_worker::scan_loaded_scheduler_candidates_for_project_tab(
                latest,
                loaded,
                project_root,
                expected_project_tab_id,
                now,
            );
            if latest.config.enabled {
                latest.set_gui_connected(true);
            }
            if let Some((monitor_owner, observations, dependencies)) = &local_claim_proposal {
                latest.observe_dependency_completions(dependencies);
                prepare_local_scheduler_claim_proposals(
                    latest,
                    loaded,
                    monitor_owner,
                    now,
                    observations,
                );
            }
        }
        if window_snapshot.is_some() {
            latest.reconcile_idle_windows(&idle_settlements, now);
        }
        record_scheduler_scan_failures(latest, now, merge_reconciliation_error.clone(), Vec::new());
        if let Some(error) = &completion_probe_error {
            latest.record_scan_error(now, error);
        }
    };
    // The helper retries short contention and stale snapshots using these
    // observations, without another GitHub enumeration or scheduled tick.
    let commit = prepare_and_persist_scheduler_scan_without_authority_fence(
        &prefs_path,
        &mut monitor,
        prepare,
    );
    if let Err(error) = commit {
        if error.kind() == std::io::ErrorKind::WouldBlock
            && !matches!(
                gwt::load_scheduler_authority_fence(&prefs_path),
                Ok(gwt::SchedulerAuthorityFenceState::Missing)
            )
        {
            return Ok(ScheduledSchedulerScanOutcome::DeferredToLiveDaemon);
        }
        return Err(format!("Issues scheduled scan commit failed: {error}"));
    }

    if let Some((owner, repo)) = local_repo_identity {
        if let Err(error) = execute_local_scheduler_claim_effects(
            &prefs_path,
            project_root,
            &owner,
            &repo,
            &mut monitor,
            issue_client_factory,
            false,
        ) {
            let error_for_commit = error.clone();
            try_rebase_mutate_and_persist_scheduler_state_without_authority_fence(
                &prefs_path,
                &mut monitor,
                |latest| {
                    // A refused sign-in is settled on its own effect. Whatever
                    // is left here is local and says so in its own words.
                    latest.record_scan_error(now, error_for_commit);
                },
            )
            .map_err(|commit_error| {
                format!(
                    "local Issues effect failed ({error}); recording the failure failed: {commit_error}"
                )
            })?;
            tracing::warn!(error = %error, "local Issues claim execution unavailable");
        }
    }

    Ok(ScheduledSchedulerScanOutcome::Applied(Box::new(monitor)))
}

fn scheduler_prefs_need_local_claim_cleanup(prefs: &gwt::SchedulerPrefs) -> bool {
    prefs.pending_effects.iter().any(|effect| {
        matches!(
            effect.payload,
            gwt::SchedulerEffectPayload::ReleaseClaim { .. }
        ) || (effect.state == gwt::SchedulerEffectState::Attempting
            && matches!(
                effect.payload,
                gwt::SchedulerEffectPayload::AcquireClaim { .. }
            ))
    })
}

/// The tasks of a project that wait to start, as the bar at the bottom counts
/// them: the queue of this computer counts too, and a task that started is not
/// in line.
fn tasks_in_line(state: &ProjectRuntimeState, status: &gwt::SchedulerStatusView) -> usize {
    let inbox = state.scheduler_inbox_cache.borrow();
    let started: HashSet<u64> = (inbox.iter().flatten())
        .filter(|item| {
            use gwt::MonitorInboxState::{Launched, Launching};
            matches!(item.state, Launching | Launched)
        })
        .map(|item| item.issue.number)
        .chain(status.active_issue_number)
        .collect();
    let line = status.terminal_queue.iter();
    let waiting = line.filter(|entry| !started.contains(&entry.number));
    status.queue_len.max(waiting.count())
}

impl AppRuntime {
    pub(crate) fn accept_project_completion(&self, mut event: UserEvent) -> Option<UserEvent> {
        while let UserEvent::ProjectCompletion {
            context,
            event: completion,
        } = event
        {
            if !self.project_context_is_current(&context) {
                match *completion {
                    UserEvent::AttachmentPromptReady { operation, .. } => return Some(UserEvent::Dispatch(vec![
                        operation.progress(AttachmentProgressPhase::Failed, Some("Attachment target unavailable. Reload the current UI and try again."))
                    ])),
                    UserEvent::RemoteRuntimeCommandComplete(mut boxed)
                        if matches!(&boxed.kind, RemoteRuntimeCommandKind::AttachmentInput(_)) => {
                            // An outer stale scope cannot certify any physical receipt adoption.
                            boxed.attachment_outcome = None;
                            event = UserEvent::RemoteRuntimeCommandComplete(boxed);
                            continue;
                        }
                    completion => {
                        self.cleanup_stale_project_completion(&completion);
                        return None;
                    }
                }
            }
            event = *completion;
        }
        Some(event)
    }

    pub(crate) fn refresh_project_state(&mut self, tab_id: &str) {
        self.retain_notification_projects();
        let context = self.project_context(tab_id);
        let stale: Vec<ProjectContext> = self
            .project_states
            .values()
            .filter(|state| {
                state.context.tab_id == tab_id && Some(&state.context) != context.as_ref()
            })
            .map(|state| state.context.clone())
            .collect();
        for old in stale {
            // New incarnations can start their own workers immediately. Old
            // scoped completions are rejected before touching these gates.

            self.discard_active_work_projection_for_closed_tab(
                &old.tab_id,
                &old.project_root,
                false,
            );
            self.forget_project_caches(&old.project_root);
        }
        self.project_states.retain(|_, state| {
            state.context.tab_id != tab_id || Some(&state.context) == context.as_ref()
        });
        if let Some(context) = context {
            let saved_pm_session = pm::registered_session(&context.project_root);
            self.project_states
                .entry(context.project_key.clone())
                .or_insert_with(|| ProjectRuntimeState {
                    workspace_state_notice: None,
                    agent_roster_foreground: Arc::new(()),
                    agent_switch_snapshot: None,
                    pm_status_epoch: std::sync::atomic::AtomicU64::new(0),
                    project_owner_health: None,
                    project_owner_connection_id: 0,
                    project_owner_identity: None,
                    project_owner_execution_status: None,
                    owner_inventory_inflight: Default::default(),
                    owner_inventory_rerun: Default::default(),
                    close_project_nonces: HashMap::new(),
                    project_views: Default::default(),
                    pending_pm_launches: Default::default(),
                    failed_pm_windows: Default::default(),
                    saved_pm_session,
                    pm_fallback_restarts: Default::default(),
                    pm_place_looks: Default::default(),
                    pm_start_waits_until: None,
                    pm_to_bring_back: None,
                    startup_pm_wait_until: None,
                    seat_wait: Default::default(),
                    startup_pm_wait_issues: Default::default(),
                    pending_pm_closes: Default::default(),
                    pm_sessions: Default::default(),
                    pm_conversation_reader: Default::default(),
                    pm_words: Default::default(),
                    session_history_reader: Arc::new(Mutex::new(
                        gwt::pm_conversation::PmConversationReader::for_sessions(),
                    )),
                    pm_reports_reader: Default::default(),
                    pm_wake_seen: Default::default(),
                    question_premises: Default::default(),
                    pm_agent_idle_wakes: Default::default(),
                    pending_pm_wakes: Default::default(),
                    signed_out_tasks: Default::default(),
                    pending_pm_worktree_preparations: Default::default(),
                    pending_launch_wizard_materializations: HashMap::new(),
                    scheduler_scheduled_scans_in_flight: HashSet::new(),
                    scheduler_claim_renewals_in_flight: Default::default(),
                    scheduler_status_cache: Default::default(),
                    last_hub_autonomy: Default::default(),
                    scheduler_list_revision: Default::default(),
                    scheduler_status_revision: Default::default(),
                    scheduler_full_status_revision: Default::default(),
                    scheduler_inbox_revision: Default::default(),
                    scheduler_inbox_broadcast_revision: Default::default(),
                    scheduler_inbox_cache: Default::default(),
                    scheduler_list_requests: Default::default(),
                    project_attention_notice: Default::default(),
                    work_merged_branches: HashMap::new(),
                    work_items_cache: Arc::new(Mutex::new(
                        gwt_core::workspace_projection::WorkItemsCache::new(),
                    )),
                    active_work_projection_cache: std::cell::RefCell::new(HashMap::new()),
                    workspace_projection_revision: Default::default(),
                    workspace_projection_requested_revision: Default::default(),
                    workspace_patch_running: Default::default(),
                    workspace_patch_pending: Default::default(),
                    active_work_projection_payload_cache: std::cell::RefCell::new(HashMap::new()),
                    project_index_bootstrap: Default::default(),
                    branch_cleanup_operations: Arc::new(gwt::BranchCleanupOperationStore::new()),
                    context,
                    launch_wizard: None,
                    update_auto_apply: Default::default(),
                    #[cfg(test)]
                    continue_work_outcomes: HashMap::new(),
                });
        }
    }

    /// The owner changed something in an open project. Lists read on demand are
    /// dropped. What a background scan found stays until the next scan
    /// replaces it: nothing would fill it in again before that, so dropping it
    /// on every hook took the merged, cleanup, and PR title marks away.
    fn invalidate_project_snapshots(&mut self, project_root: &Path) {
        self.startup_worktree_inventories
            .retain(|root, _| !same_worktree_path(root, project_root));
        if let Ok(mut cache) = self.knowledge_related_snapshot.lock() {
            cache.evict(project_root);
        }
        if let Ok(mut cache) = self.knowledge_monitor_snapshot.lock() {
            cache.evict(project_root);
        }
    }

    /// Forget everything held for a project whose tab closed or was replaced.
    fn forget_project_caches(&mut self, project_root: &Path) {
        self.invalidate_project_snapshots(project_root);
        self.work_dirty_branches
            .retain(|root, _| !same_worktree_path(root, project_root));
        self.work_live_process_branches
            .retain(|root, _| !same_worktree_path(root, project_root));
        self.work_known_branch_refs
            .retain(|root, _| !same_worktree_path(root, project_root));
        self.work_cleanup_ready_branches
            .retain(|root, _| !same_worktree_path(root, project_root));
        self.work_merge_status_cache
            .borrow_mut()
            .retain(|root, _| !same_worktree_path(root, project_root));
        self.work_tip_subjects
            .retain(|root, _| !same_worktree_path(root, project_root));
        self.work_pr_titles
            .retain(|root, _| !same_worktree_path(root, project_root));
        self.work_ai_summaries
            .retain(|root, _| !same_worktree_path(root, project_root));
        self.work_ai_summaries_due
            .borrow_mut()
            .retain(|root| !same_worktree_path(root, project_root));
        self.last_work_events_ingest
            .borrow_mut()
            .retain(|root, _| !same_worktree_path(root, project_root));
        self.deferred_work_events_ingests
            .borrow_mut()
            .retain(|root| !same_worktree_path(root, project_root));
        self.last_work_pr_titles_scan
            .borrow_mut()
            .retain(|root, _| !same_worktree_path(root, project_root));
        self.local_worktree_branches
            .borrow_mut()
            .retain(|root, _| !same_worktree_path(root, project_root));
    }

    #[cfg(test)]
    pub(crate) fn test_context(&self) -> ProjectContext {
        self.project_context(
            self.active_tab_id
                .as_deref()
                .expect("test fixture selects a project"),
        )
        .expect("test fixture project is open")
    }

    pub(crate) fn project_context_for_root(&self, root: &Path) -> Option<ProjectContext> {
        self.tabs
            .iter()
            .find(|tab| tab.project_root == root)
            .or_else(|| {
                self.tabs
                    .iter()
                    .find(|tab| same_worktree_path(&tab.project_root, root))
            })
            .and_then(|tab| self.project_context(&tab.id))
    }

    pub(crate) fn project_contexts(&self) -> Vec<ProjectContext> {
        self.tabs
            .iter()
            .filter_map(|tab| self.project_context(&tab.id))
            .collect()
    }

    pub(crate) fn project_context(&self, tab_id: &str) -> Option<ProjectContext> {
        let identity = self.project_tab_incarnations.get(tab_id)?;
        Some(ProjectContext {
            tab_id: tab_id.to_string(),
            project_key: identity.project_key.clone(),
            generation: identity.generation,
            project_root: identity.project_root.clone(),
        })
    }

    pub(crate) fn project_context_is_current(&self, context: &ProjectContext) -> bool {
        self.project_context(&context.tab_id).as_ref() == Some(context)
    }

    pub(crate) fn project_state(&self, context: &ProjectContext) -> Option<&ProjectRuntimeState> {
        self.project_states
            .get(&context.project_key)
            .filter(|state| &state.context == context)
    }

    pub(crate) fn project_state_mut(
        &mut self,
        context: &ProjectContext,
    ) -> Option<&mut ProjectRuntimeState> {
        self.project_states
            .get_mut(&context.project_key)
            .filter(|state| &state.context == context)
    }

    pub(crate) fn project_state_for_tab(&self, tab_id: &str) -> Option<&ProjectRuntimeState> {
        // Immediate lookups follow the tab's ProjectKey, including legacy
        // aliases. Captured async contexts still use project_state's exact
        // generation check.
        self.project_states
            .get(self.project_key_for_tab(tab_id)?)
            .filter(|state| self.project_context_is_current(&state.context))
    }

    #[cfg(test)]
    pub(crate) fn project_state_for_tab_mut(
        &mut self,
        tab_id: &str,
    ) -> Option<&mut ProjectRuntimeState> {
        let context = self.project_state_for_tab(tab_id)?.context.clone();
        self.project_state_mut(&context)
    }

    pub(crate) fn project_state_for_root(&self, root: &Path) -> Option<&ProjectRuntimeState> {
        self.project_states
            .values()
            .find(|state| {
                state.context.project_root == root
                    && self.project_context_is_current(&state.context)
            })
            .or_else(|| {
                self.project_states.values().find(|state| {
                    same_worktree_path(&state.context.project_root, root)
                        && self.project_context_is_current(&state.context)
                })
            })
    }

    pub(crate) fn project_state_for_root_mut(
        &mut self,
        root: &Path,
    ) -> Option<&mut ProjectRuntimeState> {
        let context = self.project_state_for_root(root)?.context.clone();
        self.project_state_mut(&context)
    }

    pub(crate) fn set_project_log_router(&mut self, router: gwt_core::logging::ProjectLogRouter) {
        self.log_dir = router.global_log_dir().to_path_buf();
        self.project_log_router = Some(router);
        let tab_ids: Vec<_> = self.tabs.iter().map(|tab| tab.id.clone()).collect();
        for tab_id in tab_ids {
            self.register_project_log_scope(&tab_id);
        }
    }

    pub(crate) fn project_log_scope_for_tab(
        &self,
        tab_id: &str,
    ) -> Option<&gwt_core::logging::ProjectLogScope> {
        self.project_log_scopes.get(tab_id)
    }

    pub(super) fn project_log_scope_for_window(
        &self,
        id: &str,
    ) -> Option<&gwt_core::logging::ProjectLogScope> {
        self.window_lookup
            .get(id)
            .and_then(|address| self.project_log_scope_for_tab(&address.tab_id))
    }

    pub(super) fn enter_window_log_scope(&self, id: &str) -> tracing::span::EnteredSpan {
        self.project_log_scope_for_window(id)
            .map(|scope| scope.enter())
            .unwrap_or_else(|| {
                tracing::trace_span!(target: "gwt_log_scope", parent: None, "machine_runtime_event")
                    .entered()
            })
    }

    pub(super) fn register_project_log_scope(&mut self, tab_id: &str) {
        let Some(router) = self.project_log_router.as_ref() else {
            return;
        };
        let Some(tab) = self.tab(tab_id) else {
            return;
        };
        match router.register_project(&tab.project_root) {
            Ok(scope) => {
                self.project_log_scopes.insert(tab_id.to_string(), scope);
            }
            Err(error) => {
                self.project_log_scopes.remove(tab_id);
                tracing::warn!(target: "gwt::logging", %error, tab_id, "project log registration failed");
            }
        }
    }

    pub(crate) fn project_key_for_tab(
        &self,
        tab_id: &str,
    ) -> Option<&gwt_core::repo_hash::ProjectKey> {
        self.project_tab_incarnations
            .get(tab_id)
            .map(|incarnation| &incarnation.project_key)
    }

    pub(crate) fn project_key_for_window(
        &self,
        window_id: &str,
    ) -> Option<&gwt_core::repo_hash::ProjectKey> {
        let address = self.window_lookup.get(window_id)?;
        self.project_key_for_tab(&address.tab_id)
    }

    pub(crate) fn new(
        proxy: AppEventProxy,
        attachment_uploads: AttachmentUploadStore,
        blocking_tasks: BlockingTaskSpawner,
    ) -> std::io::Result<Self> {
        let _startup_phase = gwt::perf::startup::PhaseTimer::start(
            gwt::perf::startup::StartupPhase::WorkspaceRestore,
        );
        let session_state_path = gwt_core::paths::gwt_session_state_path();
        let launch_dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let log_dir = gwt_core::paths::gwt_logs_dir();
        let legacy_target = resolve_project_target(&launch_dir)
            .unwrap_or_else(|_| fallback_project_target(launch_dir.clone()));
        migrate_legacy_workspace_state(
            &gwt::legacy_workspace_state_path(),
            &session_state_path,
            &legacy_target.project_root,
            legacy_target.kind,
        )?;
        let persisted = gwt::persistence::load_startup_session_state(&session_state_path)?;
        gwt::profile_dispatch::migrate_environment_assignments(
            &gwt_core::paths::gwt_config_path(),
            persisted
                .tabs
                .iter()
                .map(|tab| tab.project_root.as_path())
                .chain(
                    persisted
                        .recent_projects
                        .iter()
                        .map(|project| project.path.as_path()),
                ),
        )
        .map_err(std::io::Error::other)?;
        // Issue #4535 AC-2 / AC-5: one tab per ProjectKey, so every unique
        // project workspace is restored and no two tabs write back the same
        // `~/.gwt/projects/<key>/workspace.json`.
        let legacy_active_tab_id = persisted.legacy_active_tab_id;
        let overall_pm_on = gwt::overall_pm::enabled();
        let recent_projects =
            dedupe_recent_projects(normalize_recent_projects(persisted.recent_projects));
        let (open_projects, gone) =
            set_aside_projects_without_folder(persisted.tabs, &recent_projects);
        let recent_projects = prune_missing_recent_projects(recent_projects, &gone);
        let tabs = collapse_duplicate_session_tabs(
            open_projects
                .into_iter()
                .filter(|tab| overall_pm_on || !gwt::overall_pm::is_home(&tab.project_root))
                .collect(),
            legacy_active_tab_id.as_deref(),
            gwt_core::paths::project_scope_hash,
        )
        .into_iter()
        .map(|tab| {
            let workspace = load_restored_workspace_state(&tab.project_root)?;
            Ok(ProjectTabRuntime::from_persisted(tab, workspace))
        })
        .collect::<std::io::Result<Vec<_>>>()?;
        #[cfg(test)]
        let active_tab_id = normalize_active_tab_id(&tabs, legacy_active_tab_id);
        let (project_tab_incarnations, next_project_incarnation) =
            initial_project_tab_incarnations(&tabs);
        let sessions_dir = gwt_core::paths::gwt_sessions_dir();
        let _ = gwt_agent::reset_runtime_state_dir(&sessions_dir);
        let runtime_namespace_gc =
            gwt::runtime_gc::RuntimeNamespaceGcTask::start(sessions_dir.clone())
                .map_err(
                    |error| tracing::warn!(%error, "runtime namespace GC worker could not start"),
                )
                .ok();
        let launch_wizard_cache = LaunchWizardMemoryCache::load(&sessions_dir);

        let persist_dispatcher =
            Arc::new(persist_dispatcher::PersistDispatcher::new(&blocking_tasks));
        pty_io::initialize_process_window_close_finalizer()?;
        let mut app = Self {
            mobile_host: Default::default(),
            #[cfg(test)]
            test_project_owners: HashMap::new(),
            _runtime_namespace_gc: runtime_namespace_gc,
            tabs,
            #[cfg(test)]
            active_tab_id,
            project_states: initial_project_states(&project_tab_incarnations),
            project_aggregates: HashMap::new(),
            sent_side_list: None,
            sent_standings: HashMap::new(),
            agent_rests: HashMap::new(),
            task_sites: Default::default(),
            notices: Default::default(),
            board_copies_looked_at: Default::default(),
            next_project_aggregate_revision: 0,
            notification_coordinator: Default::default(),
            project_tab_incarnations,
            next_project_incarnation,
            project_navigation_request: 0,
            pending_project_navigation: None,
            project_picker: Default::default(),
            project_route: project_route::ProjectRouteState::at_startup(&recent_projects, &gone),
            recent_projects,
            profile_selections: HashMap::new(),
            profile_config_path: None,
            runtimes: HashMap::new(),
            window_details: HashMap::new(),
            launch_error_terminal_details: HashMap::new(),
            window_lookup: HashMap::new(),
            window_lifecycle_generations: Arc::new(Mutex::new(HashMap::new())),
            board_all_view_windows: HashSet::new(),
            session_state_path,
            log_dir,
            project_log_router: None,
            project_log_scopes: HashMap::new(),
            proxy,
            blocking_tasks,
            hook_doctor_in_flight: Default::default(),
            coalesced_reads: Default::default(),
            agent_maintenance: Default::default(),
            sessions_dir,
            launch_wizard_cache,
            pending_workspace_resume_contexts: HashMap::new(),
            inflight_launches: HashMap::new(),
            permission_check_wizards: HashMap::new(),
            window_launches: HashMap::new(),
            not_resumed: HashMap::new(),
            initial_launch_workers: HashMap::new(),
            project_open_started: None,
            pending_startup_pm_tabs: Vec::new(),
            pending_pm_launch_retry_tabs: Vec::new(),
            pm_tabs_without_a_tool: Vec::new(),
            pms_without_an_answer: Default::default(),
            pending_frontend_ready_snapshots: Vec::new(),
            gui_slice_continue_queued: false,
            deferred_scheduler_launches: None,
            startup_generation_reaper_pending: false,
            startup_worktree_inventories: HashMap::new(),
            update_resume_tab_ids: HashSet::new(),
            update_drain_released_projects: Vec::new(),
            pending_update_resume_notice: None,
            pending_launch_feedback_contexts: HashMap::new(),
            pending_launch_delivery_acks: HashMap::new(),
            pending_launch_completions: HashMap::new(),
            scheduler_launch_deliveries: HashMap::new(),
            scheduler_launch_failure_causes: HashMap::new(),
            scheduler_launch_preparations: HashSet::new(),
            scheduler_launch_attempts: HashMap::new(),
            scheduler_stale_retry_at: HashMap::new(),
            scheduler_cleanup_retries: HashMap::new(),
            scheduler_launch_queue: Vec::new(),
            scheduler_materializer_id: uuid::Uuid::new_v4().to_string(),
            scheduler_fallback_commit_timeout: SCHEDULER_FALLBACK_COMMIT_TIMEOUT,
            scheduler_profile_saves: HashMap::new(),
            scheduler_control_lanes: HashMap::new(),
            runtime_hook_agent_failures_in_flight: HashMap::new(),
            scheduler_provider_auth_probe: gwt::scheduler::provider_auth_state_from_env,
            daemon_supervisor: Arc::new(gwt::daemon_supervisor::DaemonSupervisor::gwtd()),
            pending_continue_work: HashMap::new(),
            pending_fresh_execution_launches: HashMap::new(),
            pending_auto_resume_sources: HashMap::new(),
            pending_startup_restore_log: None,
            pending_restore_summaries: Vec::new(),
            restore_launch_windows: HashMap::new(),
            launch_first_message: Default::default(),
            pending_startup_auto_resume_sessions: Vec::new(),
            startup_admission_session_ids: Default::default(),
            startup_auto_resume_ready_pending: false,
            home_start: Default::default(),
            startup_restore_drain_phase: None,
            active_agent_sessions: HashMap::new(),
            pool_account_logins: HashMap::new(),
            phone_pages: Default::default(),
            decision_answers_sent: HashSet::new(),
            decision_answers_in_flight: HashMap::new(),
            decision_answers_held: HashMap::new(),
            waiting_decisions: Default::default(),
            overall_pm: Default::default(),
            decision_answer_sequence: 0,
            scheduler_review_dispatch_windows: HashSet::new(),
            terminal_close_candidates: HashMap::new(),
            windows_seen_before_a_stop: HashMap::new(),
            terminal_convergence_scan_in_flight: false,
            idle_seats_checked_at: None,
            update_drain_scan_in_flight: false,
            quiet_executions: Default::default(),
            update_hours: Default::default(),
            automatic_update_watch: Default::default(),
            project_marks: Default::default(),
            update_drain_host_blockers: None,
            github_limit: Default::default(),
            github_sign_in: Default::default(),
            github_app_stop: Default::default(),
            terminal_close_grace: std::time::Duration::from_secs(
                gwt_config::agent_config::DEFAULT_TERMINAL_CLOSE_GRACE_SECS,
            ),
            work_known_branch_refs: HashMap::new(),
            work_dirty_branches: HashMap::new(),
            work_live_process_branches: HashMap::new(),
            work_merge_status_cache: std::cell::RefCell::new(HashMap::new()),
            work_merge_scan_queue: Default::default(),
            work_cleanup_ready_branches: HashMap::new(),
            work_tip_subjects: HashMap::new(),
            work_pr_titles: HashMap::new(),
            work_ai_summaries: HashMap::new(),
            session_ledger_cache: Arc::new(Mutex::new(
                crate::session_ledger_cache::SessionLedgerCache::new(),
            )),
            roster_ledger_reads: Arc::default(),
            active_work_projection_refresh: std::cell::RefCell::new(
                ActiveWorkProjectionRefreshBroker::default(),
            ),
            active_work_session_ledger_cache: Arc::new(Mutex::new(
                crate::session_ledger_cache::SessionLedgerCache::new(),
            )),
            last_work_events_ingest: std::cell::RefCell::new(HashMap::new()),
            work_events_ingest_queue: Arc::new(
                crate::work_events_ingest::WorkEventsIngestQueue::default(),
            ),
            deferred_work_events_ingests: Default::default(),
            work_ai_summaries_due: Default::default(),
            last_work_pr_titles_scan: std::cell::RefCell::new(HashMap::new()),
            local_worktree_branches: std::cell::RefCell::new(HashMap::new()),
            window_pty_statuses: HashMap::new(),
            window_output_bytes: HashMap::new(),
            pending_runtime_outputs: HashMap::new(),
            remote_terminal_previews: HashMap::new(),
            window_last_output_at: HashMap::new(),
            window_hook_states: HashMap::new(),
            window_approval_waiting: HashMap::new(),
            approval_settle_epoch: 0,
            recoverable_agent_error_windows: HashSet::new(),
            provider_quota_holds: HashMap::new(),
            provider_quota_candidates: HashMap::new(),
            provider_api_error_holds: HashMap::new(),
            window_early_stops: HashMap::new(),
            released_provider_quota_notices: HashMap::new(),
            provider_usage_accounts: Vec::new(),
            last_agent_activity: HashMap::new(),
            last_scheduler_heartbeat: HashMap::new(),
            agent_capability_issuer: None,
            agent_capability_tokens: HashMap::new(),
            issue_link_cache_dir: gwt_core::paths::gwt_cache_dir(),
            knowledge_related_snapshot: Default::default(),
            knowledge_monitor_snapshot: Default::default(),
            issue_client_factory: default_issue_client_factory(),
            pending_update: None,
            update_check_in_flight: false,
            update_download_in_flight: None,
            update_download_cancel: None,
            update_download_retry: None,
            automatic_update_retry: None,
            pending_update_version_resolutions: Default::default(),
            last_download_manifest: None,
            deferred_update_discovery: None,
            attachment_uploads,
            persist_dispatcher,
            server_url: None,
            usage_refresh: None,
            image_paste_sequence: std::sync::atomic::AtomicU64::new(0),
            agent_backend_probe_generation: 0,
            migrations_running: HashMap::new(),
            agent_backend_latest_probe_generations: HashMap::new(),
        };
        app.rebuild_window_lookup();
        app.remember_restored_projects();
        for context in app.project_contexts() {
            if let Err(error) = app.persist_actual_project_views(&context) {
                tracing::warn!(%error, "Restored Project observation could not be published");
            }
        }
        app.seed_window_pty_statuses();
        app.seed_restored_window_details();
        app.start_agent_auto_update();
        Ok(app)
    }

    /// SPEC-2359 W-15 (FR-386): store the background merged-branch scan
    /// result and rebroadcast the Workspace projection so the "safe to
    /// delete" badge appears. Display-only; never records a close (US-61).
    pub(crate) fn apply_work_merge_status(
        &mut self,
        project_root: &Path,
        merged_branches: HashMap<String, gwt_core::timestamp::UtcTimestamp>,
        cleanup_ready_branches: HashMap<String, String>,
        dirty_branches: HashSet<String>,
        live_process_branches: HashSet<String>,
        known_branch_refs: Option<HashSet<String>>,
    ) -> Vec<OutboundEvent> {
        let Some(state) = self.project_state_for_root_mut(project_root) else {
            return Vec::new();
        };
        let mut unchanged = store_work_scan_value(
            &mut state.work_merged_branches,
            project_root,
            merged_branches,
        );
        // Issue #3611: the same ref snapshot the scan already needed answers
        // Session resumability, keeping Git off the projection hot path. A
        // failed snapshot (`None`) leaves the previous answer in place rather
        // than declaring every branch gone.
        if let Some(known_branch_refs) = known_branch_refs {
            unchanged &= store_work_scan_value(
                &mut self.work_known_branch_refs,
                project_root,
                known_branch_refs,
            );
        }
        unchanged &= store_work_scan_value(
            &mut self.work_cleanup_ready_branches,
            project_root,
            cleanup_ready_branches,
        );
        unchanged &=
            store_work_scan_value(&mut self.work_dirty_branches, project_root, dirty_branches);
        unchanged &= store_work_scan_value(
            &mut self.work_live_process_branches,
            project_root,
            live_process_branches,
        );
        self.refresh_active_work_after_scan("merge_status", project_root, unchanged)
    }

    /// SPEC-2359 W-15 / US-84 and SPEC-3170 FR-077: publish cleanup evidence
    /// off the UI thread. A bulk ref snapshot rejects stale historical rows
    /// before merge/readiness checks, and worktree status is measured only for
    /// recorded merged PRs or branches that are actually cleanup-ready. Sends
    /// an event even when the result is empty so stale cleanup-readiness cache
    /// entries are cleared after a branch receives new changes.
    /// SPEC-2359 W-16 (FR-387): note an ingest attempt for `project_root`;
    /// returns false while the 30s throttle window is still open. Bootstrap
    /// and project-open callers pass `force` to bypass the window.
    pub(crate) fn note_work_events_ingest_attempt(&self, project_root: &Path, force: bool) -> bool {
        let now = std::time::Instant::now();
        let mut last = self.last_work_events_ingest.borrow_mut();
        if !force {
            if let Some(previous) = last.get(project_root) {
                if now.duration_since(*previous) < Duration::from_secs(30) {
                    return false;
                }
            }
        }
        last.insert(project_root.to_path_buf(), now);
        true
    }

    /// SPEC-2359 W-16 (FR-387): run the cross-machine work events ingest on a
    /// background thread, reconcile worktrees in intake → reconcile order,
    /// then hand only prepared cache state back through
    /// [`UserEvent::WorkEventsIngested`].
    pub(crate) fn spawn_work_events_ingest(&self, project_root: PathBuf, force: bool) {
        self.spawn_work_events_ingest_with_inventory(project_root, force, None);
    }

    /// Start what [`Self::spawn_work_events_ingest`] put off, once for all the
    /// times it was asked. What still has to wait is put off again.
    pub(crate) fn start_deferred_work_events_ingests(&self) {
        let deferred = std::mem::take(&mut *self.deferred_work_events_ingests.borrow_mut());
        for project_root in deferred {
            self.spawn_work_events_ingest(project_root, false);
        }
    }

    /// Issue #4378 AC-1: `worktree_inventory` is a listing the caller already
    /// holds. The ingest reads its worktree sources from it and hands it back
    /// through [`UserEvent::WorkEventsIngested`] for the reconcile.
    pub(crate) fn spawn_work_events_ingest_with_inventory(
        &self,
        project_root: PathBuf,
        force: bool,
        worktree_inventory: Option<Arc<Vec<gwt::worktree_inventory::WorktreeEntry>>>,
    ) {
        let project_key = gwt_core::paths::resolve_project_scope(&project_root).hash;
        self.spawn_work_events_ingest_for_project_key(
            project_root,
            project_key,
            force,
            worktree_inventory,
        );
    }

    pub(crate) fn spawn_work_events_ingest_for_project_key(
        &self,
        project_root: PathBuf,
        project_key: gwt_core::repo_hash::ProjectKey,
        force: bool,
        worktree_inventory: Option<Arc<Vec<gwt::worktree_inventory::WorktreeEntry>>>,
    ) {
        if (!force && self.work_events_ingest_queue.rests(&project_key))
            || !self.note_work_events_ingest_attempt(&project_root, force)
        {
            self.deferred_work_events_ingests
                .borrow_mut()
                .insert(project_root);
            return;
        }
        self.deferred_work_events_ingests
            .borrow_mut()
            .remove(&project_root);
        // Issue #3604: bootstrap and project-open are the moments a stale rail
        // summary would actually be noticed, so they reopen the PR-title window
        // that the frequent triggers (tab switch, every launch) must respect.
        if force {
            self.work_ai_summaries_due
                .borrow_mut()
                .insert(project_root.clone());
            self.reopen_work_pr_titles_window(&project_root);
        }
        let Some(context) = self.project_context_for_root(&project_root) else {
            return;
        };
        let Some(mut worker) = self.work_events_ingest_queue.request(context.clone()) else {
            return;
        };
        let proxy = self.proxy.clone();
        // Resolve the home-projection paths on the calling thread: HOME is
        // process-global and parallel unit tests scope it per test
        // (ScopedEnvVar, #3022) — a late resolution inside the worker would
        // race those scopes and write into another test's home.
        let work_items_path = gwt_core::paths::gwt_workspace_work_items_path(&project_key);
        let state_path = gwt_core::paths::gwt_workspace_work_events_intake_state_path(&project_key);
        let projection_path = gwt_core::paths::gwt_workspace_projection_path(&project_key);
        gwt_core::named_thread::spawn("gwt-work-intake", move || {
            let mut context = context;
            let mut project_root = project_root;
            let mut inventory = worktree_inventory;
            loop {
                let (event, unfinished) = Self::prepare_work_events_ingest(
                    project_root.clone(),
                    &work_items_path,
                    &state_path,
                    &projection_path,
                    inventory.as_deref().map(Vec::as_slice),
                );
                if let Some(event) = event {
                    proxy.for_project(context.clone()).send(event);
                }
                let next_context = if unfinished {
                    worker.go_on(context)
                } else if let Some(requested) = worker.finish_pass() {
                    requested
                } else {
                    break;
                };
                // Only the next pass takes a reopened project's context. Old
                // results retain their generation and are rejected as stale.
                project_root = next_context.project_root.clone();
                context = next_context;
                // A coalesced request may have followed a new launch or shard.
                // Re-enumerate instead of reusing the first pass's inventory.
                inventory = None;
            }
        });
    }

    /// Prepare the ingest worker's event synchronously so the tick's Git
    /// process budget can be verified on the executing thread. The flag says
    /// that the pass stopped at its limit and another one must go on.
    fn prepare_work_events_ingest(
        project_root: PathBuf,
        work_items_path: &Path,
        state_path: &Path,
        projection_path: &Path,
        worktree_inventory: Option<&[gwt::worktree_inventory::WorktreeEntry]>,
    ) -> (Option<UserEvent>, bool) {
        // Issue #5116 AC-2: intake and reconcile consume one listing per tick.
        // A failed listing must not look like an authoritative empty inventory
        // or allow either writer to mutate the existing Work projection.
        let listed;
        let worktree_inventory = match worktree_inventory {
            Some(entries) => entries,
            None => {
                listed = match gwt::worktree_inventory::enumerate_worktrees(&project_root, None) {
                    Ok(entries) => entries,
                    Err(error) => {
                        tracing::warn!(%error, "work events ingest: worktree enumeration failed");
                        return (None, false);
                    }
                };
                listed.as_slice()
            }
        };
        // Read per pass, so `[work_history]` takes effect without a restart.
        let engine = gwt_config::Settings::load()
            .map(|settings| settings.work_history.engine)
            .unwrap_or_default();
        let summary = gwt::project_work_events::ingest_project_work_events(
            &project_root,
            work_items_path,
            state_path,
            Some(worktree_inventory),
            engine,
        );
        if let Some(error) = summary.load_error.as_ref() {
            let event = UserEvent::WorkspaceStateLoadFailed {
                project_root,
                error: error.clone(),
            };
            return (Some(event), false);
        }
        // #3065: detection-based repair for the resume owner bleed. Runs
        // after every ingest so re-ingested contaminated logs (from other
        // machines / refs) self-heal; converges to a no-op on clean data.
        let repaired = gwt_core::workspace_projection::repair_resume_owner_bleed_paths(
            work_items_path,
            projection_path,
            gwt_core::timestamp::UtcTimestamp::now(),
        )
        .map(|report| report.changed())
        .unwrap_or_else(|error| {
            tracing::warn!(%error, "resume owner bleed repair failed");
            false
        });
        let reconcile = Self::reconcile_workspace_worktrees_off_event_loop(
            &project_root,
            Some(worktree_inventory),
        );
        let reconciled = reconcile
            .as_ref()
            .is_some_and(|outcome| outcome.backfilled > 0);
        let event = UserEvent::WorkEventsIngested {
            project_root,
            changed: summary.changed() || repaired || reconciled,
            local_branches: reconcile.map(|outcome| outcome.local_branches),
        };
        (Some(event), summary.unfinished)
    }

    /// Event-loop continuation of [`Self::spawn_work_events_ingest`]: commit
    /// prepared branch state, kick background scans, and schedule a projection
    /// refresh when intake/reconcile changed persisted Work state.
    pub(crate) fn handle_work_events_ingested(
        &mut self,
        project_root: PathBuf,
        changed: bool,
        local_branches: Option<std::collections::HashSet<String>>,
    ) -> Vec<OutboundEvent> {
        if let Some(local_branches) = local_branches {
            self.local_worktree_branches
                .borrow_mut()
                .insert(project_root.clone(), local_branches);
        }
        let scan_pr_titles = self.note_work_pr_titles_scan_attempt(&project_root);
        self.spawn_work_merge_status_scan_with_pr_titles(project_root.clone(), scan_pr_titles);
        // The summaries cost a model call: once for each time it is opened.
        if self
            .work_ai_summaries_due
            .borrow_mut()
            .remove(&project_root)
        {
            self.spawn_work_ai_summaries_scan(project_root.clone());
        }
        if changed {
            self.refresh_active_work_projection_for_project_root(&project_root)
        } else {
            Vec::new()
        }
    }

    /// Issue #4378 AC-2: the startup generation reaper finished on the worker.
    pub(crate) fn handle_startup_generation_reaper_completed(&mut self) -> Vec<OutboundEvent> {
        self.startup_generation_reaper_pending = false;
        self.drain_startup_scheduler_launches()
    }

    /// Issue #4804 AC-7: either startup event may arrive first. A current
    /// canvas census is complete only after pending restores are registered
    /// (or refused); waiting for their PTYs is unnecessary.
    fn drain_startup_scheduler_launches(&mut self) -> Vec<OutboundEvent> {
        if self.startup_generation_reaper_pending || self.pending_startup_restore_log.is_some() {
            return Vec::new();
        }
        // A new launch may choose a tool that is being updated, and a refusal
        // would count against its Issue.
        if self.agent_updates_are_running() && self.deferred_scheduler_launches.is_some() {
            self.agent_maintenance.deferred_startup_ready = true;
            return Vec::new();
        }
        let mut events = Vec::new();
        for launch in self.deferred_scheduler_launches.take().unwrap_or_default() {
            events.extend(self.scheduler_launch_request_events(launch));
        }
        events
    }

    /// Bootstrap keeps this queue until canvas restore registration and the
    /// generation reaper finish. Observing daemon events alone must not admit
    /// claims whose window-creation deadline would run during that wait.
    pub(crate) fn scheduler_materializer_ready(&self) -> bool {
        self.deferred_scheduler_launches.is_none()
    }

    /// An agent began or ended work on a branch, so what the last scan said
    /// about it is old. The scan answers from its memo when nothing moved, and
    /// it leaves the PR titles, which cost network, to the project open. That
    /// open also runs the first scan, so before it there is nothing to renew.
    fn rescan_work_branches(&self, project_root: &Path) {
        if !self
            .work_merge_status_cache
            .borrow()
            .contains_key(project_root)
        {
            return;
        }
        self.spawn_work_merge_status_scan_with_pr_titles(project_root.to_path_buf(), false);
        // A fetch may have brought what other computers wrote in the meantime.
        self.spawn_work_events_ingest(project_root.to_path_buf(), false);
    }

    #[cfg(test)]
    pub(crate) fn spawn_work_merge_status_scan(&self, project_root: PathBuf) {
        self.spawn_work_merge_status_scan_with_pr_titles(project_root, false);
    }

    fn spawn_work_merge_status_scan_with_pr_titles(
        &self,
        project_root: PathBuf,
        scan_pr_titles: bool,
    ) {
        let Some(context) = self.project_context_for_root(&project_root) else {
            return;
        };
        let merge_cache = self
            .work_merge_status_cache
            .borrow_mut()
            .entry(project_root.clone())
            .or_default()
            .clone();
        let queue = self.work_merge_scan_queue.clone();
        let Some(mut worker) = queue.request(context.clone(), scan_pr_titles) else {
            return;
        };
        let proxy = self.proxy.clone();
        #[cfg(test)]
        let fixture_home = gwt_core::test_support::gwt_home_override();
        gwt_core::named_thread::spawn("gwt-merge-state", move || {
            #[cfg(test)]
            let _fixture_home = fixture_home
                .as_ref()
                .map(gwt_core::test_support::ScopedGwtHome::set);
            let mut context = context;
            loop {
                let pass_started = std::time::Instant::now();
                let project_root = context.project_root.clone();
                let proxy = proxy.for_project(context.clone());
                let mut merge_cache = merge_cache
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(event) =
                    Self::prepare_work_merge_status_scan(&context, &mut merge_cache)
                {
                    proxy.send(event);
                    // SPEC #3820 P20: once per pass, on the worker thread.
                    gwt::perf::record_route_phase(
                        gwt::perf::PerfRoute::WorkEventsIngest,
                        gwt::perf::WORK_MERGE_STATUS_PHASE,
                        pass_started.elapsed(),
                    );
                }
                if merge_cache.measured {
                    match gwt_git::refs::branch_tip_subjects(&project_root) {
                        Ok(tip_subjects) if !tip_subjects.is_empty() => {
                            proxy.send(UserEvent::WorkTipSubjects {
                                project_root,
                                tip_subjects,
                            });
                        }
                        Err(_) => merge_cache.last_inputs = None,
                        _ => {}
                    }
                }
                drop(merge_cache);
                if queue.take_pr_request(&context) {
                    let pr_titles =
                        gwt_git::pr_status::fetch_pr_titles_by_branch(&context.project_root)
                            .unwrap_or_default();
                    if !pr_titles.is_empty() {
                        proxy.send(UserEvent::WorkPrTitles {
                            project_root: context.project_root.clone(),
                            pr_titles,
                        });
                    }
                }
                let Some(next) = worker.finish_pass() else {
                    break;
                };
                context = next;
            }
        });
    }

    /// Synchronous worker body, also used by the process-budget regression.
    fn prepare_work_merge_status_scan(
        context: &ProjectContext,
        cache: &mut WorkMergeScanCache,
    ) -> Option<UserEvent> {
        let project_root = context.project_root.clone();
        cache.measured = false;
        let Ok(projection) =
            gwt_core::workspace_projection::load_or_synthesize_workspace_work_items(&project_root)
        else {
            return None;
        };
        let mut targets = work_branch_scan_targets(&projection);
        append_workspace_projection_scan_target(&project_root, &mut targets);
        let paths: Vec<PathBuf> = targets
            .iter()
            .flat_map(|target| target.worktree_paths.iter().cloned())
            .collect();
        let revision = cache.inputs.observe(&project_root, &paths);
        let live_process_branches = work_branches_with_live_processes(&targets);
        if let Some(revision) = revision {
            if cache
                .last_inputs
                .as_ref()
                .is_some_and(|(previous, at, destination)| {
                    previous == &targets && *at == revision && destination == context
                })
            {
                if let Some(snapshot) = &cache.snapshot {
                    return Some(snapshot.event(project_root, live_process_branches));
                }
            }
        }
        cache.last_inputs = None;
        cache.measured = true;
        let (inputs, status) = (&cache.inputs, &mut cache.status);
        status.begin_scan(inputs, &project_root);
        let (event, successful) = Self::measure_work_merge_status_scan(
            project_root,
            &mut cache.readiness,
            &targets,
            live_process_branches.clone(),
            |target| {
                let in_use = live_process_branches.contains(&target.branch);
                work_branch_dirty_state(target, |path| {
                    status.dirty(inputs, path, in_use, || worktree_is_dirty(path))
                })
            },
        );
        cache.status.end_scan();
        let settled = successful && cache.status.is_settled();
        if settled && revision.is_some() && revision == cache.inputs.current_revision() {
            cache.snapshot = Some(WorkMergeScanSnapshot::from_event(&event));
            cache.last_inputs = revision.map(|revision| (targets, revision, context.clone()));
        }
        Some(event)
    }

    fn measure_work_merge_status_scan(
        project_root: PathBuf,
        merge_cache: &mut gwt_git::branch::CleanupReadinessCache,
        targets: &[WorkBranchScanTarget],
        live_process_branches: HashSet<String>,
        mut dirty_state: impl FnMut(&WorkBranchScanTarget) -> gwt_core::Result<bool>,
    ) -> (UserEvent, bool) {
        // One ref snapshot replaces the former per-target `rev-parse`
        // probes. Historical Work rows routinely outlive their branches;
        // rejecting those rows in memory prevents hundreds of short-lived
        // Git processes from competing with the GUI and agent PTYs.
        // Issue #3611: it is resolved before the empty-target exit because
        // the projection also consumes it, as the process-free answer to
        // "can this Session's worktree be re-materialized?".
        let tip_times = gwt_git::refs::branch_tip_snapshot(&project_root);
        // A failed snapshot publishes `None`, not an empty set: an empty
        // set would claim every branch is gone and silently strip working
        // Resume controls.
        let known_branch_refs: Option<HashSet<String>> = tip_times
            .as_ref()
            .ok()
            .map(|tip_times| tip_times.keys().cloned().collect());
        if targets.is_empty() {
            let successful = known_branch_refs.is_some();
            return (
                UserEvent::WorkMergeStatus {
                    project_root,
                    merged_branches: HashMap::new(),
                    cleanup_ready_branches: HashMap::new(),
                    dirty_branches: HashSet::new(),
                    live_process_branches: HashSet::new(),
                    known_branch_refs,
                },
                successful,
            );
        }
        // Issue #3629 AC-4: a workspace-home project root is not a git
        // work tree — run the per-branch merge/readiness git work in the
        // resolved repository so it does not fail (or spawn doomed
        // processes) for the nested-bare layout.
        let git_root = gwt_git::worktree::effective_repo_root(&project_root);
        let tip_times = match tip_times {
            Ok(tip_times) => tip_times,
            Err(error) => {
                tracing::warn!(
                    %error,
                    project = %project_root.display(),
                    "work merge ref snapshot failed; publishing fail-closed dirty verdicts"
                );
                return (
                    UserEvent::WorkMergeStatus {
                        project_root,
                        merged_branches: HashMap::new(),
                        cleanup_ready_branches: HashMap::new(),
                        dirty_branches: targets
                            .iter()
                            .filter(|target| !target.worktree_paths.is_empty())
                            .map(|target| target.branch.clone())
                            .collect(),
                        live_process_branches,
                        known_branch_refs,
                    },
                    false,
                );
            }
        };
        let mut merged: Vec<String> = Vec::new();
        let mut cleanup_ready_branches: HashMap<String, String> = HashMap::new();
        let mut dirty_branches = HashSet::new();
        let mut successful = true;
        for target in targets {
            let branch = target.branch.clone();
            let readiness = match merge_cache.base_target(&git_root, &branch, &tip_times) {
                Ok(readiness) => readiness,
                Err(_) => {
                    successful = false;
                    None
                }
            };
            if !work_merge_scan_needs_dirty_check(readiness.as_ref(), target.has_merged_pr) {
                continue;
            }
            let dirty = dirty_state(target).unwrap_or_else(|_| {
                successful = false;
                true
            });
            if dirty {
                dirty_branches.insert(branch);
                continue;
            }
            if let Some(readiness) = readiness {
                let reason = match readiness.reason {
                    gwt_git::branch::CleanupReadinessReason::Merged => {
                        merged.push(branch.clone());
                        gwt_core::workspace_projection::WorkspaceCleanupReason::PrMerged
                    }
                    gwt_git::branch::CleanupReadinessReason::NoChanges => {
                        gwt_core::workspace_projection::WorkspaceCleanupReason::NoChanges
                    }
                };
                cleanup_ready_branches.insert(branch, reason.as_str().to_string());
            }
        }
        // Issue #8121 round 11: verdict stores during the scan are batched
        // in memory; persist them once now that the scan is done.
        gwt_git::branch::flush_cleanup_verdict_cache(&git_root);
        let merged_branches: HashMap<String, gwt_core::timestamp::UtcTimestamp> = merged
            .into_iter()
            .map(|branch| {
                let unix = tip_times
                    .get(&branch)
                    .or_else(|| tip_times.get(&format!("origin/{branch}")))
                    .map(|tip| tip.committer_time);
                let reference = unix
                    .and_then(|seconds| {
                        gwt_core::timestamp::UtcTimestamp::from_timestamp(seconds, 0)
                    })
                    .unwrap_or_else(gwt_core::timestamp::UtcTimestamp::now);
                (branch, reference)
            })
            .collect();
        (
            UserEvent::WorkMergeStatus {
                project_root,
                merged_branches,
                cleanup_ready_branches,
                dirty_branches,
                live_process_branches,
                known_branch_refs,
            },
            successful,
        )
    }

    /// Issue #8121: ask for an Active Work rebuild after a background scan,
    /// unless the scan found nothing new and the projection already shows it.
    /// Even a rebuild that ends in "unchanged" first stats every Session record
    /// and every Work worktree, and it overtakes a build that is running.
    fn refresh_active_work_after_scan(
        &self,
        scan: &'static str,
        project_root: &Path,
        unchanged: bool,
    ) -> Vec<OutboundEvent> {
        let covered = unchanged && self.active_work_projection_covers_inputs(project_root);
        note_work_scan_result(scan, unchanged, !covered);
        if covered {
            return Vec::new();
        }
        self.refresh_active_work_projection_for_project_root(project_root)
    }

    /// SPEC-3075: cache the resolved `branch -> tip commit subject` map and
    /// rebroadcast so the Workspace rail re-renders with the historical summary.
    pub(crate) fn apply_work_tip_subjects(
        &mut self,
        project_root: &Path,
        tip_subjects: HashMap<String, String>,
    ) -> Vec<OutboundEvent> {
        let unchanged =
            store_work_scan_value(&mut self.work_tip_subjects, project_root, tip_subjects);
        self.refresh_active_work_after_scan("tip_subjects", project_root, unchanged)
    }

    /// SPEC-3075: cache the resolved `branch -> PR title` map and rebroadcast so
    /// the Workspace rail re-renders with the PR-title summary (top priority).
    pub(crate) fn apply_work_pr_titles(
        &mut self,
        project_root: &Path,
        pr_titles: HashMap<String, String>,
    ) -> Vec<OutboundEvent> {
        let unchanged = store_work_scan_value(&mut self.work_pr_titles, project_root, pr_titles);
        self.refresh_active_work_after_scan("pr_titles", project_root, unchanged)
    }

    /// SPEC-3075: resolve every branch's PR title off the UI thread in ONE
    /// `gh pr list` call (the GitHub API may paginate), then hand the
    /// `branch -> title` map to the event loop via [`UserEvent::WorkPrTitles`].
    /// The PR title is the human-written purpose of the work — the strongest
    /// "what work was running" signal. Network-dependent: an empty map (offline
    /// / `gh` absent / unauthenticated) leaves the commit-subject fallback in
    /// place. Runs once per project-open, after the events ingest.
    ///
    /// Issue #3604: this is the only *network* leg of the ingest continuation,
    /// and `gh pr list --state all --limit 999` costs up to ten GraphQL
    /// requests. Riding the 30s ingest throttle meant an ordinary GUI session
    /// re-enumerated every PR in the repository twice a minute against a
    /// 5000-point hourly budget, so it now has its own window
    /// ([`WORK_PR_TITLES_SCAN_WINDOW`]).
    /// Let the next PR-title enumeration for `project_root` run immediately,
    /// regardless of when the last one happened.
    pub(crate) fn reopen_work_pr_titles_window(&self, project_root: &Path) {
        self.last_work_pr_titles_scan
            .borrow_mut()
            .remove(project_root);
    }

    pub(crate) fn note_work_pr_titles_scan_attempt(&self, project_root: &Path) -> bool {
        let now = std::time::Instant::now();
        let mut last = self.last_work_pr_titles_scan.borrow_mut();
        if let Some(previous) = last.get(project_root) {
            if now.duration_since(*previous) < WORK_PR_TITLES_SCAN_WINDOW {
                return false;
            }
        }
        last.insert(project_root.to_path_buf(), now);
        true
    }

    /// SPEC-3075 FR-006: cache the AI-polished `branch -> summary` map and
    /// rebroadcast so the Workspace rail re-renders with the cleaned summaries.
    pub(crate) fn apply_work_ai_summaries(
        &mut self,
        project_root: &Path,
        ai_summaries: HashMap<String, String>,
    ) -> Vec<OutboundEvent> {
        let unchanged =
            store_work_scan_value(&mut self.work_ai_summaries, project_root, ai_summaries);
        self.refresh_active_work_after_scan("ai_summaries", project_root, unchanged)
    }

    /// SPEC-3075 FR-006: optional AI polish for the rail summary. Runs off the UI
    /// thread and ONLY when AI is enabled (`summary_enabled` + valid
    /// endpoint/model). For the Workspaces whose best non-AI summary would be
    /// merge/release commit noise, it feeds the structured meta (owner + recent
    /// non-merge commit subjects — never the session transcript) to the AI and
    /// caches a cleaned one-line purpose. Sends [`UserEvent::WorkAiSummaries`]
    /// when anything was produced; silent (no event) when AI is disabled, the
    /// AI call fails, or nothing needed polishing — the non-AI chain then
    /// stands unchanged (fallback always).
    pub(crate) fn spawn_work_ai_summaries_scan(&self, project_root: PathBuf) {
        let ai = gwt_config::Settings::load().unwrap_or_default().ai;
        if !ai.summary_enabled || !ai.is_enabled() {
            return;
        }
        let Some(context) = self.project_context_for_root(&project_root) else {
            return;
        };
        let proxy = self.proxy.for_project(context);
        gwt_core::named_thread::spawn("gwt-work-summary", move || {
            let inputs = build_ai_summary_inputs(&project_root, AI_SUMMARY_BRANCH_CAP);
            if inputs.is_empty() {
                return;
            }
            let Ok(client) =
                gwt_ai::AIClient::new(&ai.endpoint, ai.api_key.as_deref().unwrap_or(""), &ai.model)
            else {
                return;
            };
            let Ok(ai_summaries) = gwt_ai::summarize_work_purposes(&client, &inputs) else {
                return;
            };
            if ai_summaries.is_empty() {
                return;
            }
            proxy.send(UserEvent::WorkAiSummaries {
                project_root,
                ai_summaries,
            });
        });
    }

    /// SPEC-2359 Phase W-15 (FR-379/FR-380/FR-382): reconcile locally existing
    /// worktrees with the persisted Work records. Worktrees without a record
    /// are backfilled (event into the worktree's own `.gwt/work/events.jsonl`
    /// plus the home works projection) so the Workspace list shows the union
    /// of existing worktrees and unclosed records. Errors are logged and
    /// swallowed — reconciliation must never block startup or project open.
    #[cfg(test)]
    pub(crate) fn reconcile_workspace_worktrees(&self, project_root: &Path) {
        self.commit_workspace_worktree_reconcile(
            project_root,
            Self::reconcile_workspace_worktrees_off_event_loop(project_root, None),
        );
    }

    /// Issue #4378 AC-1: the reconcile against a listing the caller holds.
    #[cfg(test)]
    pub(crate) fn reconcile_workspace_worktrees_from(
        &self,
        project_root: &Path,
        entries: &[gwt::worktree_inventory::WorktreeEntry],
    ) {
        self.commit_workspace_worktree_reconcile(
            project_root,
            Self::reconcile_workspace_worktrees_off_event_loop(project_root, Some(entries)),
        );
    }

    #[cfg(test)]
    fn commit_workspace_worktree_reconcile(
        &self,
        project_root: &Path,
        outcome: Option<WorkspaceWorktreeReconcileOutcome>,
    ) {
        let Some(outcome) = outcome else {
            return;
        };
        self.local_worktree_branches
            .borrow_mut()
            .insert(project_root.to_path_buf(), outcome.local_branches);
    }

    /// Issue #3777 AC-3/AC-5: the whole reconcile — enumerate, branch set and
    /// backfill — runs on the ingest worker, so the tao callback only commits
    /// the prepared `local_branches`. `entries` is the listing the caller
    /// already holds (Issue #4378 AC-1); enumerate only when it is absent.
    fn reconcile_workspace_worktrees_off_event_loop(
        project_root: &Path,
        entries: Option<&[gwt::worktree_inventory::WorktreeEntry]>,
    ) -> Option<WorkspaceWorktreeReconcileOutcome> {
        let enumerated;
        let entries = match entries {
            Some(entries) => entries,
            None => {
                enumerated = match gwt::worktree_inventory::enumerate_worktrees(project_root, None)
                {
                    Ok(entries) => entries,
                    Err(error) => {
                        tracing::warn!(
                            "workspace worktree reconcile: enumerate failed for {}: {error}",
                            project_root.display()
                        );
                        return None;
                    }
                };
                enumerated.as_slice()
            }
        };
        // SPEC-2359 W16-3 (FR-390): refresh the local-worktree branch set the
        // remote_only view marking reads (cache lookup only — no git spawn at
        // view time).
        let local_branches: std::collections::HashSet<String> = entries
            .iter()
            .filter_map(|entry| entry.branch.as_deref())
            .map(crate::runtime_support::normalize_branch_name)
            .filter(|branch| !branch.is_empty())
            .collect();
        let sources = gwt::worktree_inventory::worktree_reconcile_sources(entries);
        if sources.is_empty() {
            return Some(WorkspaceWorktreeReconcileOutcome {
                local_branches,
                backfilled: 0,
            });
        }
        let backfilled = match gwt_core::workspace_projection::reconcile_worktree_work_items(
            project_root,
            &sources,
            gwt_core::timestamp::UtcTimestamp::now(),
        ) {
            Ok(count) => {
                if count > 0 {
                    tracing::info!(
                        "workspace worktree reconcile: backfilled {count} worktree(s) for {}",
                        project_root.display()
                    );
                }
                count
            }
            Err(error) => {
                tracing::warn!(
                    "workspace worktree reconcile failed for {}: {error}",
                    project_root.display()
                );
                0
            }
        };
        Some(WorkspaceWorktreeReconcileOutcome {
            local_branches,
            backfilled,
        })
    }

    /// SPEC-2970 FR-009/FR-013: persist the Claude account-usage opt-in and
    /// request an immediate refresh.
    fn set_claude_account_usage_enabled_events(&self, enabled: bool) -> Vec<OutboundEvent> {
        if let Err(error) = gwt_config::Settings::update_global(|settings| {
            settings.usage.claude_account_enabled = enabled;
            Ok(())
        }) {
            tracing::warn!(%error, "failed to persist Claude usage opt-in");
        }
        self.request_usage_refresh_events()
    }

    /// SPEC-2970 FR-022: nudge the background poller to refresh now.
    fn request_usage_refresh_events(&self) -> Vec<OutboundEvent> {
        if let Some(refresh) = &self.usage_refresh {
            refresh.reread();
        }
        Vec::new()
    }

    fn scheduler_project_root_for_window(&self, window_id: &str) -> Option<PathBuf> {
        let address = self.window_lookup.get(window_id)?;
        self.tab(&address.tab_id)
            .map(|tab| tab.project_root.clone())
    }

    fn scheduler_pending_feedback_for_window(
        &self,
        window_id: &str,
        project_root: &Path,
    ) -> Option<&LaunchFeedbackContext> {
        let matches_project = |context: &&LaunchFeedbackContext| {
            context.scheduler_issue_number.is_some()
                && context
                    .scheduler_project_root
                    .as_deref()
                    .is_some_and(|root| same_worktree_path(root, project_root))
        };
        self.pending_launch_feedback_contexts
            .get(window_id)
            .filter(matches_project)
            .or_else(|| {
                let pending = self.pending_fresh_execution_launches.get(window_id)?;
                if !same_worktree_path(&pending.project_root, project_root) {
                    return None;
                }
                pending
                    .launch_feedback_context
                    .as_ref()
                    .filter(matches_project)
                    .filter(|context| context.scheduler_issue_number == Some(pending.owner.number))
            })
    }

    fn scheduler_tab_id_for_project_root(&self, project_root: &Path) -> Option<String> {
        self.tabs
            .iter()
            .find(|tab| same_worktree_path(&tab.project_root, project_root))
            .map(|tab| tab.id.clone())
    }

    #[cfg(test)]
    fn scheduler_issue_number_for_window(
        &self,
        project_root: &Path,
        window_id: &str,
    ) -> Option<u64> {
        self.pending_launch_feedback_contexts
            .get(window_id)
            .and_then(|context| context.scheduler_issue_number)
            .or_else(|| {
                let prefs_path = gwt::scheduler_prefs_path_for_repo_path(project_root);
                let prefs = gwt::load_scheduler_prefs(&prefs_path).ok()?;
                gwt::SchedulerState::with_prefs(gwt::SchedulerConfig::default(), prefs)
                    .launched_window_issue(window_id)
            })
    }

    fn publish_project_scheduler_control(
        &self,
        context: &ProjectContext,
        payload: serde_json::Value,
    ) -> Result<(), gwt::runtime_daemon_events::SchedulerControlPublishError> {
        let project_root = Some(context.project_root.as_path()).ok_or_else(|| {
            gwt::runtime_daemon_events::SchedulerControlPublishError::TransportUnavailable(
                "no active project".to_string(),
            )
        })?;
        self.publish_scheduler_control(project_root, payload)
    }

    fn publish_scheduler_control(
        &self,
        project_root: &Path,
        payload: serde_json::Value,
    ) -> Result<(), gwt::runtime_daemon_events::SchedulerControlPublishError> {
        self.invalidate_scheduler_list(project_root);
        Self::publish_scheduler_control_owned(project_root, payload)
    }

    fn publish_scheduler_control_owned(
        project_root: &Path,
        payload: serde_json::Value,
    ) -> Result<(), gwt::runtime_daemon_events::SchedulerControlPublishError> {
        let payload =
            gwt::runtime_daemon_events::scheduler_payload("control", payload, std::process::id());
        gwt::daemon_publisher::publish_scheduler_control(project_root, payload)
    }

    pub(crate) fn scheduler_launch_completed_delivery_events(
        &mut self,
        project_root: &Path,
        issue_number: u64,
        window_id: &str,
        delivery_id: Option<&str>,
    ) -> Vec<OutboundEvent> {
        self.queue_scheduler_launch_delivery_ack(
            project_root,
            issue_number,
            window_id,
            delivery_id,
            true,
            None,
        )
    }

    pub(crate) fn handle_scheduler_answer_delivery_complete(
        &mut self,
        delivery: SchedulerAnswerDelivery,
    ) -> Vec<OutboundEvent> {
        let current = self
            .runtimes
            .get(&delivery.holder_window_id)
            .is_some_and(|runtime| {
                runtime.owner_pane_id == delivery.owner_pane_id
                    && runtime.incarnation == delivery.runtime_incarnation
                    && runtime.owner_identity == delivery.owner_identity
            })
            && matches!(self.scheduler_launch_deliveries.get(&delivery.local_delivery_key),
                Some(SchedulerLaunchDeliveryState::Materializing { window_id, .. }) if window_id == &delivery.holder_window_id);
        if !current {
            return Vec::new();
        }
        let (level, message) = match delivery.result {
            Err(error) => {
                self.scheduler_launch_deliveries
                    .remove(&delivery.local_delivery_key);
                (
                    "error",
                    format!("The scheduler could not deliver your answer: {error}"),
                )
            }
            Ok(()) if !delivery.submitted => return Vec::new(),
            Ok(()) => {
                if let Some(delivery_id) = delivery.delivery_id {
                    self.scheduler_launch_deliveries.insert(
                        delivery_id,
                        SchedulerLaunchDeliveryState::Launched {
                            window_id: delivery.holder_window_id,
                        },
                    );
                } else {
                    self.scheduler_launch_deliveries
                        .remove(&delivery.local_delivery_key);
                }
                (
                    "info",
                    "Issues submitted the human answer; waiting for the provider receipt".into(),
                )
            }
        };
        self.scheduler_project_notification(
            Some(&delivery.project_root),
            BackendEvent::SchedulerToast {
                host_notice: false,
                notification_transition: None,
                notification_transition_id: None,
                level: level.into(),
                message,
                issue_number: Some(delivery.issue_number),
            },
        )
        .into_iter()
        .collect()
    }

    pub(crate) fn scheduler_launch_failed_events(
        &mut self,
        project_root: Option<&Path>,
        issue_number: u64,
        message: &str,
    ) -> Vec<OutboundEvent> {
        self.scheduler_launch_failed_delivery_events(project_root, issue_number, message, None)
    }

    pub(crate) fn scheduler_launch_failed_delivery_events(
        &mut self,
        project_root: Option<&Path>,
        issue_number: u64,
        message: &str,
        delivery_id: Option<&str>,
    ) -> Vec<OutboundEvent> {
        self.scheduler_launch_failed_delivery_events_with_mode(
            project_root,
            issue_number,
            message,
            delivery_id,
            gwt_agent::SessionMode::Normal,
        )
    }

    pub(crate) fn scheduler_launch_failed_delivery_events_with_mode(
        &mut self,
        project_root: Option<&Path>,
        issue_number: u64,
        message: &str,
        delivery_id: Option<&str>,
        session_mode: gwt_agent::SessionMode,
    ) -> Vec<OutboundEvent> {
        self.scheduler_launch_failed_delivery_committed_events_with_mode(
            project_root,
            issue_number,
            message,
            delivery_id,
            session_mode,
        )
        .0
    }

    /// Issue #3927 (SPEC #3340 FR-048): like
    /// [`Self::scheduler_launch_failed_delivery_events_with_mode`], and
    /// also reports whether the `LaunchFailed` transition was durably
    /// committed (daemon ACK or local exact commit). Only a committed failure
    /// may be followed by the automatic close of the failed pane.
    pub(crate) fn scheduler_launch_failed_delivery_committed_events_with_mode(
        &mut self,
        project_root: Option<&Path>,
        issue_number: u64,
        message: &str,
        delivery_id: Option<&str>,
        session_mode: gwt_agent::SessionMode,
    ) -> (Vec<OutboundEvent>, bool) {
        self.scheduler_launch_failed_delivery_committed_events_with_retryability(
            project_root,
            issue_number,
            message,
            delivery_id,
            session_mode,
            true,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn scheduler_launch_failed_delivery_committed_events_with_retryability(
        &mut self,
        project_root: Option<&Path>,
        issue_number: u64,
        message: &str,
        delivery_id: Option<&str>,
        session_mode: gwt_agent::SessionMode,
        retryable: bool,
    ) -> (Vec<OutboundEvent>, bool) {
        let message = if gwt::scheduler::is_git_https_auth_error(message) {
            gwt::scheduler::git_https_auth_setup_message(message)
        } else {
            message.to_string()
        };
        if let Some(delivery_id) = delivery_id {
            let fresh_execution = self.failed_fresh_execution_monitor_candidate(
                project_root,
                issue_number,
                delivery_id,
            );
            self.scheduler_launch_deliveries.insert(
                delivery_id.to_string(),
                SchedulerLaunchDeliveryState::LaunchFailed {
                    message: message.clone(),
                    session_mode,
                    retryable,
                    fresh_execution,
                },
            );
        }
        let launch_failed = Self::scheduler_launch_failed_payload_with_retryability(
            issue_number,
            &message,
            delivery_id,
            delivery_id.map(|_| self.scheduler_materializer_id.as_str()),
            session_mode,
            retryable,
        );
        let publication = project_root.map_or_else(
            || {
                Err(
                    gwt::runtime_daemon_events::SchedulerControlPublishError::TransportUnavailable(
                        "no owning project is available for launch failure".to_string(),
                    ),
                )
            },
            |project_root| self.publish_scheduler_control(project_root, launch_failed),
        );
        let prepared = Self::prepare_scheduler_launch_failure(
            project_root,
            issue_number,
            &message,
            delivery_id,
            session_mode,
            retryable,
            &self.scheduler_materializer_id,
            self.scheduler_fallback_commit_timeout,
            publication,
        );
        self.apply_scheduler_launch_failure(
            project_root,
            issue_number,
            &message,
            delivery_id,
            prepared,
        )
    }

    fn failed_fresh_execution_monitor_candidate(
        &self,
        project_root: Option<&Path>,
        issue_number: u64,
        delivery_id: &str,
    ) -> Option<(String, Box<gwt_agent::SessionExecutionIdentity>, u64)> {
        if let Some(SchedulerLaunchDeliveryState::LaunchFailed {
            fresh_execution, ..
        }) = self.scheduler_launch_deliveries.get(delivery_id)
        {
            return fresh_execution.clone();
        }
        let project_root = project_root?;
        self.pending_fresh_execution_launches
            .iter()
            .find_map(|(window_id, pending)| {
                let context = pending.launch_feedback_context.as_ref()?;
                let window_generation = self
                    .window_lifecycle_generations
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get(window_id)
                    .copied()?;
                (context.scheduler_launch_binding_issue_number() == Some(issue_number)
                    && context.scheduler_delivery_id.as_deref() == Some(delivery_id)
                    && context.scheduler_autonomous_handoff.is_none()
                    && same_worktree_path(
                        context
                            .scheduler_project_root
                            .as_deref()
                            .unwrap_or(&pending.project_root),
                        project_root,
                    ))
                .then(|| {
                    (
                        window_id.clone(),
                        Box::new(pending.session_identity.clone()),
                        window_generation,
                    )
                })
            })
    }

    pub(super) fn scheduler_launch_failed_payload_with_retryability(
        issue_number: u64,
        message: &str,
        delivery_id: Option<&str>,
        materializer_id: Option<&str>,
        session_mode: gwt_agent::SessionMode,
        retryable: bool,
    ) -> serde_json::Value {
        gwt::project_runtime::runtime_events::scheduler_launch_failed_payload_with_retryability(
            issue_number,
            message,
            delivery_id,
            materializer_id,
            session_mode,
            retryable,
        )
    }

    #[cfg(test)]
    fn scheduler_launch_failed_result_events(
        &mut self,
        issue_number: u64,
        message: &str,
        publication: Result<(), gwt::runtime_daemon_events::SchedulerControlPublishError>,
    ) -> Vec<OutboundEvent> {
        let project_root = self.active_project_root().map(Path::to_path_buf);
        self.scheduler_launch_failed_result_events_with_delivery(
            project_root.as_deref(),
            issue_number,
            message,
            None,
            gwt_agent::SessionMode::Normal,
            publication,
        )
    }

    #[cfg(test)]
    fn scheduler_launch_failed_result_events_with_delivery(
        &mut self,
        project_root: Option<&Path>,
        issue_number: u64,
        message: &str,
        delivery_id: Option<&str>,
        session_mode: gwt_agent::SessionMode,
        publication: Result<(), gwt::runtime_daemon_events::SchedulerControlPublishError>,
    ) -> Vec<OutboundEvent> {
        self.scheduler_launch_failed_result_with_delivery(
            project_root,
            issue_number,
            message,
            delivery_id,
            session_mode,
            publication,
        )
        .0
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn prepare_scheduler_launch_failure(
        project_root: Option<&Path>,
        issue_number: u64,
        message: &str,
        delivery_id: Option<&str>,
        session_mode: gwt_agent::SessionMode,
        retryable: bool,
        materializer_id: &str,
        fallback_timeout: std::time::Duration,
        publication: Result<(), gwt::runtime_daemon_events::SchedulerControlPublishError>,
    ) -> PreparedSchedulerLaunchFailure {
        let failure = retryable
            .then(|| runtime_events::classify_scheduler_failure(message, session_mode))
            .flatten();
        let (monitor, error, committed, retain_delivery) = match publication {
            Ok(()) => (
                None,
                None,
                match &failure {
                    // The daemon only ACKs a typed failure after its exact
                    // source identity committed. A stale delivery is rejected
                    // at the control completion boundary, so no unrelated
                    // FreshRequired state can be mistaken for this result.
                    Some(gwt::SchedulerFailure::ResumeWriterConflict { .. }) => true,
                    // Issue #3616: the launch path never produces one (the
                    // agent must be running to be refused), and the daemon
                    // rejects it, so nothing committed.
                    Some(gwt::SchedulerFailure::ProviderUsageLimit { .. }) => false,
                    Some(gwt::SchedulerFailure::ProviderAuthenticationRequired { .. })
                    | Some(gwt::SchedulerFailure::CodexDirectoryTrustPrompt)
                    | Some(gwt::SchedulerFailure::Termination { .. }) => false,
                    None => delivery_id.is_none_or(|delivery_id| {
                        project_root.is_some_and(|project_root| {
                            Self::scheduler_launch_failure_committed_at(
                                project_root,
                                issue_number,
                                message,
                                delivery_id,
                            )
                        })
                    }),
                },
                false,
            ),
            Err(error) if error.allows_local_fallback() && project_root.is_some() => {
                let project_root = project_root.expect("guarded by is_some");
                match Self::commit_local_scheduler_control_with_timeout(project_root, fallback_timeout, |monitor| {
                    match &failure {
                        Some(gwt::SchedulerFailure::ResumeWriterConflict {
                            holder_window_id,
                        }) => {
                            let Some(delivery_id) = delivery_id else {
                                return SchedulerFailureCommit::Rejected;
                            };
                            scheduler_writer_conflict_commit(
                                monitor.try_requeue_launch_resume_writer_conflict(
                                    issue_number,
                                    delivery_id,
                                    materializer_id,
                                    message.to_string(),
                                    holder_window_id.as_deref(),
                                ),
                                issue_number,
                            )
                        }
                        // Issue #3616: unreachable from the launch path — the
                        // agent must be running to receive a provider refusal.
                        Some(gwt::SchedulerFailure::ProviderUsageLimit { .. }) => {
                            SchedulerFailureCommit::Rejected
                        }
                        Some(gwt::SchedulerFailure::ProviderAuthenticationRequired { .. })
                        | Some(gwt::SchedulerFailure::CodexDirectoryTrustPrompt)
                        | Some(gwt::SchedulerFailure::Termination { .. }) => {
                            SchedulerFailureCommit::Rejected
                        }
                        None => {
                            if monitor.record_launch_failed_delivery_with_retryability(
                                issue_number,
                                message.to_string(),
                                delivery_id,
                                delivery_id.map(|_| materializer_id),
                                retryable,
                            ) {
                                SchedulerFailureCommit::Committed(Some(issue_number))
                            } else {
                                SchedulerFailureCommit::Rejected
                            }
                        }
                    }
                }) {
                    Ok((monitor, SchedulerFailureCommit::Committed(_))) => (
                        Some(monitor),
                        None,
                        true,
                        false,
                    ),
                    Ok((_monitor, SchedulerFailureCommit::Rejected)) => {
                        (None, None, false, false)
                    }
                    Ok((_monitor, SchedulerFailureCommit::AuthorityExhausted)) => (
                        None,
                        Some(gwt::runtime_daemon_events::SchedulerControlPublishError::RecoveryBlocked),
                        false,
                        true,
                    ),
                    Err(local_error) => (None, Some(local_error), false, false),
                }
            }
            Err(error) => (None, Some(error), false, false),
        };
        PreparedSchedulerLaunchFailure {
            session_mode,
            retryable,
            monitor,
            committed,
            retain_delivery: retain_delivery || error.is_some(),
            error,
            status: None,
            defer_wake: false,
        }
    }

    #[cfg(test)]
    fn scheduler_launch_failed_result_with_delivery(
        &mut self,
        project_root: Option<&Path>,
        issue_number: u64,
        message: &str,
        delivery_id: Option<&str>,
        session_mode: gwt_agent::SessionMode,
        publication: Result<(), gwt::runtime_daemon_events::SchedulerControlPublishError>,
    ) -> (Vec<OutboundEvent>, bool) {
        let prepared = Self::prepare_scheduler_launch_failure(
            project_root,
            issue_number,
            message,
            delivery_id,
            session_mode,
            true,
            &self.scheduler_materializer_id,
            self.scheduler_fallback_commit_timeout,
            publication,
        );
        self.apply_scheduler_launch_failure(
            project_root,
            issue_number,
            message,
            delivery_id,
            prepared,
        )
    }

    pub(super) fn apply_scheduler_launch_failure(
        &mut self,
        project_root: Option<&Path>,
        issue_number: u64,
        message: &str,
        delivery_id: Option<&str>,
        prepared: PreparedSchedulerLaunchFailure,
    ) -> (Vec<OutboundEvent>, bool) {
        let PreparedSchedulerLaunchFailure {
            session_mode,
            retryable,
            monitor,
            error,
            committed,
            retain_delivery,
            status,
            defer_wake,
        } = prepared;
        let mut events = monitor
            .map(|monitor| {
                if !defer_wake {
                    return self.scheduler_snapshot_events_for(None, project_root, monitor);
                }
                let mut status = status.expect("worker prepared the Monitor status");
                if let Some(drain) = status.update_drain.as_mut() {
                    // Durable blockers were read on the worker. Refresh only
                    // the GUI-owned panes, which may have changed since enqueue.
                    drain.blocking.retain(|blocker| {
                        !matches!(blocker, gwt::update_drain::UpdateBlocker::ActivePane { .. })
                    });
                    let (panes, _) = self.capture_update_quiescence_inputs();
                    let mut pane_blockers = gwt::update_drain::update_quiescence(
                        &gwt::update_drain::UpdateQuiescenceSnapshot {
                            panes,
                            ..Default::default()
                        },
                    )
                    .err()
                    .unwrap_or_default();
                    pane_blockers.append(&mut drain.blocking);
                    drain.blocking = pane_blockers;
                }
                if let Some(root) = project_root {
                    if let Some(context) = self.project_context_for_root(root) {
                        let proxy = self.proxy.for_project(context);
                        proxy.send(crate::UserEvent::SchedulerDaemonStatus {
                            project_root: root.to_path_buf(),
                            status,
                        });
                        proxy.send(crate::UserEvent::SchedulerDaemonInbox {
                            project_root: root.to_path_buf(),
                            items: monitor.inbox_view_at(
                                &gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
                            ),
                        });
                    }
                }
                Vec::new()
            })
            .unwrap_or_default();
        if let Some(error) = error {
            events.extend(self.scheduler_control_error_events(
                project_root,
                None,
                error,
                "launch-failed",
                Some(issue_number),
            ));
        }
        if committed {
            events.extend(self.scheduler_project_notification(
                project_root,
                BackendEvent::SchedulerLaunchFailed {
                    issue_number,
                    message: message.to_string(),
                },
            ));
            events.extend(self.scheduler_project_notification(
                project_root,
                BackendEvent::SchedulerToast {
                    host_notice: false,
                    notification_transition: None,
                    notification_transition_id: None,
                    level: "error".to_string(),
                    message: message.to_string(),
                    issue_number: Some(issue_number),
                },
            ));
        } else if let Some(delivery_id) = delivery_id {
            if !retain_delivery {
                self.scheduler_launch_deliveries.remove(delivery_id);
            } else {
                let fresh_execution = self.failed_fresh_execution_monitor_candidate(
                    project_root,
                    issue_number,
                    delivery_id,
                );
                self.scheduler_launch_deliveries.insert(
                    delivery_id.to_string(),
                    SchedulerLaunchDeliveryState::LaunchFailed {
                        message: message.to_string(),
                        session_mode,
                        retryable,
                        fresh_execution,
                    },
                );
            }
        }
        (events, committed)
    }

    fn scheduler_launch_failure_committed_at(
        project_root: &Path,
        issue_number: u64,
        message: &str,
        delivery_id: &str,
    ) -> bool {
        let Ok(prefs) =
            gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(project_root))
        else {
            return false;
        };
        !prefs.pending_launch_deliveries.iter().any(|delivery| {
            delivery.issue_number == issue_number && delivery.delivery_id == delivery_id
        }) && (prefs
            .failed_issues
            .iter()
            .any(|failed| failed.issue_number == issue_number && failed.message == message)
            || prefs.autonomous_records.iter().any(|record| {
                record.issue_number == issue_number
                    && record.retry_not_before.is_some()
                    && record.phase == gwt::AutonomousPhase::Idle
                    && record.last_failure_message.as_deref() == Some(message)
            }))
    }

    #[cfg(test)]
    pub(crate) fn scheduler_launch_succeeded_events(
        &mut self,
        project_root: &Path,
        issue_number: u64,
        window_id: &str,
    ) -> Vec<OutboundEvent> {
        self.scheduler_launch_succeeded_delivery_events(project_root, issue_number, window_id, None)
    }

    pub(crate) fn scheduler_launch_succeeded_delivery_events(
        &mut self,
        project_root: &Path,
        issue_number: u64,
        window_id: &str,
        delivery_id: Option<&str>,
    ) -> Vec<OutboundEvent> {
        self.queue_scheduler_launch_delivery_ack(
            project_root,
            issue_number,
            window_id,
            delivery_id,
            false,
            None,
        )
    }

    #[cfg(test)]
    fn scheduler_launch_succeeded_result_events(
        &mut self,
        issue_number: u64,
        window_id: &str,
        publication: Result<(), gwt::runtime_daemon_events::SchedulerControlPublishError>,
    ) -> Vec<OutboundEvent> {
        let project_root = self
            .active_project_root()
            .map(Path::to_path_buf)
            .expect("test runtime must have an active project");
        let stale_window =
            self.scheduler_failed_window_read_only(&project_root, issue_number, window_id);
        self.scheduler_launch_succeeded_result_events_with_stale(
            &project_root,
            issue_number,
            window_id,
            None,
            publication,
            stale_window,
        )
    }

    #[cfg(test)]
    fn scheduler_launch_succeeded_result_events_with_stale(
        &mut self,
        project_root: &Path,
        issue_number: u64,
        window_id: &str,
        delivery_id: Option<&str>,
        publication: Result<(), gwt::runtime_daemon_events::SchedulerControlPublishError>,
        ack_stale_window: Option<String>,
    ) -> Vec<OutboundEvent> {
        let window_id = window_id.to_string();
        // #3165 error-window lifecycle (default mode): when an issue relaunches
        // after a failure, close the stale agent window from the prior attempt so
        // it is replaced rather than left on the canvas. Guard against closing the
        // freshly launched window if it happens to reuse the same id.
        let mut stale_window: Option<String> = None;
        let mut events = match publication {
            Ok(()) => {
                stale_window = ack_stale_window;
                Vec::new()
            }
            Err(error) if error.allows_local_fallback() => {
                match self.commit_local_scheduler_control_for_project(project_root, |monitor| {
                    let stale_window = monitor
                        .prefs()
                        .failed_issues
                        .iter()
                        .find(|failed| failed.issue_number == issue_number)
                        .and_then(|failed| failed.window_id.clone())
                        .filter(|stale| *stale != window_id);
                    let accepted = monitor.complete_active_launch_delivery(
                        issue_number,
                        window_id.clone(),
                        delivery_id,
                    );
                    (stale_window, accepted)
                }) {
                    Ok((monitor, (committed_stale_window, true))) => {
                        stale_window = committed_stale_window;
                        self.scheduler_snapshot_events_for(None, Some(project_root), monitor)
                    }
                    Ok((_monitor, (_committed_stale_window, false))) => Vec::new(),
                    Err(local_error) => self.scheduler_control_error_events(
                        Some(project_root),
                        None,
                        local_error,
                        "launch-succeeded",
                        Some(issue_number),
                    ),
                }
            }
            Err(error) => self.scheduler_control_error_events(
                Some(project_root),
                None,
                error,
                "launch-succeeded",
                Some(issue_number),
            ),
        };
        if let Some(stale) = stale_window {
            events.extend(self.close_window_events(&stale));
        }
        events
    }

    #[cfg(test)]
    fn scheduler_failed_window_read_only(
        &self,
        project_root: &Path,
        issue_number: u64,
        fresh_window_id: &str,
    ) -> Option<String> {
        let prefs =
            gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(project_root))
                .ok()?;
        let mut monitor = test_monitor_with_prefs(gwt::SchedulerConfig::default(), prefs);
        monitor
            .take_failed_window(issue_number)
            .filter(|stale| stale != fresh_window_id)
    }

    #[cfg(test)]
    fn classify_scheduler_termination(
        sessions_dir: &Path,
        session_id: &str,
        incarnation: u64,
        has_exit_receipt: bool,
    ) -> gwt::SchedulerFailureClass {
        use gwt::SchedulerFailureClass::{Agent, Infrastructure, Unknown};
        if !has_exit_receipt {
            return Unknown;
        }
        // The Wizard cache intentionally excludes unsettled genesis launches;
        // its availability cannot determine the producing Session's diagnosis.
        let Ok(session) =
            gwt_agent::Session::load(&sessions_dir.join(format!("{session_id}.toml")))
        else {
            return Unknown;
        };
        let Ok(Some(identity)) = gwt_agent::SessionExecutionIdentity::from_session(&session) else {
            return Unknown;
        };
        let path = gwt_agent::runtime_state_path(sessions_dir, session_id);
        let Ok(runtime) = gwt_agent::SessionRuntimeState::load(&path) else {
            return Unknown;
        };
        if identity.session_id != session_id
            || runtime.execution_identity.as_ref() != Some(&identity)
            || runtime.runtime_incarnation != Some(incarnation)
        {
            return Unknown;
        }
        match gwt_agent::has_unresolved_host_bridge_fault(&path, &runtime) {
            Ok(true) => Infrastructure,
            Ok(false) => Agent,
            Err(_) => Unknown,
        }
    }

    #[cfg(test)]
    fn runtime_hook_agent_failure_identity(
        &self,
        project_root: &Path,
        window_id: &str,
    ) -> Option<RuntimeHookAgentFailureIdentity> {
        let address = self.window_lookup.get(window_id)?;
        let context = self.project_context(&address.tab_id)?;
        if !same_worktree_path(&context.project_root, project_root) {
            return None;
        }
        let window = self
            .tab(&address.tab_id)?
            .workspace
            .window(&address.raw_id)?;
        Some(RuntimeHookAgentFailureIdentity {
            context,
            window_id: window_id.to_string(),
            lifecycle_generation: self
                .window_lifecycle_generations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(window_id)
                .copied(),
            session_id: self
                .active_agent_sessions
                .get(window_id)
                .map(|active| active.session_id.clone())
                .or_else(|| window.session_id.clone()),
            runtime_incarnation: self
                .runtimes
                .get(window_id)
                .map(|runtime| runtime.incarnation),
        })
    }

    #[cfg(test)]
    pub(crate) fn handle_runtime_hook_agent_failure_prepared(
        &mut self,
        prepared: PreparedRuntimeHookAgentFailure,
    ) -> Vec<OutboundEvent> {
        let identity = &prepared.identity;
        if self
            .runtime_hook_agent_failures_in_flight
            .get(&identity.window_id)
            != Some(identity)
        {
            return Vec::new();
        }
        self.runtime_hook_agent_failures_in_flight
            .remove(&identity.window_id);
        if !self.project_context_is_current(&identity.context)
            || self
                .runtime_hook_agent_failure_identity(
                    &identity.context.project_root,
                    &identity.window_id,
                )
                .as_ref()
                != Some(identity)
            || self.window_status(&identity.window_id) != Some(WindowProcessStatus::Error)
        {
            return Vec::new();
        }
        self.apply_scheduler_agent_failure(
            &identity.context.project_root,
            &identity.window_id,
            &prepared.message,
            prepared.issue_number_hint,
            prepared.result,
            prepared.status,
        )
    }

    #[cfg(test)]
    fn scheduler_session_mode_for_window(&self, window_id: &str) -> gwt_agent::SessionMode {
        self.pending_launch_feedback_contexts
            .get(window_id)
            .and_then(|context| context.scheduler_session_mode)
            .or_else(|| {
                let active = self.active_agent_sessions.get(window_id)?;
                self.launch_wizard_cache
                    .session_by_id(&active.session_id)
                    .map(|session| session.session_mode)
            })
            .unwrap_or(gwt_agent::SessionMode::Normal)
    }

    #[cfg(test)]
    fn scheduler_failure_for_window(
        &self,
        window_id: &str,
        message: &str,
        session_mode: gwt_agent::SessionMode,
    ) -> Option<gwt::SchedulerFailure> {
        // Issue #3616: the quota classification was made while the provider's
        // notice was still on screen. The window detail derived from it is
        // written for a human and is not itself a provider notice, so
        // re-classifying the message would lose the reset instant.
        if let Some(failure) = self.provider_quota_holds.get(window_id) {
            return Some(failure.clone());
        }
        let mut failure = runtime_events::classify_scheduler_failure(message, session_mode)
            .filter(|failure| match failure {
                gwt::SchedulerFailure::ProviderUsageLimit { provider, .. } => {
                    gwt::scheduler::usage_provider_for_agent(provider)
                        == self.quota_provider_for_window(window_id)
                }
                _ => true,
            })?;
        if let gwt::SchedulerFailure::ProviderUsageLimit { evidence, .. } = &mut failure {
            let recorded_at = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_millis();
            let mut native_evidence = gwt::SchedulerProviderQuotaHoldEvidence::screen_notice(
                &recorded_at,
                window_id,
                message,
            )
            .with_poller(
                self.pane_agent_id(window_id).as_deref(),
                &self.provider_usage_accounts,
            );
            native_evidence.source = "failure_notice".to_string();
            *evidence = Some(Box::new(native_evidence));
        }
        let gwt::SchedulerFailure::ResumeWriterConflict {
            holder_window_id: None,
        } = failure
        else {
            return Some(failure);
        };
        let source_session_id = self
            .active_agent_sessions
            .get(window_id)
            .map(|active| active.session_id.clone())
            .or_else(|| {
                let address = self.window_lookup.get(window_id)?;
                self.tab(&address.tab_id)?
                    .workspace
                    .window(&address.raw_id)?
                    .session_id
                    .clone()
            });
        let holder_window_id = source_session_id
            .as_deref()
            .and_then(|session_id| self.scheduler_session_by_id(session_id))
            .and_then(|candidate| {
                self.scheduler_native_conversation_holder_excluding(&candidate, Some(window_id))
            });
        Some(gwt::SchedulerFailure::ResumeWriterConflict { holder_window_id })
    }

    #[cfg(test)]
    fn scheduler_agent_failed_from_launch_payload(
        window_id: &str,
        message: &str,
        source: &gwt::runtime_daemon_events::SchedulerAgentFailureSource,
        failure: Option<&gwt::SchedulerFailure>,
    ) -> serde_json::Value {
        gwt::project_runtime::runtime_events::scheduler_agent_failed_from_launch_payload(
            window_id, message, source, failure,
        )
    }

    #[cfg(test)]
    fn scheduler_agent_failed_payload_with_failure(
        window_id: &str,
        message: &str,
        issue_number_hint: Option<u64>,
        failure: Option<&gwt::SchedulerFailure>,
    ) -> serde_json::Value {
        gwt::project_runtime::runtime_events::scheduler_agent_failed_payload_with_failure(
            window_id,
            message,
            issue_number_hint,
            failure,
        )
    }

    #[cfg(test)]
    fn scheduler_agent_failed_result_events(
        &mut self,
        window_id: &str,
        message: &str,
        issue_number_hint: Option<u64>,
        publication: Result<(), gwt::runtime_daemon_events::SchedulerControlPublishError>,
    ) -> Vec<OutboundEvent> {
        let project_root = self
            .scheduler_project_root_for_window(window_id)
            .or_else(|| self.active_project_root().map(Path::to_path_buf));
        let Some(project_root) = project_root else {
            return self.scheduler_control_error_events(
                None,
                None,
                gwt::runtime_daemon_events::SchedulerControlPublishError::TransportUnavailable(
                    "no owning project is available for agent failure".to_string(),
                ),
                "agent-failed",
                issue_number_hint,
            );
        };
        self.scheduler_agent_failed_result_events_for_project(
            &project_root,
            window_id,
            message,
            issue_number_hint,
            self.scheduler_failure_for_window(
                window_id,
                message,
                self.scheduler_session_mode_for_window(window_id),
            ),
            publication,
        )
    }

    #[cfg(test)]
    fn scheduler_agent_failed_result_events_for_project(
        &mut self,
        project_root: &Path,
        window_id: &str,
        message: &str,
        issue_number_hint: Option<u64>,
        failure: Option<gwt::SchedulerFailure>,
        publication: Result<(), gwt::runtime_daemon_events::SchedulerControlPublishError>,
    ) -> Vec<OutboundEvent> {
        let expected_project_tab_id = self.scheduler_tab_id_for_project_root(project_root);
        let prepared = Self::prepare_scheduler_agent_failure(
            project_root,
            expected_project_tab_id.as_deref(),
            window_id,
            message,
            issue_number_hint,
            failure,
            self.scheduler_fallback_commit_timeout,
            publication,
            None,
        );
        self.apply_scheduler_agent_failure(
            project_root,
            window_id,
            message,
            issue_number_hint,
            prepared,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    #[cfg(test)]
    fn prepare_scheduler_agent_failure(
        project_root: &Path,
        expected_project_tab_id: Option<&str>,
        window_id: &str,
        message: &str,
        issue_number_hint: Option<u64>,
        failure: Option<gwt::SchedulerFailure>,
        fallback_timeout: std::time::Duration,
        publication: Result<(), gwt::runtime_daemon_events::SchedulerControlPublishError>,
        source: Option<RuntimeHookAgentFailureSource>,
    ) -> PreparedSchedulerAgentFailure {
        match publication {
            Ok(()) => PreparedSchedulerAgentFailure::Committed {
                monitor: gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(
                    project_root,
                ))
                .ok()
                .map(|prefs| {
                    Box::new(gwt::SchedulerState::with_prefs(
                        gwt::SchedulerConfig::default(),
                        prefs,
                    ))
                }),
                issue_number: issue_number_hint,
                emit_local_snapshot: false,
            },
            Err(error) if error.allows_local_fallback() => {
                let _scan_deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
                    // test-hygiene: allow-wall-clock-deadline Bounds the legacy adapter's real Git/cache scan; exact source and claim checks determine the result.
                    std::time::Instant::now() + std::time::Duration::from_secs(60),
                );
                let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds();
                let loaded =
                    match gwt::scheduler_worker::github_remote_owner_and_repo(project_root) {
                        Ok((owner, repo)) => gwt::scheduler_worker::load_open_scheduler_candidates_for_repo_path_with_provenance(
                            project_root,
                            &owner,
                            &repo,
                        ),
                        Err(error) => Err(error.to_string()),
                    };
                match Self::commit_local_scheduler_control_with_timeout(
                    project_root,
                    fallback_timeout,
                    |monitor| {
                        if source
                            .as_ref()
                            .is_some_and(|source| !source.is_current(Some(monitor)))
                        {
                            return SchedulerFailureCommit::Rejected;
                        }
                        if matches!(failure, None | Some(gwt::SchedulerFailure::Termination { .. })) {
                            match loaded {
                                Ok(loaded) => {
                                    gwt::scheduler_worker::scan_loaded_scheduler_candidates_for_project_tab(
                                        monitor,
                                        &loaded,
                                        project_root,
                                        expected_project_tab_id,
                                        &now,
                                    );
                                }
                                Err(error) => monitor.record_scan_error(&now, error),
                            }
                        }
                        #[cfg(test)]
                        run_agent_dispatch_test_hook(&RUNTIME_HOOK_AGENT_FAILURE_AFTER_SCAN_TEST_HOOK);
                        // Serialize only the final comparison and pure failure mutation
                        // with window registration. Candidate scans and prefs I/O never
                        // run while the lifecycle generation mutex is held.
                        let source_generations = source.as_ref().map(|source| {
                            source
                                .generations
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                        });
                        if source
                            .as_ref()
                            .zip(source_generations.as_deref())
                            .is_some_and(|(source, generations)| {
                                !source.generation_matches(generations)
                                    || !source.launch_matches(monitor)
                            })
                        {
                            return SchedulerFailureCommit::Rejected;
                        }
                        let issue_number = issue_number_hint.or_else(|| {
                            source
                                .is_none()
                                .then(|| monitor.launched_window_issue(window_id))
                                .flatten()
                        });
                        let commit = match &failure {
                            Some(gwt::SchedulerFailure::ResumeWriterConflict {
                                holder_window_id,
                            }) => {
                                let Some(issue_number) = issue_number else {
                                    return SchedulerFailureCommit::Rejected;
                                };
                                scheduler_writer_conflict_commit(
                                    monitor.try_requeue_agent_resume_writer_conflict(
                                        issue_number,
                                        window_id,
                                        message.to_string(),
                                        holder_window_id.as_deref(),
                                    ),
                                    issue_number,
                                )
                            }
                            // Issue #3616: same hold the daemon applies, so a
                            // quota block is not silently downgraded to a
                            // terminal agent failure when the daemon is down.
                            Some(gwt::SchedulerFailure::ProviderUsageLimit {
                                provider,
                                resets_at,
                                evidence,
                            }) => {
                                let Some(issue_number) = issue_number else {
                                    return SchedulerFailureCommit::Rejected;
                                };
                                match monitor.try_hold_provider_usage_limit(
                                    issue_number,
                                    window_id,
                                    provider,
                                    message.to_string(),
                                    resets_at.as_deref(),
                                    evidence.as_deref().cloned(),
                                    &now,
                                ) {
                                    gwt::SchedulerProviderUsageLimitOutcome::Held => {
                                        SchedulerFailureCommit::Committed(Some(issue_number))
                                    }
                                    gwt::SchedulerProviderUsageLimitOutcome::Rejected => {
                                        SchedulerFailureCommit::Rejected
                                    }
                                }
                            }
                            Some(gwt::SchedulerFailure::ProviderAuthenticationRequired { provider, lost }) => {
                                let Some(issue_number) = issue_number
                                    .or_else(|| monitor.review_window_issue(window_id))
                                else {
                                    return SchedulerFailureCommit::Rejected;
                                };
                                if monitor.try_escalate_lost_sign_in(issue_number, window_id, provider, lost.as_ref(), &now) {
                                    SchedulerFailureCommit::Committed(Some(issue_number))
                                } else {
                                    SchedulerFailureCommit::Rejected
                                }
                            }
                            Some(gwt::SchedulerFailure::CodexDirectoryTrustPrompt) => {
                                let Some(issue_number) = issue_number else {
                                    return SchedulerFailureCommit::Rejected;
                                };
                                if monitor.try_escalate_codex_directory_trust_prompt(
                                    issue_number,
                                    window_id,
                                    message.to_string(),
                                ) {
                                    SchedulerFailureCommit::Committed(Some(issue_number))
                                } else {
                                    SchedulerFailureCommit::Rejected
                                }
                            }
                            Some(gwt::SchedulerFailure::Termination { .. }) | None => {
                                let classification = match &failure {
                                    Some(gwt::SchedulerFailure::Termination { classification }) => *classification,
                                    _ => gwt::SchedulerFailureClass::Unknown,
                                };
                                if let Some(issue_number) = issue_number {
                                    monitor.record_agent_window_issue_failed_classified(issue_number, window_id, message.to_string(), classification);
                                }
                                SchedulerFailureCommit::Committed(issue_number)
                            }
                        };
                        if commit == SchedulerFailureCommit::Committed(None)
                            && matches!(failure, None | Some(gwt::SchedulerFailure::Termination { .. }))
                        {
                            monitor.record_scan_error(
                                &now,
                                format!(
                                    "agent window {window_id} failed but no monitored Issue mapping was found: {message}"
                                ),
                            );
                        }
                        drop(source_generations);
                        commit
                    }
                ) {
                    Ok((monitor, SchedulerFailureCommit::Committed(issue_number))) => {
                        PreparedSchedulerAgentFailure::Committed {
                            monitor: Some(Box::new(monitor)),
                            issue_number,
                            emit_local_snapshot: true,
                        }
                    }
                    Ok((_monitor, SchedulerFailureCommit::Rejected)) => PreparedSchedulerAgentFailure::Rejected,
                    Ok((_monitor, SchedulerFailureCommit::AuthorityExhausted)) => PreparedSchedulerAgentFailure::Error(
                            gwt::runtime_daemon_events::SchedulerControlPublishError::RecoveryBlocked,
                        ),
                    Err(local_error) => PreparedSchedulerAgentFailure::Error(local_error),
                }
            }
            Err(gwt::runtime_daemon_events::SchedulerControlPublishError::Rejected(_))
                if matches!(
                    failure,
                    Some(gwt::SchedulerFailure::ProviderAuthenticationRequired { .. })
                        | Some(gwt::SchedulerFailure::CodexDirectoryTrustPrompt)
                ) =>
            {
                PreparedSchedulerAgentFailure::Rejected
            }
            Err(error) => PreparedSchedulerAgentFailure::Error(error),
        }
    }

    #[allow(clippy::too_many_arguments)]
    #[cfg(test)]
    fn apply_scheduler_agent_failure(
        &mut self,
        project_root: &Path,
        window_id: &str,
        message: &str,
        issue_number_hint: Option<u64>,
        prepared: PreparedSchedulerAgentFailure,
        status: Option<Box<gwt::SchedulerStatusView>>,
    ) -> Vec<OutboundEvent> {
        match prepared {
            PreparedSchedulerAgentFailure::Committed {
                monitor,
                issue_number,
                emit_local_snapshot,
            } => self.finalize_scheduler_agent_failed_events(
                project_root,
                window_id,
                message,
                issue_number,
                monitor.map(|monitor| *monitor),
                emit_local_snapshot,
                status,
            ),
            PreparedSchedulerAgentFailure::Rejected => Vec::new(),
            PreparedSchedulerAgentFailure::Error(error) => self.scheduler_control_error_events(
                Some(project_root),
                None,
                error,
                "agent-failed",
                issue_number_hint,
            ),
        }
    }

    #[allow(clippy::too_many_arguments)]
    #[cfg(test)]
    fn finalize_scheduler_agent_failed_events(
        &mut self,
        project_root: &Path,
        window_id: &str,
        message: &str,
        issue_number_hint: Option<u64>,
        monitor: Option<gwt::SchedulerState>,
        emit_local_snapshot: bool,
        prepared_status: Option<Box<gwt::SchedulerStatusView>>,
    ) -> Vec<OutboundEvent> {
        let prefs = monitor.as_ref().map(gwt::SchedulerState::prefs);
        let feedback_issue_number = self
            .scheduler_pending_feedback_for_window(window_id, project_root)
            .and_then(|context| context.scheduler_issue_number);
        let issue_number = issue_number_hint.or(feedback_issue_number).or_else(|| {
            prefs.as_ref().and_then(|prefs| {
                prefs.failed_issues.iter().find_map(|failed| {
                    (failed.window_id.as_deref() == Some(window_id)).then_some(failed.issue_number)
                })
            })
        });
        let autoclose_failed_window = issue_number.is_some_and(|issue_number| {
            // Issue #5071 AC-9: a committed Monitor bootstrap failure must not
            // leave a pane behind for the next launch, including default mode.
            // Exact window ownership keeps unrelated manual diagnostics intact.
            let monitor_owned_window = feedback_issue_number == Some(issue_number)
                || prefs.as_ref().is_some_and(|prefs| {
                    prefs.launched_issues.iter().any(|launched| {
                        launched.issue_number == issue_number && launched.window_id == window_id
                    }) || prefs.failed_issues.iter().any(|failed| {
                        failed.issue_number == issue_number
                            && failed.window_id.as_deref() == Some(window_id)
                    })
                });
            // The same failure finalizer also receives notices from live
            // quota/trust-blocked panes and hook errors without a child exit.
            let runtime_exited = self
                .runtimes
                .get(window_id)
                .is_none_or(|runtime| runtime.exit_confirmed);
            (monitor_owned_window && runtime_exited)
                || prefs.as_ref().is_some_and(|prefs| {
                    prefs.autonomous_mode
                        && prefs
                            .autonomous_records
                            .iter()
                            .any(|record| record.issue_number == issue_number)
                })
        });
        self.pending_launch_feedback_contexts.remove(window_id);
        let mut events = if emit_local_snapshot {
            monitor
                .map(|monitor| {
                    if let Some(mut status) = prepared_status {
                        if let Some(drain) = status.update_drain.as_mut() {
                            drain.blocking.retain(|blocker| {
                                !matches!(
                                    blocker,
                                    gwt::update_drain::UpdateBlocker::ActivePane { .. }
                                )
                            });
                            let (panes, _) = self.capture_update_quiescence_inputs();
                            let mut blockers = gwt::update_drain::update_quiescence(
                                &gwt::update_drain::UpdateQuiescenceSnapshot {
                                    panes,
                                    ..Default::default()
                                },
                            )
                            .err()
                            .unwrap_or_default();
                            blockers.append(&mut drain.blocking);
                            drain.blocking = blockers;
                        }
                        if let Some(context) = self.project_context_for_root(project_root) {
                            let proxy = self.proxy.for_project(context);
                            proxy.send(UserEvent::SchedulerDaemonStatus {
                                project_root: project_root.to_path_buf(),
                                status,
                            });
                            proxy.send(UserEvent::SchedulerDaemonInbox {
                                project_root: project_root.to_path_buf(),
                                items: monitor.inbox_view_at(
                                    &gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
                                ),
                            });
                        }
                        Vec::new()
                    } else {
                        self.scheduler_snapshot_events_for(None, Some(project_root), monitor)
                    }
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        events.extend(self.scheduler_project_notification(
            Some(project_root),
            BackendEvent::SchedulerToast {
                host_notice: false,
                notification_transition: None,
                notification_transition_id: None,
                level: "error".to_string(),
                message: message.to_string(),
                issue_number,
            },
        ));
        if autoclose_failed_window {
            events.extend(self.close_window_after_scheduler_finalize_events(window_id));
        }
        events
    }

    /// SPEC #3200 T-045/FR-025: a monitored autonomous agent showed liveness
    /// (a runtime status change). Best-effort refresh of the daemon's
    /// stuck-detection window for the mapped issue. No-op for non-monitor windows.
    /// SPEC-3431 FR-068: the last recorded activity for `window_id`.
    #[cfg(test)]
    pub(crate) fn last_agent_activity_for_test(
        &self,
        window_id: &str,
    ) -> Option<gwt_core::timestamp::UtcTimestamp> {
        self.last_agent_activity.get(window_id).copied()
    }

    /// SPEC-3431 FR-068: minimum gap between heartbeat publications for one
    /// window. Hooks arrive per tool call, which is far more often than a
    /// stall check needs, and each publication is a daemon control round trip.
    #[cfg(test)]
    const HEARTBEAT_THROTTLE_SECS: i64 = 60;

    /// Record one activity arrival for `window_id` at `now` and report whether
    /// the throttle lets a heartbeat out for it.
    ///
    /// Activity is recorded before deciding: it is a fact about the window,
    /// independent of whether this window is currently bound to a monitored
    /// issue. Binding can be established later (or lost), and a gap in the
    /// local clock would then read as a stall that never happened. The throttle
    /// itself counts from the last heartbeat let out (Issue #4608) — counting
    /// from the last arrival never published again for an agent whose hooks
    /// arrive less than a minute apart.
    #[cfg(test)]
    pub(crate) fn take_scheduler_heartbeat_slot(
        &mut self,
        window_id: &str,
        now: gwt_core::timestamp::UtcTimestamp,
    ) -> bool {
        self.last_agent_activity.insert(window_id.to_string(), now);
        let recently_published = self
            .last_scheduler_heartbeat
            .get(window_id)
            .is_some_and(|last| (now - *last).whole_seconds() < Self::HEARTBEAT_THROTTLE_SECS);
        if recently_published {
            return false;
        }
        self.last_scheduler_heartbeat
            .insert(window_id.to_string(), now);
        true
    }

    /// One or more agent windows were closed (single window close or whole
    /// project tab close). For any window that was an Issues launched
    /// window, return its Issue to pending (`Queued`) and free the active slot —
    /// never a fabricated completion. Cheaply gated so non-monitor window
    /// closes do not trigger a scan.
    #[cfg(test)]
    pub(crate) fn scheduler_windows_closed_events(
        &mut self,
        project_root: &Path,
        window_ids: &[String],
    ) -> Vec<OutboundEvent> {
        let monitor_targets = {
            let prefs_path = gwt::scheduler_prefs_path_for_repo_path(project_root);
            match gwt::load_scheduler_prefs(&prefs_path) {
                Ok(prefs) => {
                    let monitor = test_monitor_with_prefs(gwt::SchedulerConfig::default(), prefs);
                    window_ids
                        .iter()
                        .filter_map(|window_id| {
                            let issue_number = monitor.launched_window_issue(window_id)?;
                            Some(gwt::SchedulerStopTarget {
                                issue_number,
                                claim_id: monitor.live_claim_id(issue_number),
                                delivery_id: monitor.pending_launch_delivery_id(issue_number),
                                window_id: Some(window_id.clone()),
                            })
                        })
                        .collect()
                }
                Err(_) => Vec::new(),
            }
        };
        if monitor_targets.is_empty() {
            return Vec::new();
        }
        self.scheduler_release_closed_windows(project_root, monitor_targets)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn handle_window_close_finalized(
        &mut self,
        window_id: &str,
        project_root: Option<&Path>,
        closing_session_id: Option<&str>,
        pm_close: bool,
        pm_deregistered: bool,
        pm_status: Option<BackendEvent>,
        monitor_result: WindowCloseMonitorResult,
    ) -> Vec<OutboundEvent> {
        let mut events = Vec::new();
        if let Some(project_root) = project_root {
            if pm_close {
                if let Some(state) = self.project_state_for_root_mut(project_root) {
                    if let Some(count) = state.pending_pm_closes.get_mut(project_root) {
                        *count = count.saturating_sub(1);
                        if *count == 0 {
                            state.pending_pm_closes.remove(project_root);
                        }
                    }
                }
            }
            if pm_deregistered
                && closing_session_id.is_some()
                && self.pm_session_for_root(project_root).map(String::as_str) == closing_session_id
            {
                self.sync_pm_session_cache(project_root, None);
            }
        }
        let window_id_reused = self.window_lookup.contains_key(window_id);
        let pm_completion_is_current = project_root.is_none_or(|project_root| {
            self.pm_session_for_root(project_root)
                .is_none_or(|current| Some(current.as_str()) == closing_session_id)
        });
        let owner = project_root.and_then(|root| self.project_context_for_root(root));
        if !window_id_reused && pm_completion_is_current {
            if let (Some(mut pm_status), Some(context)) = (pm_status, owner.as_ref()) {
                self.project_pm_starting(context, &mut pm_status);
                events.push(OutboundEvent::project(
                    context.project_key.clone(),
                    pm_status,
                ));
            }
        }
        match monitor_result {
            WindowCloseMonitorResult::Noop => {
                if let Some(context) = owner
                    .as_ref()
                    .filter(|_| !window_id_reused && closing_session_id.is_some())
                {
                    // Accepted GUI close already removed the native event's alias.
                    // Reobserve after its exact close ACK; do not retime cached proof.
                    self.schedule_runtime_hook_active_work_projection_refresh(
                        &context.project_root,
                        "window_close_finalized",
                        "closed",
                    );
                }
            }
            WindowCloseMonitorResult::Failed(failure) => {
                tracing::warn!(
                    window_id,
                    stage = failure.stage,
                    process_may_remain = failure.process_may_remain,
                    error = %failure.error,
                    operation = "window-closed",
                    "Issues close finalizer failed"
                );
                if let Some(context) = owner.as_ref() {
                    events.push(
                        OutboundEvent::project(
                            context.project_key.clone(),
                            BackendEvent::SchedulerToast {
                                host_notice: false,
                                notification_transition: None,
                                notification_transition_id: None,
                                level: "error".to_string(),
                                message: failure.message(),
                                issue_number: failure.window.issue_number,
                            },
                        )
                        .with_error_project_root(&context.project_root),
                    );
                }
            }
        }
        events
    }

    /// Issue #3627: release launches whose agent window no longer exists.
    ///
    /// Slot release was driven exclusively by PTY exit events, so a window that
    /// disappeared without one — an app restart, a crash, an error pane reaped
    /// outside `close_window_events` — kept its `max_active` slot forever.
    /// Nothing else reclaimed it either: `expire_stale_unbound_launches` only
    /// covers claims that were never bound to a window, and
    /// `recover_stuck_autonomous` returns early unless autonomous mode is on.
    /// A human-gated deployment therefore sat with every slot held by an agent
    /// that had been gone for over a day, and the queue behind it never moved.
    ///
    /// The tab's canvas is the store that issues these window ids, so its
    /// contents are the authority on whether a window still exists. Consulting
    /// it costs nothing, needs no new protocol, and — unlike a pid probe —
    /// cannot be fooled by pid reuse. The release itself reuses the existing
    /// `window_closed` control, which is the same accounting a manual close
    /// performs: the Issue returns to `Queued` under the usual attempt budget
    /// and backoff, never a fabricated completion.
    #[cfg(test)]
    fn scheduler_release_closed_windows(
        &mut self,
        project_root: &Path,
        targets: Vec<gwt::SchedulerStopTarget>,
    ) -> Vec<OutboundEvent> {
        let mut events = Vec::new();
        for target in targets {
            let window_id = target.window_id.as_deref().unwrap_or_default().to_string();
            let publication = self.publish_scheduler_control(
                project_root,
                serde_json::json!({
                    "window_closed": {
                        "window_id": window_id,
                        "issue_number": target.issue_number,
                        "claim_id": target.claim_id.as_deref(),
                        "delivery_id": target.delivery_id.as_deref(),
                    }
                }),
            );
            events.extend(self.scheduler_window_closed_result_events_for_project(
                project_root,
                &target,
                publication,
            ));
        }
        events
    }

    #[cfg(test)]
    fn scheduler_window_closed_result_events(
        &mut self,
        window_id: &str,
        publication: Result<(), gwt::runtime_daemon_events::SchedulerControlPublishError>,
    ) -> Vec<OutboundEvent> {
        let project_root = self
            .scheduler_project_root_for_window(window_id)
            .or_else(|| self.active_project_root().map(Path::to_path_buf));
        let Some(project_root) = project_root else {
            return self.scheduler_control_error_events(
                None,
                None,
                gwt::runtime_daemon_events::SchedulerControlPublishError::TransportUnavailable(
                    "no owning project is available for window close".to_string(),
                ),
                "window-closed",
                None,
            );
        };
        self.scheduler_window_closed_result_events_for_project(
            &project_root,
            &gwt::SchedulerStopTarget {
                issue_number: 0,
                claim_id: None,
                delivery_id: None,
                window_id: Some(window_id.to_string()),
            },
            publication,
        )
    }

    #[cfg(test)]
    fn scheduler_window_closed_result_events_for_project(
        &mut self,
        project_root: &Path,
        target: &gwt::SchedulerStopTarget,
        publication: Result<(), gwt::runtime_daemon_events::SchedulerControlPublishError>,
    ) -> Vec<OutboundEvent> {
        match publication {
            Ok(()) => Vec::new(),
            Err(error) if error.allows_local_fallback() => {
                match self.commit_local_scheduler_control_for_project(project_root, |monitor| {
                    monitor.requeue_exact_window(target);
                }) {
                    Ok((monitor, ())) => {
                        self.scheduler_snapshot_events_for(None, Some(project_root), monitor)
                    }
                    Err(local_error) => self.scheduler_control_error_events(
                        Some(project_root),
                        None,
                        local_error,
                        "window-closed",
                        None,
                    ),
                }
            }
            Err(error) => self.scheduler_control_error_events(
                Some(project_root),
                None,
                error,
                "window-closed",
                None,
            ),
        }
    }

    fn local_scheduler_events_for(
        &mut self,
        context: &ProjectContext,
        client_id: Option<&str>,
        apply: impl FnOnce(&mut gwt::SchedulerState),
    ) -> Vec<OutboundEvent> {
        let mut events = self.local_scheduler_events_with_policy(
            context,
            client_id,
            SchedulerScanPolicy::CacheOnly,
            apply,
        );
        let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
        let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&context.project_root);
        let window_snapshot = self.scheduler_window_snapshot_for_tab(&context.tab_id, &now);
        match self.enqueue_scheduler_scan_worker(
            &context.project_root,
            &prefs_path,
            &context.tab_id,
            &now,
            Vec::new(),
            window_snapshot,
        ) {
            Ok(()) | Err(SchedulerScanEnqueueError::AlreadyInFlight) => {}
            Err(SchedulerScanEnqueueError::WorkerUnavailable(error)) => {
                events.extend(self.scheduler_project_notification(
                    Some(&context.project_root),
                    BackendEvent::SchedulerToast {
                        host_notice: false,
                        notification_transition: None,
                        notification_transition_id: None,
                        level: "error".to_string(),
                        message: format!("Issues scheduled worker could not start: {error}"),
                        issue_number: None,
                    },
                ));
            }
        }
        events
    }

    /// Issue #7758: the daemon ACKs a control only after its durable commit,
    /// which can outlast the GUI hot-path budget. One lane per project keeps
    /// the commands in order and each is sent exactly once.
    fn enqueue_scheduler_lane_control(
        &mut self,
        context: &ProjectContext,
        client_id: ClientId,
        control: SchedulerLaneControl,
    ) -> Vec<OutboundEvent> {
        if self.project_state(context).is_none() {
            return Vec::new();
        }
        let lane = self
            .scheduler_control_lanes
            .entry(context.project_key.clone())
            .or_default();
        // The front remains owned until its exact completion, including after reopen.
        lane.requests.push_back(PendingSchedulerLaneControl {
            context: context.clone(),
            ticket: Arc::new(()),
            client_id,
            control,
        });
        if lane.requests.len() > 1 {
            return Vec::new();
        }
        self.start_scheduler_lane_control(&context.project_key)
    }

    fn start_scheduler_lane_control(
        &mut self,
        project_key: &gwt_core::repo_hash::ProjectKey,
    ) -> Vec<OutboundEvent> {
        let Some(request) = self
            .scheduler_control_lanes
            .get(project_key)
            .and_then(|lane| lane.requests.front())
            .cloned()
        else {
            return Vec::new();
        };
        let context = request.context.clone();
        self.invalidate_scheduler_list(&context.project_root);
        // Even a stale generation must deliver its completion to release the lane.
        let proxy = self.proxy.clone();
        let worker_context = context.clone();
        let ticket = request.ticket.clone();
        let worker_ticket = ticket.clone();
        let fallback_timeout = self.scheduler_fallback_commit_timeout;
        let spawn = self.blocking_tasks.try_spawn(move || {
            let (held, result) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let root = &worker_context.project_root;
                let (control, held) = request.control.without_held_elsewhere(root);
                let result = control.map_or(Ok(None), |control| {
                    Self::commit_scheduler_lane_control(root, &control, fallback_timeout)
                });
                (held, result)
            }))
            .unwrap_or_else(|_| {
                (
                    Vec::new(),
                    Err(
                        gwt::runtime_daemon_events::SchedulerControlPublishError::OutcomeUnknown(
                            "Issues control worker panicked".to_string(),
                        ),
                    ),
                )
            });
            proxy.send(UserEvent::SchedulerLaneControlPrepared(Box::new(
                PreparedSchedulerLaneControl {
                    context: worker_context,
                    ticket: worker_ticket,
                    held,
                    result,
                },
            )));
        });
        match spawn {
            Ok(()) => Vec::new(),
            Err(error) => self
                .scheduler_lane_control_prepared_events(PreparedSchedulerLaneControl {
                context,
                ticket,
                held: Vec::new(),
                result: Err(
                    gwt::runtime_daemon_events::SchedulerControlPublishError::TransportUnavailable(
                        error,
                    ),
                ),
            }),
        }
    }

    /// Runs on the blocking lane: one publication, then the local fallback
    /// only when the daemon was never reached.
    fn commit_scheduler_lane_control(
        project_root: &Path,
        control: &SchedulerLaneControl,
        fallback_timeout: std::time::Duration,
    ) -> Result<
        Option<Box<gwt::SchedulerState>>,
        gwt::runtime_daemon_events::SchedulerControlPublishError,
    > {
        use SchedulerLaneControl as Control;
        let (payload, budget) = match control {
            Control::MaxActive {
                max_active_agents,
                changed_at,
                control_id,
            } => (
                serde_json::json!({
                    "max_active_agents": max_active_agents,
                    "control_id": control_id,
                    "changed_at": changed_at,
                }),
                &gwt::daemon_publisher::SCHEDULER_CONTROL_BUDGET,
            ),
            // These wait for the commit itself, as the CLI does.
            Control::DeliveryLimits(change) => (
                serde_json::json!({ "delivery_limits": change }),
                &gwt::daemon_publisher::DURABLE_SCHEDULER_CONTROL_BUDGET,
            ),
            Control::QueuePush { issue_numbers, .. } => (
                serde_json::json!({ "terminal_queue_push": { "issue_numbers": issue_numbers } }),
                &gwt::daemon_publisher::DURABLE_SCHEDULER_CONTROL_BUDGET,
            ),
            Control::QueueRemove { issue_numbers, .. } => (
                serde_json::json!({ "terminal_queue_remove": { "issue_numbers": issue_numbers } }),
                &gwt::daemon_publisher::DURABLE_SCHEDULER_CONTROL_BUDGET,
            ),
            Control::QueueAdopt { terminal, .. } => (
                serde_json::json!({ "terminal_queue_adopt": { "terminal": terminal } }),
                &gwt::daemon_publisher::DURABLE_SCHEDULER_CONTROL_BUDGET,
            ),
            Control::QueueMove {
                issue_number,
                position,
                ..
            } => (
                serde_json::json!({"terminal_queue_move": {"issue_number": issue_number, "position": position}}),
                &gwt::daemon_publisher::DURABLE_SCHEDULER_CONTROL_BUDGET,
            ),
        };
        let payload =
            gwt::runtime_daemon_events::scheduler_payload("control", payload, std::process::id());
        match gwt::daemon_publisher::publish_scheduler_control_with_timeout(
            project_root,
            payload,
            budget.resolve(),
        ) {
            Ok(()) => return Ok(None),
            Err(error) if error.allows_local_fallback() => {
                tracing::debug!(
                    error = %error,
                    operation = control.operation(),
                    "Issues control daemon publish failed; using local fallback"
                );
            }
            Err(error) => return Err(error),
        }
        let committed = match control {
            Control::MaxActive {
                max_active_agents,
                changed_at,
                control_id,
            } => {
                // A durable user save belongs on the blocking lane, not
                // inside the synchronous GUI thread's 250ms budget.
                Self::try_commit_local_scheduler_control_with_timeout(
                    project_root,
                    SCHEDULER_COMMIT_BUDGET,
                    |monitor| {
                        monitor.set_max_active_agents_override_with_source(
                            *max_active_agents,
                            gwt::scheduler::SchedulerMaxActiveChangeSource::Gui,
                            changed_at,
                        );
                        monitor.persist_machine_max_active_change(control_id)
                    },
                )
                .map_err(|error| gwt::runtime_daemon_events::SchedulerControlPublishError::OutcomeUnknown(
                    format!("Max active save outcome is uncertain: {error}; reread the current machine setting before retrying")))
            }
            Control::DeliveryLimits(change) => {
                Self::commit_local_scheduler_control_with_timeout(
                    project_root,
                    fallback_timeout,
                    |monitor| {
                        // Checked before the control was queued.
                        let _ = monitor.set_delivery_limits(*change);
                    },
                )
            }
            Control::QueuePush {
                issue_numbers, now, ..
            } => Self::commit_local_scheduler_control_with_timeout(
                project_root,
                fallback_timeout,
                |monitor| monitor.terminal_queue_push(issue_numbers, "operator", now),
            ),
            Control::QueueRemove { issue_numbers, now } => {
                Self::commit_local_scheduler_control_with_timeout(
                    project_root,
                    fallback_timeout,
                    |monitor| monitor.terminal_queue_remove(issue_numbers, now),
                )
            }
            Control::QueueAdopt { terminal, now } => {
                Self::commit_local_scheduler_control_with_timeout(
                    project_root,
                    fallback_timeout,
                    |monitor| {
                        monitor.adopt_terminal_queue(terminal, now);
                    },
                )
            }
            Control::QueueMove {
                issue_number,
                position,
                now,
            } => Self::commit_local_scheduler_control_with_timeout(
                project_root,
                fallback_timeout,
                |monitor| {
                    monitor.person_moves_in_queue(*issue_number, *position, now);
                },
            ),
        };
        committed.map(|(monitor, ())| Some(Box::new(monitor)))
    }

    pub(crate) fn scheduler_lane_control_prepared_events(
        &mut self,
        prepared: PreparedSchedulerLaneControl,
    ) -> Vec<OutboundEvent> {
        let PreparedSchedulerLaneControl {
            context,
            ticket,
            held,
            result,
        } = prepared;
        let Some(lane) = self.scheduler_control_lanes.get_mut(&context.project_key) else {
            return Vec::new();
        };
        if !lane.requests.front().is_some_and(|request| {
            request.context == context && Arc::ptr_eq(&request.ticket, &ticket)
        }) {
            return Vec::new();
        }
        let request = lane
            .requests
            .pop_front()
            .expect("matched Issues control request");
        let drained = lane.requests.is_empty();
        // Reads started before this commit must reload the durable result.
        self.invalidate_scheduler_list(&context.project_root);
        let mut events = Vec::new();
        if self.project_context_is_current(&context) {
            let queue_error = result.as_ref().err().map(ToString::to_string);
            events = match result {
                Ok(None) => Vec::new(), // The daemon already committed and publishes its snapshot.
                Ok(Some(monitor)) => self.scheduler_snapshot_events_for(
                    Some(&request.client_id),
                    Some(&context.project_root),
                    *monitor,
                ),
                Err(error) => self.scheduler_control_error_events(
                    Some(&context.project_root),
                    Some(&request.client_id),
                    error,
                    request.control.operation(),
                    None,
                ),
            };
            if let Some((operation, mut issue_numbers)) = request.control.queue_result() {
                issue_numbers
                    .retain(|number| held.iter().all(|other| other.issue_number != *number));
                let result = |issue_numbers, error, held| {
                    OutboundEvent::reply(
                        request.client_id.clone(),
                        BackendEvent::SchedulerQueueResult {
                            operation: operation.to_string(),
                            issue_numbers,
                            error,
                            held,
                        },
                    )
                };
                // The Issues left out come last, as a refusal of their own: the
                // screen keeps the newest reply.
                if !issue_numbers.is_empty() || held.is_empty() {
                    events.push(result(issue_numbers, queue_error, Vec::new()));
                }
                if !held.is_empty() {
                    let who: Vec<_> = held.iter().map(|other| other.sentence()).collect();
                    events.push(result(
                        held.iter().map(|other| other.issue_number).collect(),
                        Some(format!("not added. {}", who.join(" "))),
                        held,
                    ));
                }
            }
        }
        if drained {
            if let Some(lane) = self.scheduler_control_lanes.remove(&context.project_key) {
                self.proxy.prepend_events(lane.deferred_profiles);
            }
        } else {
            events.extend(self.start_scheduler_lane_control(&context.project_key));
        }
        events
    }

    fn scheduler_control_result_events(
        &mut self,
        context: &ProjectContext,
        client_id: &str,
        publication: Result<(), gwt::runtime_daemon_events::SchedulerControlPublishError>,
        operation: &'static str,
        apply_fallback: impl FnOnce(&mut gwt::SchedulerState),
    ) -> Vec<OutboundEvent> {
        let project_root = Some(context.project_root.clone());
        let outcome = match publication {
            // The daemon ACK confirms the canonical control transaction
            // committed. Persisting it again here would advance authority
            // twice and leave the daemon's generation stale.
            Ok(()) => Ok(None),
            Err(error) if error.allows_local_fallback() => {
                tracing::debug!(
                    error = %error,
                    operation,
                    "Issues control daemon publish failed; using local fallback"
                );
                self.commit_local_scheduler_control(context, apply_fallback)
                    .map(|(monitor, ())| Some(monitor))
            }
            Err(error) => Err(error),
        };
        match outcome {
            Ok(None) => Vec::new(),
            Ok(Some(monitor)) => self.scheduler_snapshot_events_for(
                Some(client_id),
                project_root.as_deref(),
                monitor,
            ),
            Err(error) => self.scheduler_control_error_events(
                Some(&context.project_root),
                Some(client_id),
                error,
                operation,
                None,
            ),
        }
    }

    fn scheduler_authorizing_control_result_events(
        &mut self,
        context: &ProjectContext,
        client_id: &str,
        publication: Result<(), gwt::runtime_daemon_events::SchedulerControlPublishError>,
        operation: &'static str,
        apply_fallback: impl FnOnce(&mut gwt::SchedulerState) -> Result<(), String>,
    ) -> Vec<OutboundEvent> {
        // Without a client it was no press: the start after the first order
        // (first-run-setup FR-051). Then the whole project hears of it.
        let client = Some(client_id).filter(|client| !client.is_empty());
        let error = match publication {
            Ok(()) => return Vec::new(),
            Err(error) if error.allows_local_fallback() => {
                match self.commit_local_scheduler_authorizing_control(context, apply_fallback) {
                    Ok((monitor, ())) => {
                        return self.scheduler_snapshot_events_for(
                            client,
                            Some(&context.project_root),
                            monitor,
                        )
                    }
                    Err(local_error) => local_error,
                }
            }
            Err(error) => error,
        };
        let error = words_for_a_save_out_of_time(error);
        let mut events = self.scheduler_control_error_events(
            Some(&context.project_root),
            client,
            error,
            operation,
            None,
        );
        // The press waits for a status (issue-monitor-autonomous-mode FR-066).
        // The last one gwt read still describes the project.
        let last = self
            .project_state(context)
            .and_then(|state| state.scheduler_status_cache.borrow().clone());
        events.extend(last.map(|status| {
            OutboundEvent::reply(
                client_id,
                BackendEvent::SchedulerStatus {
                    status: Box::new(status),
                },
            )
        }));
        events
    }

    fn commit_local_scheduler_control<T>(
        &self,
        context: &ProjectContext,
        mutation: impl FnOnce(&mut gwt::SchedulerState) -> T,
    ) -> Result<(gwt::SchedulerState, T), gwt::runtime_daemon_events::SchedulerControlPublishError>
    {
        let project_root = &context.project_root;
        self.commit_local_scheduler_control_for_project(project_root, mutation)
    }

    fn commit_local_scheduler_control_for_project<T>(
        &self,
        project_root: &Path,
        mutation: impl FnOnce(&mut gwt::SchedulerState) -> T,
    ) -> Result<(gwt::SchedulerState, T), gwt::runtime_daemon_events::SchedulerControlPublishError>
    {
        Self::commit_local_scheduler_control_with_timeout(
            project_root,
            self.scheduler_fallback_commit_timeout,
            mutation,
        )
    }

    fn commit_local_scheduler_control_with_timeout<T>(
        project_root: &Path,
        fallback_timeout: std::time::Duration,
        mutation: impl FnOnce(&mut gwt::SchedulerState) -> T,
    ) -> Result<(gwt::SchedulerState, T), gwt::runtime_daemon_events::SchedulerControlPublishError>
    {
        gwt::project_runtime::installation::commit_local_scheduler_control_with_timeout(
            project_root,
            fallback_timeout,
            mutation,
        )
    }

    fn try_commit_local_scheduler_control_with_timeout<T>(
        project_root: &Path,
        fallback_timeout: std::time::Duration,
        mutation: impl FnOnce(&mut gwt::SchedulerState) -> std::io::Result<T>,
    ) -> Result<(gwt::SchedulerState, T), gwt::runtime_daemon_events::SchedulerControlPublishError>
    {
        gwt::project_runtime::installation::try_commit_local_scheduler_control_with_timeout(
            project_root,
            fallback_timeout,
            mutation,
        )
    }

    fn commit_local_scheduler_authorizing_control<T>(
        &self,
        context: &ProjectContext,
        mutation: impl FnOnce(&mut gwt::SchedulerState) -> Result<T, String>,
    ) -> Result<(gwt::SchedulerState, T), gwt::runtime_daemon_events::SchedulerControlPublishError>
    {
        Self::commit_local_scheduler_authorizing_control_with_timeout(
            &context.project_root,
            self.scheduler_fallback_commit_timeout,
            mutation,
        )
    }

    fn commit_local_scheduler_authorizing_control_with_timeout<T>(
        project_root: &Path,
        timeout: std::time::Duration,
        mutation: impl FnOnce(&mut gwt::SchedulerState) -> Result<T, String>,
    ) -> Result<(gwt::SchedulerState, T), gwt::runtime_daemon_events::SchedulerControlPublishError>
    {
        let prefs_path = gwt::scheduler_prefs_path_for_repo_path(project_root);
        let (cached_issues, projection_error, now, source_repository) =
            Self::load_local_scheduler_fallback_projection(project_root);
        let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
            gwt_core::operation_deadline::now() + timeout,
        );
        gwt::try_mutate_scheduler_prefs_without_authority_fence(&prefs_path, |prefs| {
            let mut monitor =
                gwt::SchedulerState::with_prefs(gwt::SchedulerConfig::default(), prefs.clone());
            monitor.set_source_repository(
                source_repository
                    .as_ref()
                    .map(|(owner, repo)| (owner.as_str(), repo.as_str())),
            );
            let result = mutation(&mut monitor).map_err(std::io::Error::other)?;
            Self::apply_local_scheduler_fallback_projection(
                &mut monitor,
                &cached_issues,
                projection_error.as_deref(),
                &now,
            );
            *prefs = monitor.prefs();
            Ok((monitor, result))
        })
        .map(|(_, committed)| committed)
        .map_err(|error| {
            gwt::runtime_daemon_events::SchedulerControlPublishError::Rejected(format!(
                "local fallback control commit failed: {error}"
            ))
        })
    }

    fn load_local_scheduler_fallback_projection(
        project_root: &Path,
    ) -> LocalSchedulerFallbackProjection {
        gwt::project_runtime::installation::load_local_scheduler_fallback_projection(project_root)
    }

    fn apply_local_scheduler_fallback_projection(
        monitor: &mut gwt::SchedulerState,
        cached_issues: &[gwt::SchedulerIssue],
        projection_error: Option<&str>,
        now: &str,
    ) {
        gwt::project_runtime::installation::apply_local_scheduler_fallback_projection(
            monitor,
            cached_issues,
            projection_error,
            now,
        )
    }

    fn scheduler_control_error_events(
        &self,
        project_root: Option<&Path>,
        client_id: Option<&str>,
        error: gwt::runtime_daemon_events::SchedulerControlPublishError,
        operation: &'static str,
        issue_number: Option<u64>,
    ) -> Vec<OutboundEvent> {
        tracing::warn!(
            error = %error,
            operation,
            "Issues control outcome is rejected or uncertain; local fallback denied"
        );
        let message = error.to_string();
        // A rejected or uncertain control does not describe monitor state.
        // Keep the last authoritative snapshot; an empty reconstructed monitor
        // would overwrite live queue/active counts with zeros (Issue #4273).
        let toast = BackendEvent::SchedulerToast {
            host_notice: false,
            notification_transition: None,
            notification_transition_id: None,
            level: "error".to_string(),
            message,
            issue_number,
        };
        match client_id {
            Some(client_id) => {
                let mut outbound = OutboundEvent::reply(client_id, toast);
                if let Some(root) = project_root {
                    outbound = outbound.with_error_project_root(root);
                }
                Some(outbound)
            }
            None => self.scheduler_project_notification(project_root, toast),
        }
        .into_iter()
        .collect()
    }

    fn scheduler_project_notification(
        &self,
        project_root: Option<&Path>,
        event: BackendEvent,
    ) -> Option<OutboundEvent> {
        let Some(context) = project_root.and_then(|root| self.project_context_for_root(root))
        else {
            tracing::warn!(
                ?project_root,
                "dropping Issues notification without an open project owner"
            );
            return None;
        };
        Some(
            OutboundEvent::project(context.project_key, event)
                .with_error_project_root(&context.project_root),
        )
    }

    fn local_scheduler_events_with_policy(
        &mut self,
        context: &ProjectContext,
        client_id: Option<&str>,
        policy: SchedulerScanPolicy,
        apply: impl FnOnce(&mut gwt::SchedulerState),
    ) -> Vec<OutboundEvent> {
        let project_root = context.project_root.clone();
        self.local_scheduler_events_with_policy_for_project(client_id, &project_root, policy, apply)
    }

    fn local_scheduler_events_with_policy_for_project(
        &mut self,
        client_id: Option<&str>,
        project_root: &Path,
        policy: SchedulerScanPolicy,
        apply: impl FnOnce(&mut gwt::SchedulerState),
    ) -> Vec<OutboundEvent> {
        let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds();
        let project_root = project_root.to_path_buf();
        let expected_project_tab_id = self.scheduler_tab_id_for_project_root(&project_root);
        let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&project_root);
        let source_repository = {
            let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
                std::time::Instant::now() + local_scheduler_fallback_projection_timeout(),
            );
            gwt::scheduler_worker::github_remote_owner_and_repo(&project_root)
        };
        let source = source_repository
            .as_ref()
            .ok()
            .map(|(owner, repo)| (owner.as_str(), repo.as_str()));
        let (mut monitor, ()) = load_mutate_and_persist_scheduler_state(&prefs_path, |monitor| {
            monitor.set_source_repository(source);
            apply(monitor);
            // #3223 follow-up: release claimed-but-never-acked launches whose
            // claim anchor exceeded claim_ttl_secs so a crash cannot leak a slot.
            monitor.expire_stale_unbound_launches(&now);
        });
        monitor.set_source_repository(source);
        monitor.refresh_agent_capacity(&project_root);
        if policy == SchedulerScanPolicy::CacheOnly {
            let (cached_issues, cache_error, origin_error) = {
                // Repository identity was resolved before the prefs transaction;
                // keep this cache-only projection bounded on the UI path too.
                let _cache_deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
                    std::time::Instant::now() + std::time::Duration::from_secs(1),
                );
                let cache_root =
                    gwt::issue_cache::issue_cache_root_for_repo_path_or_detached(&project_root);
                let (cached_issues, cache_error) =
                    match gwt::scheduler_worker::load_cached_scheduler_candidates(&cache_root) {
                        Ok(issues) => (issues, None),
                        Err(error) => (Vec::new(), Some(format!("issue cache failed: {error}"))),
                    };
                let origin_error = source_repository.as_ref().err().map(ToString::to_string);
                (cached_issues, cache_error, origin_error)
            };
            let persisted =
                rebase_mutate_and_persist_scheduler_state(&prefs_path, &mut monitor, |monitor| {
                    gwt::scan_scheduler_candidates(monitor, &cached_issues, &now);
                    if monitor.config.enabled {
                        monitor.set_gui_connected(true);
                    }
                    if let Some(error) = cache_error.as_deref().or(origin_error.as_deref()) {
                        monitor.record_scan_error(&now, error);
                    }
                });
            if let Err(error) = persisted {
                tracing::warn!(
                    error = %error,
                    "Issues GUI cache-only scan was not persisted; the next scan retries"
                );
            }
            return self.scheduler_snapshot_events_for(client_id, Some(&project_root), monitor);
        }
        #[cfg(test)]
        LOCAL_SCHEDULER_REMOTE_SCANS.set(LOCAL_SCHEDULER_REMOTE_SCANS.get().saturating_add(1));
        // The read/probe phase owns its budget alone; it is released before
        // the commit below so a slow scan degrades its findings instead of
        // discarding them (Issue #3528, SPEC #3200 FR-060 / FR-061) — the same
        // two-phase contract as the scheduled fallback scan.
        let scan_deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
            std::time::Instant::now() + SCHEDULER_SCAN_BUDGET,
        );
        let mut loaded_for_commit = None;
        let mut window_observations = None;
        let mut merge_reconciliation_error = None;
        #[cfg(not(unix))]
        let mut completion_probe_error = None;
        #[cfg(not(unix))]
        let mut local_repo_identity = None;
        #[cfg(not(unix))]
        let mut local_claim_proposal = None;

        match source_repository {
            Ok((owner, repo)) => {
                #[cfg(not(unix))]
                {
                    // Existing Attempting/safety journal entries reconcile by
                    // exact remote readback even when the candidate list is
                    // unavailable or stale. Only *new* claim proposals below
                    // require authoritative Live provenance.
                    local_repo_identity = Some((owner.clone(), repo.clone()));
                }
                match gwt::scheduler_worker::load_open_scheduler_candidates_for_repo_path_with_provenance(
                    &project_root,
                    &owner,
                    &repo,
                ) {
                    Ok(loaded) => {
                        let executions =
                            gwt::scheduler_worker::refresh_scheduler_execution_observations(
                                &mut monitor,
                                &project_root,
                            );
                        let terminal = monitor.reconcile_dead_terminal_launches(&executions, &now);
                        let (live_launch_owners, observed_at) =
                            gwt::scheduler_worker::read_verified_live_launch_owners(
                                &monitor,
                                &project_root,
                                &now,
                            );
                        gwt::scheduler_worker::reconcile_scheduler_windows_with_observations(
                            &mut monitor,
                            &executions,
                            &live_launch_owners,
                            &observed_at,
                            &now,
                            terminal,
                        );
                        window_observations = Some((executions, live_launch_owners, observed_at));
                        gwt::scheduler_worker::scan_loaded_scheduler_candidates_for_project_tab(
                            &mut monitor,
                            &loaded,
                            &project_root,
                            expected_project_tab_id.as_deref(),
                            &now,
                        );
                        merge_reconciliation_error =
                            gwt::scheduler_worker::reconcile_scheduler_merges(
                                &mut monitor,
                                &project_root,
                                &owner,
                                &repo,
                                &loaded.linked_prs,
                            )
                            .err()
                            .map(|error| {
                                format!("Issues merge reconciliation failed: {error}")
                            });
                        if monitor.config.enabled {
                            monitor.set_gui_connected(true);
                        }
                        #[cfg(not(unix))]
                        match observe_local_claim_candidates(&monitor, &loaded, &owner, &repo) {
                            Ok(proposal) => local_claim_proposal = proposal,
                            Err(failure) => completion_probe_error = Some(failure.to_string()),
                        }
                        loaded_for_commit = Some(loaded);
                    }
                    Err(error) => {
                        monitor
                            .record_scan_error(now.as_str(), format!("issue list failed: {error}"));
                    }
                }
            }
            Err(error) => {
                monitor.record_scan_error(now.as_str(), error.to_string());
            }
        }

        drop(scan_deadline);

        // Persist the refreshed read model only. Remote-effect proposals are
        // produced by the daemon scan and executed only after its durable
        // Prepared -> Attempting fence.
        let _commit_deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
            std::time::Instant::now() + SCHEDULER_COMMIT_BUDGET,
        );
        let persisted =
            rebase_mutate_and_persist_scheduler_state(&prefs_path, &mut monitor, |monitor| {
                // Reapply the proposal to the latest prefs using the same
                // runtime evidence; the short commit budget owns no observation I/O.
                if let Some((executions, live_launch_owners, observed_at)) = &window_observations {
                    let terminal = monitor.reconcile_dead_terminal_launches(executions, &now);
                    gwt::scheduler_worker::reconcile_scheduler_windows_with_observations(
                        monitor,
                        executions,
                        live_launch_owners,
                        observed_at,
                        &now,
                        terminal,
                    );
                }
                if let Some(loaded) = &loaded_for_commit {
                    gwt::scheduler_worker::scan_loaded_scheduler_candidates_for_project_tab(
                        monitor,
                        loaded,
                        &project_root,
                        expected_project_tab_id.as_deref(),
                        &now,
                    );
                    #[cfg(not(unix))]
                    if let Some((monitor_owner, observations, dependencies)) = &local_claim_proposal
                    {
                        monitor.observe_dependency_completions(dependencies);
                        prepare_local_scheduler_claim_proposals(
                            monitor,
                            loaded,
                            monitor_owner,
                            &now,
                            observations,
                        );
                    }
                }
                record_scheduler_scan_failures(
                    monitor,
                    now.as_str(),
                    merge_reconciliation_error,
                    Vec::new(),
                );
                #[cfg(not(unix))]
                if let Some(error) = completion_probe_error {
                    monitor.record_scan_error(now.as_str(), error);
                }
            });
        if let Err(error) = persisted {
            tracing::warn!(
                error = %error,
                "Issues GUI scan was not persisted; the next scan retries"
            );
        }
        #[cfg(not(unix))]
        let mut launch_events = local_repo_identity
            .map(|(owner, repo)| {
                self.drive_local_scheduler_claim_effects(
                    &prefs_path,
                    &owner,
                    &repo,
                    &project_root,
                    &mut monitor,
                )
            })
            .unwrap_or_default();
        #[cfg(unix)]
        let mut launch_events = Vec::new();
        launch_events.extend(self.scheduler_snapshot_events_for(
            client_id,
            Some(&project_root),
            monitor,
        ));
        launch_events
    }

    /// Windows compatibility driver. Until named-pipe daemon support exists,
    /// the GUI owns a synchronous single-flight claim executor, but it follows
    /// the same durable two-transaction authority protocol as the Unix daemon:
    /// proposal commit -> Attempting fence commit -> remote call -> exact result
    /// commit. It never executes arm/disarm effects; autonomous delivery remains
    /// daemon-only on platforms that provide the runtime daemon.
    #[cfg_attr(unix, allow(dead_code))]
    fn drive_local_scheduler_claim_effects(
        &mut self,
        prefs_path: &Path,
        owner: &str,
        repo: &str,
        project_root: &Path,
        monitor: &mut gwt::SchedulerState,
    ) -> Vec<OutboundEvent> {
        let _local_lease = match gwt::try_acquire_scheduler_local_fallback_lease(prefs_path) {
            Ok(lease) => lease,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                tracing::debug!(
                    prefs_path = %prefs_path.display(),
                    "local Issues claim execution deferred to the current authority"
                );
                return Vec::new();
            }
            Err(error) => {
                let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds();
                monitor.record_scan_error(
                    now,
                    format!("Issues local authority acquisition failed: {error}"),
                );
                tracing::warn!(%error, "local Issues authority acquisition failed");
                return Vec::new();
            }
        };
        let execution = execute_local_scheduler_claim_effects(
            prefs_path,
            project_root,
            owner,
            repo,
            monitor,
            &self.issue_client_factory,
            false,
        );
        if let Err(error) = execution {
            let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds();
            monitor.record_scan_error(now, error.clone());
            tracing::warn!(error = %error, "local Issues claim execution unavailable");
        }

        let mut events = Vec::new();
        for request in monitor.take_pending_launch_requests() {
            events.extend(
                self.scheduler_launch_request_events(DeferredSchedulerLaunch {
                    project_root: project_root.to_path_buf(),
                    issue_number: request.issue_number,
                    linked_issue_kind: request.linked_issue_kind,
                    delivery_id: request.delivery_id,
                    launch_session_strategy: request.launch_session_strategy,
                    reservation_id: request.reservation_id,
                }),
            );
        }
        events
    }

    pub(crate) fn scheduler_claim_renewal_tick_events(&mut self) -> Vec<OutboundEvent> {
        let mut seen = HashSet::new();
        let projects = self
            .tabs
            .iter()
            .filter(|tab| tab.kind == gwt::ProjectKind::Git && !tab.migration_pending)
            .filter_map(|tab| {
                let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&tab.project_root);
                seen.insert(prefs_path.clone())
                    .then(|| (tab.project_root.clone(), prefs_path, tab.id.clone()))
            })
            .collect::<Vec<_>>();
        for (project_root, prefs_path, tab_id) in projects {
            let Some(in_flight) = self
                .project_context(&tab_id)
                .and_then(|context| self.project_states.get(&context.project_key))
                .map(|state| Arc::clone(&state.scheduler_claim_renewals_in_flight))
            else {
                continue;
            };
            if in_flight.swap(true, std::sync::atomic::Ordering::AcqRel) {
                continue;
            }
            let worker_in_flight = Arc::clone(&in_flight);
            let issue_client_factory = Arc::clone(&self.issue_client_factory);
            let spawn = self.blocking_tasks.try_spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    run_local_scheduler_claim_renewals(
                        &project_root,
                        &prefs_path,
                        &issue_client_factory,
                    )
                }));
                worker_in_flight.store(false, std::sync::atomic::Ordering::Release);
                match result {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => tracing::warn!(%error, "local claim heartbeat worker failed"),
                    Err(_) => tracing::error!("local claim heartbeat worker panicked"),
                }
            });
            if let Err(error) = spawn {
                in_flight.store(false, std::sync::atomic::Ordering::Release);
                tracing::warn!(%error, "local claim heartbeat worker could not start");
            }
        }
        Vec::new()
    }

    /// Issue #3505: enqueue one non-blocking, authority-fenced scheduled scan
    /// for each enabled canonical project scope. GitHub and claim I/O stays
    /// off tao's event loop, while the in-flight set drops duplicate ticks.
    pub(crate) fn scheduler_scheduled_tick_events(&mut self) -> Vec<OutboundEvent> {
        // Keep the capture clock as precise as close/launch observations so
        // same-second scans cannot precede a canvas they actually followed.
        let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
        self.scheduler_scheduled_tick_events_at(&now)
    }

    pub(crate) fn scheduler_scheduled_tick_events_at(&mut self, now: &str) -> Vec<OutboundEvent> {
        let mut events = self.agent_switch_tick_events();
        self.retry_transient_pm_launch_failures();
        events.extend(self.bypass_question_events());
        if !self.scheduler_materializer_ready() {
            return events;
        }
        events.extend(self.advance_scheduler_launch_queue_events());
        let mut seen_prefs_paths = HashSet::new();
        let projects: Vec<(PathBuf, PathBuf, String)> = self
            .tabs
            .iter()
            .filter(|tab| tab.kind == gwt::ProjectKind::Git && !tab.migration_pending)
            .filter_map(|tab| {
                let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&tab.project_root);
                seen_prefs_paths
                    .insert(prefs_path.clone())
                    .then(|| (tab.project_root.clone(), prefs_path, tab.id.clone()))
            })
            .collect();
        for (project_root, prefs_path, expected_project_tab_id) in projects {
            // Issue #3627: reclaim slots held by windows that no longer exist
            // before deciding what to launch. This runs on the periodic tick
            // rather than the launch path because the launch path stops being
            // reached at all once every slot is held — that is exactly the
            // wedge, and a check gated behind free capacity could never open it.
            // Only the in-memory canvas snapshot is captured on Tao. Prefs,
            // daemon control, and exact-CAS fallback stay in the scan worker.
            let project_tab_ids = self.scheduler_project_tab_ids(&expected_project_tab_id);
            let live_windows_per_tab = self
                .tabs
                .iter()
                .filter(|tab| project_tab_ids.contains(&tab.id))
                .map(|tab| {
                    (
                        tab.id.clone(),
                        tab.workspace
                            .persisted()
                            .windows
                            .iter()
                            .map(|window| window.id.clone())
                            .collect::<std::collections::BTreeSet<_>>(),
                    )
                })
                .collect();
            // Issue #4084 AC-1: the same canvas, with the per-window facts the
            // idle classifier needs (linked Issue, runtime status, and whether
            // the window is a review dispatch). Ids are qualified with the
            // owning tab so a released binding keeps its provenance.
            let window_snapshot =
                self.scheduler_window_snapshot_for_tab(&expected_project_tab_id, now);
            match self.enqueue_scheduler_scan_worker(
                &project_root,
                &prefs_path,
                &expected_project_tab_id,
                now,
                live_windows_per_tab,
                window_snapshot,
            ) {
                Ok(()) | Err(SchedulerScanEnqueueError::AlreadyInFlight) => {}
                Err(SchedulerScanEnqueueError::WorkerUnavailable(error)) => {
                    events.extend(self.scheduler_project_notification(
                        Some(&project_root),
                        BackendEvent::SchedulerToast {
                            host_notice: false,
                            notification_transition: None,
                            notification_transition_id: None,
                            level: "error".to_string(),
                            message: format!("Issues scheduled worker could not start: {error}"),
                            issue_number: None,
                        },
                    ));
                }
            }
        }
        events
    }

    /// Issue #3633 AC-1/AC-2: keep a runtime daemon alive for every project
    /// whose Issues is enabled.
    ///
    /// The daemon is the single driver for Issues control lane
    /// (`scan_now`, `daemon.subscribe`), and nothing in the production
    /// topology used to start one. Because the check is idempotent, "start it"
    /// and "restart the one that died" are the same call; the caller only has
    /// to keep calling.
    pub(crate) fn ensure_runtime_daemons_for_open_projects(&mut self) {
        self.sync_orphan_context();
        self.daemon_supervisor.reap_finished_children();
        for root in self.settled_project_roots() {
            self.ensure_runtime_daemon_for(&root);
        }
    }

    /// Give every open project's Board its turn with GitHub Discussions, and
    /// keep the PMs that talk directly connected.
    pub(crate) fn share_boards_of_open_projects(&self) {
        let roots = self.settled_project_roots();
        gwt::direct_talk::host::serve(&roots);
        if roots.is_empty() {
            return;
        }
        if let Err(error) = self
            .blocking_tasks
            .try_spawn(move || gwt::board_discussions::tick(&roots))
        {
            tracing::debug!(%error, "skipped one Board sharing check");
        }
    }

    /// One root per open project, without those still being migrated.
    fn settled_project_roots(&self) -> Vec<PathBuf> {
        let mut seen = HashSet::new();
        self.project_contexts()
            .into_iter()
            .filter(|context| {
                self.tab(&context.tab_id)
                    .is_some_and(|tab| !tab.migration_pending)
            })
            .filter(|context| seen.insert(context.project_key.clone()))
            .map(|context| context.project_root)
            .collect()
    }

    /// Make sure a runtime daemon serves `project_root`.
    ///
    /// Every admitted project needs an execution owner regardless of Monitor settings.
    /// The private owner subscriber projects startup/connection failure to that project.
    pub(crate) fn ensure_runtime_daemon_for(&self, project_root: &Path) {
        let reservation = match self.daemon_supervisor.reserve_ensure(project_root) {
            Ok(Some(reservation)) => reservation,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(%error, project_root = %project_root.display(), "could not reserve daemon supervision");
                return;
            }
        };
        let supervisor = Arc::clone(&self.daemon_supervisor);
        let project_root = project_root.to_path_buf();
        if let Err(error) = self.blocking_tasks.try_spawn(move || {
            let _reservation = reservation;
            match supervisor.ensure_running(&project_root) {
                Ok(gwt::daemon_supervisor::DaemonEnsureOutcome::Spawned { pid }) => {
                    tracing::info!(
                        pid,
                        project_root = %project_root.display(),
                        "started the runtime daemon for Issues"
                    );
                }
                Ok(gwt::daemon_supervisor::DaemonEnsureOutcome::Paused { left }) => {
                    tracing::debug!(
                        left_secs = left.as_secs(),
                        project_root = %project_root.display(),
                        "the project's daemon kept ending; the next start waits"
                    );
                }
                Ok(_) => {}
                Err(error) => tracing::warn!(
                    %error,
                    project_root = %project_root.display(),
                    "could not start the project execution owner"
                ),
            }
        }) {
            tracing::warn!(%error, "could not enqueue daemon supervision");
        }
    }

    /// Issue #4584: why this window is held, when something is holding it.
    ///
    /// Provider holds and pending authenticated readiness already store a
    /// rendered detail. Share those with readers who cannot see the pane.
    pub(crate) fn pane_hold_reason(&self, window_id: &str) -> Option<String> {
        let readiness_pending = (self
            .pending_fresh_execution_launches
            .contains_key(window_id)
            || self.pending_continue_work.contains_key(window_id))
            && self.window_details.get(window_id).is_some_and(|detail| {
                detail.starts_with(gwt::scheduler::SESSION_START_READINESS_PENDING_PREFIX)
            });
        if !self.provider_quota_holds.contains_key(window_id)
            && !self.provider_api_error_holds.contains_key(window_id)
            && !readiness_pending
        {
            return None;
        }
        self.window_details.get(window_id).cloned()
    }

    /// Issue #4084 AC-1: the complete agent-window canvas of one project tab.
    ///
    /// Absence from this snapshot is what makes a launch binding dead, so it
    /// must describe the whole local project; absence decisions retain the
    /// anchor tab while capacity includes sibling tabs sharing its state.
    fn scheduler_project_tab_ids(
        &self,
        project_tab_id: &str,
    ) -> std::collections::BTreeSet<String> {
        let Some(context) = self.project_context(project_tab_id) else {
            return std::collections::BTreeSet::from([project_tab_id.to_string()]);
        };
        self.tabs
            .iter()
            .filter(|tab| {
                self.project_context(&tab.id)
                    .is_some_and(|candidate| candidate.project_key == context.project_key)
            })
            .map(|tab| tab.id.clone())
            .collect()
    }

    pub(crate) fn scheduler_window_snapshot_for_tab(
        &self,
        project_tab_id: &str,
        now: &str,
    ) -> Option<gwt::SchedulerWindowSnapshot> {
        // After native handoff the GUI is a read model, not another physical
        // host. Its tab-qualified aliases would double-count the owner's panes.
        // Keep that boundary when degraded; only the native owner publishes.
        if self.project_context(project_tab_id).is_some_and(|context| {
            self.project_state(&context)
                .is_some_and(|state| state.project_owner_connection_id > 0)
        }) {
            return None;
        }
        self.scheduler_window_snapshot_with_session_metadata(project_tab_id, now, |session_id| {
            (
                self.launch_wizard_cache
                    .session_by_id(session_id)
                    .and_then(|session| session.linked_issue_number),
                gwt::cli::execution_state::session_launch_route(Some(session_id))
                    == Some(gwt_agent::LaunchRoute::Autonomous),
            )
        })
    }

    /// Capture the current canvas without resolving Session metadata from disk.
    #[cfg(test)]
    pub(super) fn scheduler_window_snapshot_for_tab_cached(
        &self,
        project_tab_id: &str,
        now: &str,
    ) -> Option<gwt::SchedulerWindowSnapshot> {
        self.scheduler_window_snapshot_with_session_metadata(project_tab_id, now, |session_id| {
            self.launch_wizard_cache
                .session_by_id(session_id)
                .map(|session| {
                    (
                        session.linked_issue_number,
                        gwt::cli::execution_state::session_launch_route_from_session(session)
                            == gwt_agent::LaunchRoute::Autonomous,
                    )
                })
                .unwrap_or_default()
        })
    }

    // During restore the source Session carries the Issue and launch route
    // until launch preparation attaches the new Session (#4804).
    fn task_session_id<'a>(
        &'a self,
        id: &str,
        window: &'a gwt::PersistedWindowState,
    ) -> Option<&'a str> {
        window.session_id.as_deref().or_else(|| {
            self.restore_launch_windows.get(id).and_then(Option::as_deref)
        })
    }

    fn task_issue_number(
        window: &gwt::PersistedWindowState,
        pending: Option<&LaunchFeedbackContext>,
        session_issue: impl FnOnce() -> Option<u64>,
    ) -> Option<u64> {
        pending
            .and_then(|context| context.scheduler_issue_number)
            .or(window.linked_issue_number)
            .or_else(session_issue)
    }

    fn scheduler_window_snapshot_with_session_metadata(
        &self,
        project_tab_id: &str,
        now: &str,
        session_metadata: impl Fn(&str) -> (Option<u64>, bool),
    ) -> Option<gwt::SchedulerWindowSnapshot> {
        self.tab(project_tab_id)?;
        let tab_ids = self.scheduler_project_tab_ids(project_tab_id);
        let session_metadata = &session_metadata;
        // Until the owner told of its panes, none here has a process, and that
        // says nothing of the agents.
        let seen = (self.runtimes.keys()).any(|id| {
            let address = self.window_lookup.get(id);
            address.is_some_and(|address| tab_ids.contains(&address.tab_id))
        });
        let windows = self
            .tabs
            .iter()
            .filter(|tab| tab_ids.contains(&tab.id))
            .flat_map(|tab| {
                tab.workspace
                    .persisted()
                    .windows
                    .iter()
                    .filter(|window| window.preset.requires_process())
                    .filter_map(move |window| {
                        let window_id = combined_window_id(&tab.id, &window.id);
                        // The pane exists before its provider Session is saved. Keep
                        // that materialization visible to the Monitor during bootstrap.
                        let pending = self
                            .scheduler_pending_feedback_for_window(&window_id, &tab.project_root);
                        if pending
                            .is_some_and(|feedback| feedback.pending_review_dispatch.is_some())
                            && window.session_id.is_none()
                        {
                            // The review reservation already covers this window.
                            // Binding the placeholder would prevent exact deferral.
                            return None;
                        }
                        let (session_issue, monitor_owned) = self
                            .task_session_id(&window_id, window)
                            .map(session_metadata)
                            .unwrap_or_default();
                        let issue_number = Self::task_issue_number(window, pending, || session_issue);
                        Some(gwt::SchedulerWindowObservation {
                            monitor_owned: pending
                                .is_some_and(|context| context.scheduler_issue_number.is_some())
                                || monitor_owned,
                            review_dispatch: pending
                                .is_some_and(|context| context.scheduler_review_dispatch)
                                || self.scheduler_review_dispatch_windows.contains(&window_id),
                            // Issue #4584: only a real hold explains itself here.
                            // `window_details` also carries ordinary launch chatter,
                            // and a row that always says something is a row nobody
                            // reads, so only a provider hold or pending readiness
                            // is projected.
                            hold_reason: self.pane_hold_reason(&window_id),
                            // Issue #4608: the hook-independent liveness signal.
                            last_output_at: self
                                .window_last_output_at
                                .get(&window_id)
                                .map(|at| at.to_rfc3339_seconds()),
                            session_id: window.session_id.clone(),
                            issue_number,
                            // A seat that ended in the middle of its turn does
                            // not work any more and must not keep its place.
                            status: if window.status == WindowProcessStatus::Interrupted
                                && !self.window_is_live(&window_id)
                            {
                                WindowProcessStatus::Stopped
                            } else {
                                window.status
                            },
                            task_agent: seen.then(|| self.observed_task_agent(&window_id, window)),
                            window_id,
                        })
                    })
            })
            .collect();
        Some(gwt::SchedulerWindowSnapshot {
            project_tab_id: project_tab_id.to_string(),
            observed_at: now.to_string(),
            windows,
        })
    }

    fn enqueue_scheduler_scan_worker(
        &mut self,
        project_root: &Path,
        prefs_path: &Path,
        expected_project_tab_id: &str,
        now: &str,
        live_windows_per_tab: Vec<(String, std::collections::BTreeSet<String>)>,
        window_snapshot: Option<gwt::SchedulerWindowSnapshot>,
    ) -> Result<(), SchedulerScanEnqueueError> {
        // Legacy duplicate tabs still share one ProjectKey. The state owner,
        // rather than whichever alias supplied the tick, owns the worker gate.
        let Some(context) = self
            .project_context(expected_project_tab_id)
            .and_then(|context| self.project_states.get(&context.project_key))
            .map(|state| state.context.clone())
        else {
            return Err(SchedulerScanEnqueueError::WorkerUnavailable(
                "Project closed before its scheduled scan started".to_string(),
            ));
        };
        if !self
            .project_state_mut(&context)
            .expect("current project state")
            .scheduler_scheduled_scans_in_flight
            .insert(prefs_path.to_path_buf())
        {
            return Err(SchedulerScanEnqueueError::AlreadyInFlight);
        }
        let proxy = self.proxy.for_project(context.clone());
        let worker_project_root = project_root.to_path_buf();
        let worker_prefs_path = prefs_path.to_path_buf();
        let worker_expected_project_tab_id = expected_project_tab_id.to_string();
        let worker_now = now.to_string();
        let window_snapshot_tabs = self.scheduler_project_tab_ids(expected_project_tab_id);
        let issue_client_factory = self.issue_client_factory.clone();
        let restoring_session_ids = self.restoring_session_ids();
        let spawn = self.blocking_tasks.try_spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                // Issue #4244: automatic disappearance belongs to the scan
                // classifier, which retains pending/live bindings and returns
                // pane-close requests with its materialized completion.
                // Issue #3883: the scan owns the re-adoption, so it happens
                // inside the same authority-gated transaction that persists
                // the scan rather than in a fork of its own.
                let expected_live_windows = live_windows_per_tab
                    .iter()
                    .find(|(tab_id, _)| *tab_id == worker_expected_project_tab_id)
                    .map(|(_, live_window_ids)| live_window_ids);
                // Issue #6933 AC-4: the weekly Codex model-list check rides
                // the scheduled scan worker; it is a no-op until seven days
                // have passed; a failure does not stop the scan.
                if let Err(error) = gwt::launch_wizard::codex_models::run_weekly_check(
                    &worker_project_root,
                    &gwt::launch_wizard::codex_models::saved_codex_profile_models(
                        &worker_prefs_path,
                    ),
                    gwt_core::timestamp::UtcTimestamp::now(),
                ) {
                    tracing::warn!(
                        project_root = %worker_project_root.display(),
                        "Codex model list weekly check failed: {error}"
                    );
                }
                let outcome = run_scheduled_scheduler_scan(
                    &worker_project_root,
                    Some(&worker_expected_project_tab_id),
                    expected_live_windows,
                    window_snapshot.as_ref(),
                    Some(&window_snapshot_tabs),
                    &worker_now,
                    &issue_client_factory,
                    &restoring_session_ids,
                );
                (outcome, Vec::new())
            }))
            .map_err(|panic| {
                let detail = panic
                    .downcast_ref::<&str>()
                    .map(|message| (*message).to_string())
                    .or_else(|| panic.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "unknown panic".to_string());
                format!("Issues scheduled worker panicked: {detail}")
            });
            let (outcome, vanished_window_failures) = match result {
                Ok((outcome, failures)) => (outcome, failures),
                Err(error) => (Err(error), Vec::new()),
            };
            proxy.send(UserEvent::SchedulerScheduledScanComplete {
                project_root: worker_project_root,
                prefs_path: worker_prefs_path,
                now: worker_now,
                outcome,
                vanished_window_failures,
            });
        });
        if let Err(error) = spawn {
            if let Some(state) = self.project_state_mut(&context) {
                state.scheduler_scheduled_scans_in_flight.remove(prefs_path);
            }
            tracing::error!(%error, "failed to spawn Issues scheduled worker");
            return Err(SchedulerScanEnqueueError::WorkerUnavailable(error));
        }
        Ok(())
    }

    fn pending_stop_revision(&self, root: &Path) -> Option<(u64, u64)> {
        let state = self.project_state_for_root(root)?;
        let broadcast = state.last_hub_autonomy.borrow();
        let last = broadcast.as_ref()?;
        (!last.monitor_enabled && last.active_agents > 0).then(|| {
            (
                state.scheduler_list_revision.get(),
                state.scheduler_status_revision.get(),
            )
        })
    }

    pub(crate) fn scheduler_scheduled_scan_complete_events(
        &mut self,
        project_root: &Path,
        prefs_path: &Path,
        now: &str,
        outcome: Result<ScheduledSchedulerScanOutcome, String>,
    ) -> Vec<OutboundEvent> {
        let Some(context) = self
            .project_state_for_root(project_root)
            .map(|state| state.context.clone())
        else {
            return Vec::new();
        };
        if self
            .tab(&context.tab_id)
            .is_none_or(|tab| tab.kind != gwt::ProjectKind::Git || tab.migration_pending)
        {
            return Vec::new();
        }
        if !self
            .project_states
            .get(&context.project_key)
            .is_some_and(|state| {
                state
                    .scheduler_scheduled_scans_in_flight
                    .contains(prefs_path)
            })
        {
            return Vec::new();
        }
        let proxy = self.proxy.for_project(context.clone());
        let project_root = project_root.to_path_buf();
        let prefs_path = prefs_path.to_path_buf();
        let failed_prefs_path = prefs_path.clone();
        let now = now.to_string();
        let cache = self.launch_wizard_cache.clone();
        let quiescence = self.capture_update_quiescence_inputs();
        let pending_stop = self.pending_stop_revision(&project_root);
        let inbox = self.inbox_for_pm_tick(&project_root);
        if let Err(error) = self.blocking_tasks.try_spawn(move || {
            let prepared = Self::prepare_scheduled_scheduler_scan(
                project_root,
                prefs_path,
                now,
                outcome,
                &cache,
                quiescence,
                pending_stop,
            )
            .with_pm_tick(inbox);
            proxy.send(UserEvent::SchedulerScheduledScanPrepared(Box::new(
                prepared,
            )));
        }) {
            if let Some(state) = self.project_state_mut(&context) {
                state
                    .scheduler_scheduled_scans_in_flight
                    .remove(&failed_prefs_path);
            }
            tracing::error!(%error, "failed to prepare Issues scheduled completion");
        }
        Vec::new()
    }

    fn prepare_scheduled_scheduler_scan(
        project_root: PathBuf,
        prefs_path: PathBuf,
        now: String,
        source: Result<ScheduledSchedulerScanOutcome, String>,
        cache: &launch::LaunchWizardMemoryCache,
        quiescence: (
            Vec<gwt::update_drain::PaneObservation>,
            Vec<gwt::update_drain::WorktreeObservation>,
        ),
        pending_stop: Option<(u64, u64)>,
    ) -> PreparedScheduledSchedulerScan {
        // Stamp before reading: a concurrent control change during preparation
        // invalidates this projection at the GUI boundary too.
        let prefs_stamp = scheduler_prefs_metadata_stamp(&prefs_path);
        let latest = gwt::load_scheduler_prefs(&prefs_path);
        // The physical owner settles a close directly in prefs when no daemon
        // owns the project. Observe that write even on disabled/cleanup ticks,
        // without publishing a scan, issuing launches or taking authority.
        let local_stop_revision = pending_stop.filter(|_| {
            source.is_ok()
                && latest.as_ref().is_ok_and(|prefs| !prefs.enabled)
                && matches!(
                    gwt::load_scheduler_authority_fence(&prefs_path),
                    Ok(gwt::SchedulerAuthorityFenceState::Missing)
                )
        });
        let (monitor, error, publish) = match &source {
            Ok(ScheduledSchedulerScanOutcome::Applied(scanned)) => match latest {
                Ok(prefs) if prefs.enabled => {
                    let mut monitor = (**scanned).clone();
                    monitor.rebase_gui_observer_prefs(&prefs);
                    (Some(monitor), None, true)
                }
                Ok(prefs) if local_stop_revision.is_some() => (
                    Some(gwt::SchedulerState::with_prefs(Default::default(), prefs)),
                    None,
                    false,
                ),
                Ok(_) => (None, None, false),
                Err(error) => (
                    Some((**scanned).clone()),
                    Some(format!("Issues scheduled completion failed: {error}")),
                    false,
                ),
            },
            other => (
                latest.ok().map(|prefs| {
                    gwt::SchedulerState::with_prefs(gwt::SchedulerConfig::default(), prefs)
                }),
                other.as_ref().err().cloned(),
                false,
            ),
        };
        let (panes, worktrees) = quiescence;
        let status = monitor
            .as_ref()
            .filter(|_| publish || local_stop_revision.is_some())
            .map(|monitor| {
                let mut status = monitor.status_view();
                Self::apply_scheduler_launch_profile_status_from_cache(
                    &mut status,
                    Some(&project_root),
                    cache,
                );
                if let Some(drain) = status.update_drain.as_mut() {
                    drain.blocking = gwt::update_drain::update_quiescence(
                        &Self::read_update_quiescence_snapshot(panes, worktrees, monitor),
                    )
                    .err()
                    .unwrap_or_default();
                }
                status
            });
        let question_premises = gwt::decision_premises::Premises::read(
            &project_root,
            monitor.as_ref().map_or(&[], |monitor| &monitor.inbox),
            gwt_core::timestamp::UtcTimestamp::now(),
        );
        PreparedScheduledSchedulerScan {
            project_root,
            prefs_path,
            now,
            source,
            prefs_stamp,
            local_stop_revision,
            monitor,
            status,
            error,
            pm_tick: Default::default(),
            question_premises,
        }
    }

    /// The Issues as the daemon published them last, to see what changed.
    fn inbox_for_pm_tick(&self, project_root: &Path) -> Option<Vec<gwt::SchedulerInboxItem>> {
        self.project_state_for_root(project_root)
            .and_then(|state| state.scheduler_inbox_cache.borrow().clone())
    }

    pub(crate) fn scheduler_scheduled_scan_prepared_events(
        &mut self,
        prepared: PreparedScheduledSchedulerScan,
    ) -> Vec<OutboundEvent> {
        let PreparedScheduledSchedulerScan {
            project_root,
            prefs_path,
            now,
            source,
            prefs_stamp,
            local_stop_revision,
            monitor,
            status,
            error,
            pm_tick,
            question_premises,
        } = prepared;
        let Some(context) = self
            .project_state_for_root(&project_root)
            .map(|state| state.context.clone())
        else {
            return Vec::new();
        };
        if self
            .tab(&context.tab_id)
            .is_none_or(|tab| tab.kind != gwt::ProjectKind::Git || tab.migration_pending)
        {
            return Vec::new();
        }
        if let Some(state) = self.project_state_mut(&context) {
            state.question_premises = question_premises;
        }
        if scheduler_prefs_metadata_stamp(&prefs_path) != prefs_stamp {
            return self.scheduler_scheduled_scan_complete_events(
                &project_root,
                &prefs_path,
                &now,
                source,
            );
        }
        if !self.project_state_mut(&context).is_some_and(|state| {
            state
                .scheduler_scheduled_scans_in_flight
                .remove(&prefs_path)
        }) {
            return Vec::new();
        }
        let mut events = Vec::new();
        if let Some(error) = error {
            tracing::error!(%error, "Issues scheduled completion failed");
            events.extend(self.scheduler_project_notification(
                Some(&project_root),
                BackendEvent::SchedulerToast {
                    host_notice: false,
                    notification_transition: None,
                    notification_transition_id: None,
                    level: "error".to_string(),
                    message: error,
                    issue_number: None,
                },
            ));
        }
        let Some(mut monitor) = monitor else {
            return events;
        };
        let status = if let Some(revision) = local_stop_revision {
            // A newer control, daemon frame or List reply wins over this read.
            if let Some(status) = status.filter(|status| {
                self.pending_stop_revision(&project_root) == Some(revision)
                    && self.local_drain_changed(&project_root, status)
            }) {
                self.remember_scheduler_status(Some(&project_root), &status);
                events.push(OutboundEvent::project(
                    context.project_key.clone(),
                    BackendEvent::SchedulerStatus {
                        status: Box::new(status),
                    },
                ));
                events.push(self.hub_state_broadcast());
            }
            // A disabled cleanup commit was silent. A deferred tick still
            // owes its normal PM check, but neither may deliver scan work.
            if matches!(source, Ok(ScheduledSchedulerScanOutcome::Applied(_))) {
                return events;
            }
            None
        } else {
            status
        };
        let Some(mut status) = status else {
            events.extend(self.pm_periodic_wake_events_for_prepared_monitor_at(
                &project_root,
                &monitor,
                &now,
                &pm_tick,
            ));
            return events;
        };
        for request in monitor.take_pending_launch_requests() {
            events.extend(
                self.scheduler_launch_request_events(DeferredSchedulerLaunch {
                    project_root: project_root.to_path_buf(),
                    issue_number: request.issue_number,
                    linked_issue_kind: request.linked_issue_kind,
                    delivery_id: request.delivery_id,
                    launch_session_strategy: request.launch_session_strategy,
                    reservation_id: request.reservation_id,
                }),
            );
        }
        // Issue #4084 AC-2/AC-3: the scan already committed the release, so the
        // pane is closed without publishing a second `window_closed` control.
        for close in monitor.take_pending_idle_pane_closes() {
            tracing::info!(
                target: "gwt.pane.teardown",
                window_id = %close.window_id,
                issue_number = ?close.issue_number,
                idle_kind = close.idle_kind.as_str(),
                "closing an idle agent window whose Issues launch was released"
            );
            events.extend(self.close_window_after_scheduler_finalize_events(&close.window_id));
        }
        if let Some(drain) = status.update_drain.as_mut() {
            // The panes may have changed, by the idle closes just applied too.
            self.enrich_update_drain_blockers(drain);
        }
        self.replace_knowledge_terminal_queue(&project_root, &status.terminal_queue);
        // The rows as every reader has them, with what each one waits for.
        let inbox = monitor.inbox_view_at(&gwt_core::timestamp::UtcTimestamp::now().to_rfc3339());
        self.replace_knowledge_monitor_snapshot(&project_root, &inbox);
        events.extend(self.pm_wake_events(&project_root, &monitor.inbox_with_assignment_waits()));
        events.extend(self.pm_periodic_wake_events_for_prepared_monitor_at(
            &project_root,
            &monitor,
            &now,
            &pm_tick,
        ));
        self.remember_scheduler_status(Some(&project_root), &status);
        events.push(OutboundEvent::project(
            context.project_key.clone(),
            BackendEvent::SchedulerStatus {
                status: Box::new(status),
            },
        ));
        events.push(OutboundEvent::project(
            context.project_key,
            BackendEvent::SchedulerInbox { items: inbox },
        ));
        events
    }

    #[cfg(test)]
    fn complete_scheduled_scan_for_test(
        &mut self,
        project_root: &Path,
        prefs_path: &Path,
        now: &str,
        outcome: Result<ScheduledSchedulerScanOutcome, String>,
    ) -> Vec<OutboundEvent> {
        let prepared = Self::prepare_scheduled_scheduler_scan(
            project_root.to_path_buf(),
            prefs_path.to_path_buf(),
            now.to_string(),
            outcome,
            &self.launch_wizard_cache,
            self.capture_update_quiescence_inputs(),
            self.pending_stop_revision(project_root),
        )
        .with_pm_tick(self.inbox_for_pm_tick(project_root));
        self.scheduler_scheduled_scan_prepared_events(prepared)
    }

    /// Issue #4084 AC-2/AC-3: close one pane the daemon released. The daemon
    /// committed the lifecycle edge, so this must not publish another one.
    pub(crate) fn scheduler_idle_pane_close_events(
        &mut self,
        window_id: &str,
        issue_number: Option<u64>,
        idle_kind: &str,
    ) -> Vec<OutboundEvent> {
        tracing::info!(
            target: "gwt.pane.teardown",
            window_id,
            ?issue_number,
            idle_kind,
            "closing an idle agent window released by Issues daemon"
        );
        // Issue #7035 AC-2: with a native project owner connected, the daemon's
        // canvas names panes in the owner namespace, not by their GUI alias.
        let alias = if self.window_lookup.contains_key(window_id) {
            Some(window_id.to_string())
        } else {
            self.runtimes
                .iter()
                .find(|(_, runtime)| runtime.owner_pane_id == window_id)
                .map(|(alias, _)| alias.clone())
        };
        let Some(alias) = alias else {
            tracing::warn!(
                target: "gwt.pane.teardown",
                window_id,
                ?issue_number,
                idle_kind,
                "Issues daemon idle close names no window known to this GUI"
            );
            return Vec::new();
        };
        self.close_window_after_scheduler_finalize_events(&alias)
    }

    fn scheduler_snapshot_events_for(
        &mut self,
        client_id: Option<&str>,
        project_root: Option<&Path>,
        monitor: gwt::SchedulerState,
    ) -> Vec<OutboundEvent> {
        // SPEC-3431 T-093 (FR-012): every real local snapshot also feeds the
        // PM wake path, before the active-tab filter — the resident PM watches
        // its project regardless of which tab the user is looking at.
        // Cache-only quick views use `scheduler_snapshot_events_without_wake`
        // so display refreshes cannot reset the wake baseline.
        let mut events = Vec::new();
        if let Some(project_root) = project_root {
            self.replace_knowledge_terminal_queue(
                project_root,
                &monitor.status_view().terminal_queue,
            );
            let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
            self.replace_knowledge_monitor_snapshot(project_root, &monitor.inbox_view_at(&now));
            events
                .extend(self.pm_wake_events(project_root, &monitor.inbox_with_assignment_waits()));
        }
        events.extend(self.scheduler_snapshot_events_without_wake(
            client_id,
            project_root,
            monitor,
        ));
        if let Some(root) = project_root {
            events.extend(self.local_drain_hub_update(root));
        }
        events
    }

    /// Stop and Start already broadcast their own replies. Only follow up on
    /// a pending Stop when a local update changes the remaining work (#8903).
    fn local_drain_changed(&self, root: &Path, current: &gwt::SchedulerStatusView) -> bool {
        self.project_state_for_root(root).is_some_and(|state| {
            state
                .last_hub_autonomy
                .borrow()
                .as_ref()
                .is_some_and(|last| {
                    !last.monitor_enabled
                        && last.active_agents > 0
                        && !current.enabled
                        && (last.active_agents as usize != current.active_count
                            || last.drain != current.drain)
                })
        })
    }

    fn local_drain_hub_update(&self, root: &Path) -> Option<OutboundEvent> {
        let state = self.project_state_for_root(root)?;
        let changed =
            self.local_drain_changed(root, state.scheduler_status_cache.borrow().as_ref()?);
        changed.then(|| self.hub_state_broadcast())
    }

    /// Read GitHub's refusals again. `true` when the pages have to hear of it.
    fn refresh_github_limit(&self) -> bool {
        let refusal = gwt_core::github_budget::BudgetLedger::global()
            .refusal(gwt_core::timestamp::UtcTimestamp::now());
        self.github_limit.replace(refusal.clone()) != refusal
    }

    /// Tell the pages when the person's GitHub sign-in ended or works again, or
    /// when gwt's App stopped writing or writes again. It reads two small
    /// records that gwt's own calls leave; GitHub is not asked.
    fn github_sign_in_events(&self) -> Vec<OutboundEvent> {
        let now =
            gwt_core::github_sign_in::problem(&gwt_core::github_budget::BudgetLedger::global());
        let app_changed = self.github_app_stop.borrow_mut().refresh();
        if *self.github_sign_in.borrow() == now && !app_changed {
            return Vec::new();
        }
        vec![self.hub_state_broadcast()]
    }

    /// Whether a daemon's status tells of a GitHub limit the pages do not know,
    /// or of the end of one. The ledger is read only then: it settles statuses
    /// that several projects took at different moments.
    fn github_limit_changed(&self, status: &gwt::SchedulerStatusView) -> bool {
        let Some(budget) = status.github_budget.as_ref() else {
            return false;
        };
        let now = gwt_core::timestamp::UtcTimestamp::now();
        let until = budget
            .values()
            .filter(|resource| resource.consecutive_refusals > 0)
            .filter_map(|resource| resource.backoff_until)
            .filter(|until| *until > now)
            .max();
        let known = self.github_limit.borrow().as_ref().map(|limit| limit.until);
        until != known && self.refresh_github_limit()
    }

    fn enrich_update_drain_blockers(&self, drain: &mut gwt::SchedulerUpdateDrain) {
        drain.blocking.retain(|blocker| {
            !matches!(blocker, gwt::update_drain::UpdateBlocker::ActivePane { .. })
        });
        if let Some(host_blockers) = &self.update_drain_host_blockers {
            drain.blocking.retain(|blocker| {
                !matches!(
                    blocker,
                    gwt::update_drain::UpdateBlocker::ActiveExecution { .. }
                        | gwt::update_drain::UpdateBlocker::HeldVerificationLease { .. }
                )
            });
            drain.blocking.extend(host_blockers.iter().cloned());
        }
        let (panes, _) = self.capture_update_quiescence_inputs();
        let snapshot = gwt::update_drain::UpdateQuiescenceSnapshot {
            panes,
            ..Default::default()
        };
        let mut blocking = gwt::update_drain::update_quiescence(&snapshot)
            .err()
            .unwrap_or_default();
        blocking.append(&mut drain.blocking);
        drain.blocking = blocking;
    }

    pub(crate) fn scheduler_daemon_status_events(
        &mut self,
        project_root: &Path,
        mut status: Box<gwt::SchedulerStatusView>,
    ) -> Vec<OutboundEvent> {
        self.retain_missing_scheduler_capacity(project_root, &mut status);
        if let Some(drain) = status.update_drain.as_mut() {
            self.enrich_update_drain_blockers(drain);
        }
        self.replace_knowledge_terminal_queue(project_root, &status.terminal_queue);
        let Some(context) = self.project_context_for_root(project_root) else {
            return Vec::new();
        };
        // An idle Stop changes enabled without ever creating a drain (#8890).
        // Compare against the last broadcast, not a later project-only reply.
        let autonomy_changed = self.project_state(&context).is_some_and(|state| {
            if let Some(last) = state.last_hub_autonomy.borrow().as_ref() {
                return last.monitor_enabled != status.enabled
                    || last.drain != status.drain
                    || last.queued_tasks.unwrap_or(0) as usize != tasks_in_line(state, &status)
                    || last.active_agents as usize != status.active_count;
            }
            let cached = state.scheduler_status_cache.borrow();
            cached
                .as_ref()
                .is_some_and(|last| last.enabled != status.enabled)
                || cached.as_ref().and_then(|last| last.drain.as_ref()) != status.drain.as_ref()
        });
        let github_limit_changed = self.github_limit_changed(&status);
        self.remember_scheduler_status(Some(project_root), &status);
        let mut events = self.project_attention_events(
            project_root,
            status.last_error.as_deref(),
            status.last_scan_at.as_deref(),
        );
        events.push(OutboundEvent::project(
            context.project_key.clone(),
            BackendEvent::SchedulerStatus { status },
        ));
        if autonomy_changed || github_limit_changed {
            events.push(self.hub_state_broadcast());
        }
        events.extend(self.retry_pm_wake_for_cached_inbox_events(project_root));
        events
    }

    /// The daemon repeats an unchanged inbox or status only occasionally. One
    /// of its status observations, full or `status_unchanged`, arrives on
    /// every tick and is what PM delivery retries on.
    pub(crate) fn retry_pm_wake_for_cached_inbox_events(
        &mut self,
        project_root: &Path,
    ) -> Vec<OutboundEvent> {
        let mut events = self.github_sign_in_events();
        let Some(inbox) = self
            .project_state_for_root(project_root)
            .and_then(|state| state.scheduler_inbox_cache.take())
        else {
            return events;
        };
        events.extend(self.pm_wake_events(project_root, &inbox));
        if let Some(state) = self.project_state_for_root(project_root) {
            state
                .scheduler_inbox_cache
                .borrow_mut()
                .get_or_insert(inbox);
        }
        events
    }

    /// Read-only projection: the worker supplied the diagnosis; the GUI does
    /// no Git discovery or metadata I/O while deduplicating the notice.
    fn project_attention_events(
        &self,
        project_root: &Path,
        error: Option<&str>,
        validated_scan_at: Option<&str>,
    ) -> Vec<OutboundEvent> {
        let Some(state) = self.project_state_for_root(project_root) else {
            return Vec::new();
        };
        let Some(error) = error else {
            let validated = validated_scan_at
                .and_then(|at| gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(at).ok());
            if state
                .project_attention_notice
                .borrow()
                .as_ref()
                .is_some_and(|(_, since)| validated.is_some_and(|at| at > *since))
            {
                state.project_attention_notice.take();
            }
            return Vec::new();
        };
        let start = if let Some(start) = error.find("Git needs attention") {
            start
        } else if error.starts_with("Issues authority recovery is blocked")
            || error.starts_with("Issues scan stalled")
        {
            0
        } else {
            return Vec::new();
        };
        let diagnosis = &error[start..];
        if state
            .project_attention_notice
            .borrow()
            .as_ref()
            .is_some_and(|(previous, _)| {
                previous == diagnosis
                    || (previous.starts_with("Git needs attention")
                        && diagnosis.starts_with("Git needs attention"))
            })
        {
            return Vec::new();
        }
        state.project_attention_notice.replace(Some((
            diagnosis.to_string(),
            gwt_core::timestamp::UtcTimestamp::now(),
        )));
        let Some(context) = self.project_context_for_root(project_root) else {
            return Vec::new();
        };
        vec![OutboundEvent::project(
            context.project_key,
            BackendEvent::SchedulerToast {
                host_notice: false,
                notification_transition: None,
                notification_transition_id: None,
                level: "error".to_string(),
                message: diagnosis.to_string(),
                issue_number: None,
            },
        )
        .with_error_project_root(&context.project_root)]
    }

    /// A daemon frame without capacity fields has no provenance for an Auto
    /// transition. Keep the last known capacity while accepting its new queue
    /// and diagnostics; the next successful prefs read still owns the mode.
    fn retain_missing_scheduler_capacity(
        &self,
        project_root: &Path,
        status: &mut gwt::SchedulerStatusView,
    ) {
        if status.max_active_agents_override.is_some()
            || status.agent_capacity != gwt::agent_capacity::AgentCapacity::default()
        {
            return;
        }
        if let Some(state) = self.project_state_for_root(project_root) {
            let cached = state.scheduler_status_cache.borrow();
            if let Some(cached) = cached.as_ref() {
                status.agent_capacity = cached.agent_capacity.clone();
                status.max_active_agents = cached.max_active_agents;
                status.max_active_agents_override = cached.max_active_agents_override;
            }
        }
    }

    fn remember_scheduler_status(
        &self,
        project_root: Option<&Path>,
        status: &gwt::SchedulerStatusView,
    ) {
        if let Some(state) = project_root.and_then(|root| self.project_state_for_root(root)) {
            let revision = state.scheduler_status_revision.get().wrapping_add(1);
            state.scheduler_status_revision.set(revision);
            state.scheduler_full_status_revision.set(revision);
            state.scheduler_status_cache.replace(Some(status.clone()));
        }
    }

    /// Capture the accepted overlay without cloning the full Monitor queue.
    pub(crate) fn capacity_observation_contexts(
        &self,
    ) -> Vec<(
        ProjectContext,
        (u64, u64),
        Option<gwt::agent_capacity::CapacityUpdate>,
    )> {
        self.project_states
            .values()
            .filter(|state| self.project_context_is_current(&state.context))
            .map(|state| {
                (
                    state.context.clone(),
                    (
                        state.scheduler_list_revision.get(),
                        state.scheduler_status_revision.get(),
                    ),
                    state
                        .scheduler_status_cache
                        .borrow()
                        .as_ref()
                        .map(gwt::agent_capacity::CapacityUpdate::from_status),
                )
            })
            .collect()
    }

    /// Apply an already-prepared overlay without filesystem or prefs access.
    pub(crate) fn scheduler_capacity_changed_events(
        &self,
        context: &ProjectContext,
        revision: (u64, u64),
        update: gwt::agent_capacity::CapacityUpdate,
    ) -> Vec<OutboundEvent> {
        let Some(state) = self.project_state(context) else {
            return Vec::new();
        };
        if !self.project_context_is_current(context)
            || state.scheduler_list_revision.get() != revision.0
            || state.scheduler_status_revision.get() != revision.1
        {
            return Vec::new();
        }
        let Some(mut status) = state.scheduler_status_cache.borrow().clone() else {
            return Vec::new();
        };
        let previous = gwt::agent_capacity::CapacityUpdate::from_status(&status);
        status.agent_capacity = update.capacity.clone();
        if let Some((limit, manual)) = update.limits {
            status.max_active_agents = limit;
            status.max_active_agents_override = manual;
        }
        state
            .scheduler_status_revision
            .set(state.scheduler_status_revision.get().wrapping_add(1));
        state.scheduler_status_cache.replace(Some(status.clone()));
        if !update.changed_from(Some(&previous)) {
            return Vec::new();
        }
        vec![OutboundEvent::project(
            state.context.project_key.clone(),
            BackendEvent::SchedulerStatus {
                status: Box::new(status),
            },
        )]
    }

    #[cfg(test)]
    fn scheduler_capacity_changed_events_with(
        &self,
        project_root: &Path,
        read_capacity: impl FnOnce(&Path) -> gwt::agent_capacity::AgentCapacity,
    ) -> Vec<OutboundEvent> {
        let Some(previous) = self.project_state_for_root(project_root).and_then(|state| {
            state
                .scheduler_status_cache
                .borrow()
                .as_ref()
                .map(gwt::agent_capacity::CapacityUpdate::from_status)
        }) else {
            return Vec::new();
        };
        let update = gwt::agent_capacity::CapacityUpdate::read_with(
            project_root,
            Some(&previous),
            read_capacity,
        );
        let context = self.project_context_for_root(project_root).unwrap();
        let state = self.project_state(&context).unwrap();
        let revision = (
            state.scheduler_list_revision.get(),
            state.scheduler_status_revision.get(),
        );
        self.scheduler_capacity_changed_events(&context, revision, update)
    }

    pub(crate) fn scheduler_daemon_inbox_events(
        &mut self,
        project_root: &Path,
        items: Vec<gwt::SchedulerInboxItem>,
    ) -> Vec<OutboundEvent> {
        let already_broadcast = self
            .project_state_for_root(project_root)
            .is_some_and(|state| {
                state.scheduler_inbox_broadcast_revision.get()
                    == Some(state.scheduler_inbox_revision.get())
                    && state.scheduler_inbox_cache.borrow().as_deref() == Some(items.as_slice())
            });
        if !already_broadcast {
            self.replace_knowledge_monitor_snapshot(project_root, &items);
        }
        // PM delivery can retry on an external observation even when the inbox is unchanged.
        let mut events = self.pm_wake_events(project_root, &items);
        if !already_broadcast {
            if let Some(state) = self.project_state_for_root(project_root) {
                state
                    .scheduler_inbox_broadcast_revision
                    .set(Some(state.scheduler_inbox_revision.get()));
                events.push(OutboundEvent::project(
                    state.context.project_key.clone(),
                    BackendEvent::SchedulerInbox { items },
                ));
                // Which tasks are in line depends on this list as well.
                let status = state.scheduler_status_cache.borrow();
                let told = state.last_hub_autonomy.borrow();
                let queued = told.as_ref().and_then(|told| told.queued_tasks);
                let stale = match (queued, status.as_ref()) {
                    (Some(told), Some(status)) => told as usize != tasks_in_line(state, status),
                    _ => false,
                };
                drop((status, told));
                if stale {
                    events.push(self.hub_state_broadcast());
                }
            }
        }
        events
    }

    fn scheduler_snapshot_events_without_wake(
        &self,
        client_id: Option<&str>,
        project_root: Option<&Path>,
        mut monitor: gwt::SchedulerState,
    ) -> Vec<OutboundEvent> {
        if let Some(root) = project_root {
            monitor.refresh_agent_capacity(root);
        }
        let context = project_root.and_then(|root| self.project_context_for_root(root));
        let mut status = monitor.status_view();
        self.apply_scheduler_launch_profile_status(&mut status, project_root);
        self.fill_update_drain_blocking(&mut status, &monitor);
        self.remember_scheduler_status(project_root, &status);
        let mut attention_events = project_root
            .map(|root| {
                self.project_attention_events(
                    root,
                    status.last_error.as_deref(),
                    status.last_scan_at.as_deref(),
                )
            })
            .unwrap_or_default();
        let status_event = BackendEvent::SchedulerStatus {
            status: Box::new(status),
        };
        let inbox_event = BackendEvent::SchedulerInbox {
            items: monitor.inbox_view_at(&gwt_core::timestamp::UtcTimestamp::now().to_rfc3339()),
        };
        let mut events = match client_id {
            Some(client_id) => vec![
                OutboundEvent::reply(client_id.to_string(), status_event),
                OutboundEvent::reply(client_id.to_string(), inbox_event),
            ],
            None => context
                .map(|context| {
                    vec![
                        OutboundEvent::project(context.project_key.clone(), status_event),
                        OutboundEvent::project(context.project_key, inbox_event),
                    ]
                })
                .unwrap_or_default(),
        };
        attention_events.append(&mut events);
        attention_events
    }

    fn apply_scheduler_launch_profile_status(
        &self,
        status: &mut gwt::SchedulerStatusView,
        project_root: Option<&Path>,
    ) {
        Self::apply_scheduler_launch_profile_status_from_cache(
            status,
            project_root,
            &self.launch_wizard_cache,
        );
    }

    pub(super) fn apply_scheduler_launch_profile_status_from_cache(
        status: &mut gwt::SchedulerStatusView,
        project_root: Option<&Path>,
        cache: &launch::LaunchWizardMemoryCache,
    ) {
        if status.launch_profile_source == gwt::SchedulerLaunchProfileSource::Saved {
            return;
        }
        // Session history is cached, but resolving its repo scope may read Git
        // and path aliases. Prepared launch failures call this on their worker.
        let previous_profiles = project_root
            .map(|project_root| {
                let profiles = cache.previous_profiles(project_root);
                if profiles.repo_local().is_some() {
                    profiles
                } else {
                    let fallback_profile = profiles.preferred_profile().cloned();
                    profiles.with_repo_local(fallback_profile)
                }
            })
            .unwrap_or_else(|| cache.agent_preferences());
        if let Some(profile) = previous_profiles.preferred_profile() {
            status.launch_profile_source = gwt::SchedulerLaunchProfileSource::LastSettings;
            status.launch_profile_summary = gwt::scheduler_launch_profile_summary(profile);
            if status.state == "settings_required" {
                status.state = "idle".to_string();
            }
        } else if status.state == "settings_required" {
            status.launch_profile_summary = "configure before auto start".to_string();
        }
    }

    /// Issue #3906 AC-12: while an update drain is raised, the status view
    /// names what still keeps the host from being quiescent. Only this
    /// process sees the panes, so the daemon's copy stays empty. Computed
    /// only while a drain is up; every other status stays IO-free.
    fn fill_update_drain_blocking(
        &self,
        status: &mut gwt::SchedulerStatusView,
        monitor: &gwt::SchedulerState,
    ) {
        if let Some(drain) = status.update_drain.as_mut() {
            drain.blocking = self.update_drain_blockers(monitor);
            // The last look knows which executions hold the update.
            self.enrich_update_drain_blockers(drain);
        }
    }

    /// Issue #3906 AC-8: the blockers of [`gwt::update_drain::update_quiescence`]
    /// as this process observes them: agent panes that are Running / Starting
    /// (the resident PM pane excluded), pending `AcquireClaim` effects,
    /// Active execution records under live agent worktrees, and a
    /// verification lease held under this process tree.
    fn update_drain_blockers(
        &self,
        monitor: &gwt::SchedulerState,
    ) -> Vec<gwt::update_drain::UpdateBlocker> {
        let snapshot = self.update_quiescence_snapshot(monitor);
        gwt::update_drain::update_quiescence(&snapshot)
            .err()
            .unwrap_or_default()
    }

    fn update_quiescence_snapshot(
        &self,
        monitor: &gwt::SchedulerState,
    ) -> gwt::update_drain::UpdateQuiescenceSnapshot {
        let (panes, worktrees) = self.capture_update_quiescence_inputs();
        Self::read_update_quiescence_snapshot(panes, worktrees, monitor)
    }

    fn window_launch_is_in_flight(&self, window_id: &str) -> bool {
        let pending = self.pending_launch_completions.get(window_id);
        pending.is_some_and(|pending| {
            pending.launch_in_flight && pending.current.load(std::sync::atomic::Ordering::Acquire)
        })
    }

    /// A saved GUI alias is not proof of a physical pane: a failed launch can
    /// leave a Starting row without an owner runtime. The launch itself counts
    /// before its runtime arrives.
    pub(super) fn window_has_a_process(&self, window_id: &str) -> bool {
        let live = |runtime: &WindowRuntime| runtime.child_pid.is_some() && !runtime.exit_confirmed;
        self.runtimes.get(window_id).is_some_and(live) || self.window_launch_is_in_flight(window_id)
    }

    /// Capture GUI-owned observations without reading durable execution or host state.
    pub(super) fn capture_update_quiescence_inputs(
        &self,
    ) -> (
        Vec<gwt::update_drain::PaneObservation>,
        Vec<gwt::update_drain::WorktreeObservation>,
    ) {
        let mut window_ids: Vec<&String> = self.window_lookup.keys().collect();
        window_ids.sort();
        let mut panes: Vec<gwt::update_drain::PaneObservation> = window_ids
            .into_iter()
            .filter_map(|window_id| {
                let address = self.window_lookup.get(window_id)?;
                let tab = self.tab(&address.tab_id)?;
                let window = tab.workspace.window(&address.raw_id)?;
                if !gwt::window_state::uses_agent_hook_state(window.preset) {
                    return None;
                }
                let pending_launch = self.window_launch_is_in_flight(window_id);
                if !self.window_has_a_process(window_id) {
                    return None;
                }
                let resident_pm =
                    self.pm_session_for_root(&tab.project_root)
                        .is_some_and(|pm_session| {
                            window.session_id.as_deref() == Some(pm_session.as_str())
                        });
                Some(gwt::update_drain::PaneObservation {
                    window_id: window_id.clone(),
                    label: format!(
                        "{}: {}",
                        tab.title,
                        window.purpose_title.as_deref().unwrap_or(&window.title)
                    ),
                    state: if pending_launch {
                        WindowProcessStatus::Starting
                    } else {
                        self.window_status(window_id).unwrap_or(window.status)
                    },
                    resident_pm,
                    work: self.work_in_window(window_id),
                })
            })
            .collect();
        if self.agent_maintenance.busy {
            panes.push(gwt::update_drain::PaneObservation {
                window_id: "agent-maintenance".into(),
                label: "Agent maintenance process".into(),
                state: WindowProcessStatus::Running,
                resident_pm: false,
                work: Default::default(),
            });
        }
        let worktrees = self
            .active_agent_sessions
            .values()
            .map(|session| gwt::update_drain::WorktreeObservation {
                path: session.worktree_path.clone(),
                work: self.work_in_window(&session.window_id),
            })
            .collect();
        (panes, worktrees)
    }

    /// What the screens call the work of a window while an update waits for it.
    pub(super) fn work_in_window(&self, window_id: &str) -> gwt::update_drain::BlockedWork {
        let window = self.window_lookup.get(window_id).and_then(|address| {
            let tab = self.tab(&address.tab_id)?;
            tab.workspace.window(&address.raw_id)
        });
        gwt::update_drain::BlockedWork {
            project_key: self
                .project_key_for_window(window_id)
                .map(ToString::to_string),
            issue_number: window.and_then(|window| window.linked_issue_number),
            title: window.and_then(|window| window.purpose_title.clone()),
            elsewhere: false,
        }
    }

    /// Look which agents work, for [`Self::held_executions`].
    fn observe_quiet_executions(&mut self, now: gwt_core::timestamp::UtcTimestamp) {
        let mut worktrees = std::collections::BTreeMap::new();
        for session in self.active_agent_sessions.values() {
            let id = &session.window_id;
            // What a window says stands still while its project is not connected.
            let connected = self
                .window_lookup
                .get(id)
                .and_then(|address| self.project_context(&address.tab_id))
                .and_then(|context| self.project_state(&context))
                .and_then(|state| state.project_owner_health.as_ref())
                .is_none_or(|health| {
                    health.state == gwt::protocol::ProjectOwnerHealthState::Healthy
                });
            let works = self.window_has_a_process(id)
                && matches!(
                    self.window_status(id),
                    Some(WindowProcessStatus::Running | WindowProcessStatus::Starting)
                );
            let busy = works
                || !connected
                || self.window_launch_is_in_flight(id)
                || self.restore_launch_windows.contains_key(id);
            *worktrees
                .entry(session.worktree_path.clone())
                .or_insert(false) |= busy;
        }
        self.quiet_executions
            .observe(now.timestamp().max(0) as u64, &worktrees);
    }

    fn held_executions(&self) -> Vec<HeldExecution> {
        self.active_agent_sessions
            .values()
            .map(|session| {
                let id = &session.window_id;
                HeldExecution {
                    worktree: session.worktree_path.clone(),
                    session_id: session.session_id.clone(),
                    quiet_secs: self.quiet_executions.quiet_secs(&session.worktree_path),
                    asks: self.window_status(id) == Some(WindowProcessStatus::Waiting),
                    child_pid: self
                        .window_has_a_process(id)
                        .then(|| self.runtimes.get(id)?.child_pid)
                        .flatten(),
                }
            })
            .collect()
    }

    fn pending_acquire_claims(monitor: &gwt::SchedulerState) -> Vec<u64> {
        monitor
            .pending_effects()
            .iter()
            .filter_map(|effect| match &effect.payload {
                gwt::SchedulerEffectPayload::AcquireClaim { issue_number, .. } => {
                    Some(*issue_number)
                }
                _ => None,
            })
            .collect()
    }

    /// Complete the captured snapshot on a worker when preparing a launch result.
    pub(super) fn read_update_quiescence_snapshot(
        panes: Vec<gwt::update_drain::PaneObservation>,
        worktrees: Vec<gwt::update_drain::WorktreeObservation>,
        monitor: &gwt::SchedulerState,
    ) -> gwt::update_drain::UpdateQuiescenceSnapshot {
        let pending_acquire_claims = Self::pending_acquire_claims(monitor);
        let mut active_executions: Vec<_> = worktrees
            .into_iter()
            .filter_map(|mut worktree| {
                let record = gwt::cli::execution_state::load(&worktree.path).ok()??;
                let active = gwt::cli::execution_state::ExecutionControlStatus::Active;
                (worktree.work.issue_number).get_or_insert(record.owner_number);
                (record.status == active).then_some(worktree)
            })
            .collect();
        active_executions.sort_by(|left, right| left.path.cmp(&right.path));
        active_executions.dedup_by(|left, right| left.path == right.path);
        let held_verification_leases =
            gwt_core::index_coordinator::IndexCoordinator::open_default_verification()
                .ok()
                .and_then(|coordinator| coordinator.heavy_lease_status().ok())
                .filter(|lease| lease.held && !lease.expired)
                .filter(|lease| {
                    lease.owner.as_ref().is_some_and(|owner| {
                        gwt::process::is_descendant_of(owner.pid, std::process::id())
                            .unwrap_or(true)
                    })
                })
                .and_then(|lease| lease.lease_id)
                .into_iter()
                .collect();
        gwt::update_drain::UpdateQuiescenceSnapshot {
            panes,
            pending_acquire_claims,
            active_executions,
            held_verification_leases,
        }
    }

    pub(crate) fn record_update_apply_observation(&self, version: &str, stage: &str, reason: &str) {
        let contexts = self.project_contexts();
        if contexts.is_empty() {
            record_pending_update_observation(
                version,
                None,
                stage,
                reason,
                gwt_core::timestamp::UtcTimestamp::now(),
                None,
            );
        }
        for context in contexts {
            record_pending_update_observation(
                version,
                Some(&context.project_root),
                stage,
                reason,
                gwt_core::timestamp::UtcTimestamp::now(),
                None,
            );
        }
    }

    /// Issue #3906 AC-3: a staged update (manifest persisted) raises the
    /// `Auto` update drain when Issues runs unattended and
    /// auto-apply is on (the default while autonomous). Issue #4376 AC-1 /
    /// AC-2: an attended monitor raises the same drain when the download of
    /// a manual Update click lands while the host is not quiescent (agent
    /// panes running, claims pending, ...), so the click waits for the
    /// agents instead of restarting over them; a quiet host keeps the ready
    /// modal's Restart now. AC-5 / AC-6: an install that needs elevation, or
    /// a version whose apply already failed, is refused unattended and falls
    /// back to the manual button with a notice.
    pub(crate) fn update_staged_events(&mut self, version: &str) -> Vec<OutboundEvent> {
        let refusal = Self::staged_update_refusal(version);
        self.update_staged_events_at(version, refusal, gwt_core::timestamp::UtcTimestamp::now())
    }

    #[cfg(test)]
    pub(crate) fn update_staged_events_with(
        &mut self,
        version: &str,
        refusal: Option<gwt::update_drain::UpdateAutoApplyRefusal>,
    ) -> Vec<OutboundEvent> {
        self.update_staged_events_at(version, refusal, gwt_core::timestamp::UtcTimestamp::now())
    }

    fn staged_update_refusal(version: &str) -> Option<gwt::update_drain::UpdateAutoApplyRefusal> {
        let last_failed_version = gwt_core::update::load_own_update_apply_result()
            .filter(|result| result.outcome == gwt_core::update::UpdateApplyOutcome::Failure)
            .map(|result| result.to_version);
        gwt::update_drain::auto_apply_refusal(
            gwt_core::update::load_pending_update_manifest().is_some_and(|manifest| {
                std::env::current_exe().map_or(true, |exe| {
                    gwt_core::update::prepared_payload_requires_elevation(&manifest.payload, &exe)
                })
            }),
            last_failed_version.as_deref(),
            version,
        )
    }

    /// The drain rides the same `config_set` control the operator uses, so
    /// daemon and local fallback agree; nothing about launches in flight
    /// changes (#4037). Sends nothing to the event loop: the only automatic
    /// route to a restart is [`Self::update_drain_tick_events`] (#4076 AC-2).
    fn update_staged_events_at(
        &mut self,
        version: &str,
        refusal: Option<gwt::update_drain::UpdateAutoApplyRefusal>,
        now: gwt_core::timestamp::UtcTimestamp,
    ) -> Vec<OutboundEvent> {
        let automatic = self
            .update_download_in_flight
            .as_deref()
            .map(|client_id| client_id == UPDATE_AUTO_APPLY_CLIENT_ID)
            .unwrap_or_else(|| self.automatic_updates_enabled());
        if gwt_core::update::load_pending_update_manifest()
            .is_some_and(|manifest| manifest.version == version && manifest.auto_apply_deferred)
        {
            return self
                .release_update_auto_apply_events(version, UpdateAutoApplyRelease::Deferred);
        }
        let enabled = self.automatic_updates_enabled();
        if automatic && !(enabled && self.update_hours.is_open(now)) {
            if !enabled {
                // Switched off while it was downloaded.
                self.automatic_update_watch.switched_on(false);
            }
            return Vec::new();
        }
        let mut events = Vec::new();
        let contexts = self.project_contexts();
        if contexts.is_empty() {
            record_pending_update_observation(
                version,
                None,
                "pending_refused",
                "no open project; automatic drain is unavailable",
                gwt_core::timestamp::UtcTimestamp::now(),
                None,
            );
        }
        for context in contexts {
            events.extend(self.update_staged_events_for_project(
                &context,
                version,
                refusal.clone(),
                automatic,
            ));
        }
        Self::deduplicate_update_host_events(events)
    }

    fn update_staged_events_for_project(
        &mut self,
        context: &ProjectContext,
        version: &str,
        refusal: Option<gwt::update_drain::UpdateAutoApplyRefusal>,
        automatic: bool,
    ) -> Vec<OutboundEvent> {
        let project_root = context.project_root.clone();
        let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&project_root);
        let observe = |stage: &str, reason: &str| {
            record_pending_update_observation(
                version,
                Some(&project_root),
                stage,
                reason,
                gwt_core::timestamp::UtcTimestamp::now(),
                None,
            );
        };
        let prefs = match gwt::load_scheduler_prefs(&prefs_path) {
            Ok(prefs) => prefs,
            Err(error) => {
                observe(
                    "pending_failed",
                    &format!("cannot load update drain preferences: {error}"),
                );
                return Vec::new();
            }
        };
        if !automatic {
            // Issue #4376 AC-1 / AC-2 / AC-3: a manual Update click waits for
            // the agents that are running. The payload is staged; when the
            // host is not quiescent right now, the click joins the `Auto`
            // drain below exactly like the unattended path — new launches
            // are held (#4037), agents are never stopped, and the drain tick
            // applies once the same quiescence check clears. A quiet host
            // keeps the ready modal's Restart now.
            let monitor =
                gwt::SchedulerState::with_prefs(gwt::SchedulerConfig::default(), prefs.clone());
            if self.update_drain_blockers(&monitor).is_empty() {
                observe(
                    "pending_waiting",
                    "automatic apply disabled; waiting for manual Restart now",
                );
                return Vec::new();
            }
            tracing::info!(
                target: "gwt::update",
                version,
                "manual update click landed on a busy host; joining the update drain"
            );
        }
        if let Some(refusal) = refusal {
            observe("pending_refused", &refusal.notice(version));
            tracing::warn!(
                target: "gwt::update",
                version,
                ?refusal,
                "staged update is not applied automatically; manual update button kept"
            );
            if refusal == gwt::update_drain::UpdateAutoApplyRefusal::RequiresElevation {
                return self.release_update_auto_apply_events(
                    version,
                    UpdateAutoApplyRelease::RequiresElevation,
                );
            }
            return vec![update_notice("warn", refusal.notice(version))];
        }
        self.begin_update_drain_for_project(context, version, prefs, automatic)
            .0
    }

    fn begin_update_drain_for_project(
        &mut self,
        context: &ProjectContext,
        version: &str,
        prefs: gwt::SchedulerPrefs,
        automatic: bool,
    ) -> (Vec<OutboundEvent>, bool) {
        let project_root = context.project_root.clone();
        let observe = |stage: &str, reason: &str| {
            record_pending_update_observation(
                version,
                Some(&project_root),
                stage,
                reason,
                gwt_core::timestamp::UtcTimestamp::now(),
                None,
            );
        };
        tracing::info!(
            target: "gwt::update",
            version,
            "staged update raises Issues update drain (autonomous auto-apply)"
        );
        let Some(state) = self.project_state_mut(context) else {
            observe(
                "pending_failed",
                "project state unavailable while starting drain",
            );
            return (Vec::new(), false);
        };
        state.update_auto_apply.reset();
        let version = version.to_string();
        let publication = self.publish_project_scheduler_control(
            context,
            serde_json::json!({
                "config_set": {
                    "update_drain": { "reason": "auto", "version": version, "automatic": automatic },
                }
            }),
        );
        let mut events = match publication {
            Ok(()) => Vec::new(),
            Err(error) if error.allows_local_fallback() => {
                let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds();
                match self.commit_local_scheduler_control(context, |monitor| {
                    monitor.set_update_drain_with_origin(
                        gwt::SchedulerUpdateDrainReason::Auto,
                        &version,
                        &now,
                        Some(automatic),
                    );
                }) {
                    Ok((monitor, ())) => {
                        self.scheduler_snapshot_events_for(None, Some(&project_root), monitor)
                    }
                    Err(local_error) => {
                        observe(
                            "pending_failed",
                            &format!("cannot commit update drain: {local_error}"),
                        );
                        return (
                            self.scheduler_control_error_events(
                                Some(&context.project_root),
                                None,
                                local_error,
                                "update-drain",
                                None,
                            ),
                            false,
                        );
                    }
                }
            }
            Err(error) => {
                observe(
                    "pending_failed",
                    &format!("cannot publish update drain: {error}"),
                );
                return (
                    self.scheduler_control_error_events(
                        Some(&context.project_root),
                        None,
                        error,
                        "update-drain",
                        None,
                    ),
                    false,
                );
            }
        };
        let monitor = gwt::SchedulerState::with_prefs(gwt::SchedulerConfig::default(), prefs);
        if let Ok(blockers) = serde_json::to_string(&self.update_drain_blockers(&monitor)) {
            gwt_core::update::log_update_event(
                "drain_started",
                &[
                    ("version", &version),
                    ("project_root", &project_root.to_string_lossy()),
                    ("blockers", &blockers),
                ],
            );
        }
        let now = gwt_core::timestamp::UtcTimestamp::now();
        record_pending_update_observation(
            &version,
            Some(&project_root),
            "pending_waiting",
            "waiting for drain evaluation",
            now,
            Some(
                now + time::Duration::seconds(
                    terminal_convergence::TERMINAL_CONVERGENCE_TICK.as_secs() as i64,
                ),
            ),
        );
        // AC-12: drain start is a notification-center record.
        events.push(update_notice(
            "info",
            format!(
                "Update v{version} staged — draining agents before applying automatically; new launches are held."
            ),
        ));
        (events, true)
    }

    /// Issue #3906 AC-2 / AC-7 / AC-8 / AC-9 (#4076 AC-2 / AC-5): one drain
    /// tick. For each project holding an `Auto` update drain, observe
    /// the host, and act on the planner's step: warn with the blockers when
    /// the drain has lasted `update_drain_notify_after_secs`, announce the
    /// cancel grace once the host is quiescent, and request the graceful
    /// apply through `ApplyUpdateDrained` when the grace elapsed. Agents are
    /// never stopped here.
    pub(crate) fn update_drain_tick_events(&mut self) -> Vec<OutboundEvent> {
        self.update_drain_tick_events_at(gwt_core::timestamp::UtcTimestamp::now())
    }

    pub(crate) fn update_drain_tick_events_at(
        &mut self,
        now: gwt_core::timestamp::UtcTimestamp,
    ) -> Vec<OutboundEvent> {
        self.observe_quiet_executions(now);
        if self.update_drain_scan_in_flight {
            return Vec::new();
        }
        let contexts = self.project_contexts();
        if contexts.is_empty() {
            return Vec::new();
        }
        let opened = if self.update_hours.just_opened(now) {
            self.take_up_waiting_update_events(now)
        } else if self.automatic_update_watch.settings_changed() {
            self.automatic_updates_switched_on_events(now)
        } else {
            Vec::new()
        };
        let (panes, worktrees) = self.capture_update_quiescence_inputs();
        let held = self.held_executions();
        let sessions_dir = self.sessions_dir.clone();
        let restoring_session_ids = self.restoring_session_ids();
        // Only a raised drain reads the host's executions and leases; one of
        // another reason still shows them as its blockers (Issue #8121).
        let drain_shown = contexts.iter().any(|context| {
            self.project_state(context).is_some_and(|state| {
                state
                    .scheduler_status_cache
                    .borrow()
                    .as_ref()
                    .is_some_and(|status| status.update_drain.is_some())
            })
        });
        let proxy = self.proxy.clone();
        let supervisor = self.daemon_supervisor.clone();
        self.update_drain_scan_in_flight = true;
        let spawn = self.blocking_tasks.try_spawn_reading(move || {
            let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
                gwt_core::operation_deadline::now() + UPDATE_DRAIN_SCAN_BUDGET,
            );
            let observations = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let drains: Vec<_> = contexts
                    .into_iter()
                    .map(|context| {
                        let drain = Self::read_project_auto_update_drain(&context);
                        (context, drain)
                    })
                    .collect();
                // Update recovery cannot depend on enabled Issues scans. Use
                // the same exact holder/runtime revalidation on this worker,
                // retaining admitted restores until their launch completes.
                if drains.iter().any(|(_, drain)| drain.is_some()) {
                    let folders: Vec<_> = worktrees.iter().map(|it| it.path.clone()).collect();
                    supervisor.reap_before_update(|| {
                        startup::reap_defunct_active_generations(
                            &sessions_dir,
                            &folders,
                            &[],
                            &restoring_session_ids,
                            startup::GenerationReaperFailureLog::Debug,
                        );
                    });
                }
                // They are the same for every project of this tick.
                let host_read = drain_shown || drains.iter().any(|(_, drain)| drain.is_some());
                let host = if host_read {
                    let mut host = Self::read_update_quiescence_snapshot(
                        panes,
                        worktrees,
                        &gwt::SchedulerState::with_prefs(
                            gwt::SchedulerConfig::default(),
                            Default::default(),
                        ),
                    );
                    host.active_executions.retain(|worktree| {
                        held.iter().any(|execution| {
                            execution.worktree == worktree.path
                                && execution.holds_update(&sessions_dir, now)
                        })
                    });
                    host
                } else {
                    gwt::update_drain::UpdateQuiescenceSnapshot {
                        panes,
                        ..Default::default()
                    }
                };
                drains
                    .into_iter()
                    .filter_map(|(context, drain)| {
                        let mut snapshot = host.clone();
                        if let Some((prefs, _)) = &drain {
                            snapshot.pending_acquire_claims =
                                Self::pending_acquire_claims(&gwt::SchedulerState::with_prefs(
                                    gwt::SchedulerConfig::default(),
                                    prefs.clone(),
                                ));
                        }
                        if let Err(error) =
                            gwt_core::operation_deadline::ensure_remaining("update drain scan")
                        {
                            tracing::warn!(%error, "discarding expired update drain observation");
                            return None;
                        }
                        Some(UpdateDrainObservation {
                            context,
                            drain,
                            snapshot,
                            host_read,
                        })
                    })
                    .collect()
            }))
            .unwrap_or_else(|_| {
                tracing::warn!("update drain observer panicked; automatic apply deferred");
                Vec::new()
            });
            proxy.send(UserEvent::UpdateDrainObserved { now, observations });
        });
        if let Err(error) = spawn {
            self.update_drain_scan_in_flight = false;
            tracing::warn!(%error, "failed to spawn update drain observer");
        }
        opened
    }

    /// Take up what waited for automatic updates, if they are on now and were
    /// not at the last look. Outside the update hours it goes on waiting.
    pub(crate) fn automatic_updates_switched_on_events(
        &mut self,
        now: gwt_core::timestamp::UtcTimestamp,
    ) -> Vec<OutboundEvent> {
        let enabled = self.automatic_updates_enabled();
        if self.automatic_update_watch.switched_on(enabled) && self.update_hours.is_open(now) {
            self.take_up_waiting_update_events(now)
        } else {
            Vec::new()
        }
    }

    /// The hours began, or automatic updates were switched on: take up what
    /// waited for that. A release is announced once, so one found before is
    /// downloaded from here, and one that was downloaded before holds new tasks
    /// again. One the person called off stays off, and with automatic updates
    /// switched off nothing begins by itself.
    fn take_up_waiting_update_events(
        &mut self,
        now: gwt_core::timestamp::UtcTimestamp,
    ) -> Vec<OutboundEvent> {
        if !self.automatic_updates_enabled() {
            self.automatic_update_watch.switched_on(false);
            return Vec::new();
        }
        let Some(manifest) = gwt_core::update::load_pending_update_manifest() else {
            if self.update_download_in_flight.is_none() {
                self.start_automatic_update_download_at(now);
            }
            return Vec::new();
        };
        let current = gwt_core::update::effective_current_version();
        if manifest.origin != gwt_core::update::PendingUpdateOrigin::Automatic
            || manifest.auto_apply_deferred
            || !gwt_core::update::pending_version_is_newer(&manifest.version, &current)
            || self.automatic_update_watch.is_called_off(&manifest.version)
            || self
                .project_states
                .values()
                .any(|state| state.update_auto_apply.is_cancelled(&manifest.version))
        {
            return Vec::new();
        }
        let refusal = Self::staged_update_refusal(&manifest.version);
        self.update_staged_events_at(&manifest.version, refusal, now)
    }

    /// Release the hold of an automatic update whose hours ended, or that was
    /// switched off. Agents may start tasks again, and the update stays staged
    /// until the next hours begin or until it is switched on again.
    pub(super) fn set_automatic_update_aside_events(
        &mut self,
        context: &ProjectContext,
        version: &str,
        config_token: &str,
    ) -> Vec<OutboundEvent> {
        let scheduled = self
            .project_state(context)
            .is_some_and(|state| state.update_auto_apply.is_scheduled_for(version));
        let mut events =
            match self.release_update_auto_apply_for_project(context, version, config_token) {
                Ok(events) => events,
                Err(error) => {
                    return self.scheduler_control_error_events(
                        Some(&context.project_root),
                        None,
                        error,
                        "update-drain",
                        None,
                    )
                }
            };
        if let Some(state) = self.project_state_mut(context) {
            state.update_auto_apply.allow_again();
        }
        if self.automatic_updates_enabled() {
            events.push(update_notice(
                "info",
                format!("Update v{version} waits until 23:00, when gwt may update again. New tasks start as usual."),
            ));
        }
        if scheduled {
            events.push(OutboundEvent::broadcast(BackendEvent::UpdateAutoApply {
                version: version.to_string(),
                phase: gwt::protocol::UpdateAutoApplyPhase::Cancelled,
                grace_secs: None,
            }));
        }
        events
    }

    pub(crate) fn update_drain_observed_events(
        &mut self,
        now: gwt_core::timestamp::UtcTimestamp,
        observations: Vec<UpdateDrainObservation>,
    ) -> Vec<OutboundEvent> {
        self.update_drain_scan_in_flight = false;
        if let Some(manifest) = gwt_core::update::load_pending_update_manifest()
            .filter(|manifest| manifest.auto_apply_deferred)
        {
            return self.release_update_auto_apply_events(
                &manifest.version,
                UpdateAutoApplyRelease::Deferred,
            );
        }
        if let Some(observation) = observations
            .iter()
            .find(|observation| self.project_context_is_current(&observation.context))
        {
            // Reuse the same worker observation as automatic apply. Status
            // callbacks only refresh GUI panes and never scan leases or ECRs.
            self.update_drain_host_blockers = observation.host_read.then(|| {
                gwt::update_drain::update_quiescence(&observation.snapshot)
                    .err()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|blocker| {
                        matches!(
                            blocker,
                            gwt::update_drain::UpdateBlocker::ActiveExecution { .. }
                                | gwt::update_drain::UpdateBlocker::HeldVerificationLease { .. }
                        )
                    })
                    .collect()
            });
        }
        // A launch can arrive while the durable scan is running. Recheck GUI-owned
        // activity before planning an apply; never trust its older pane snapshot.
        let (panes, _) = self.capture_update_quiescence_inputs();
        let mut events = Vec::new();
        for mut observation in observations {
            if !self.project_context_is_current(&observation.context) {
                continue;
            }
            observation.snapshot.panes = panes.clone();
            events.extend(self.update_drain_tick_events_for_project(observation, now));
        }
        // A disabled project withdraws its schedule, while another project
        // may still own the host announcement for the same version.
        events.retain(|event| {
            let BackendEvent::UpdateAutoApply {
                version,
                phase: gwt::protocol::UpdateAutoApplyPhase::Cancelled,
                ..
            } = &event.event
            else {
                return true;
            };
            !self.project_contexts().iter().any(|context| {
                self.project_state(context)
                    .is_some_and(|state| state.update_auto_apply.is_scheduled_for(version))
                    && self
                        .project_auto_update_drain(context)
                        .is_some_and(|(prefs, drain)| {
                            drain.version == *version
                                && (!drain.automatic.unwrap_or(prefs.autonomous_mode)
                                    || prefs.enabled)
                        })
            })
        });
        let events = Self::deduplicate_update_host_events(events);
        for event in &events {
            if let BackendEvent::UpdateAutoApply {
                version,
                phase: gwt::protocol::UpdateAutoApplyPhase::Applying,
                ..
            } = &event.event
            {
                let automatic = self
                    .project_contexts()
                    .iter()
                    .filter_map(|context| self.project_auto_update_drain(context))
                    .filter(|(_, drain)| drain.version == *version)
                    .all(|(prefs, drain)| drain.automatic.unwrap_or(prefs.autonomous_mode));
                self.proxy.send(UserEvent::ApplyUpdateDrained {
                    version: version.clone(),
                    automatic,
                });
            }
        }
        events
    }

    fn update_drain_tick_events_for_project(
        &mut self,
        observation: UpdateDrainObservation,
        now: gwt_core::timestamp::UtcTimestamp,
    ) -> Vec<OutboundEvent> {
        let context = &observation.context;
        let Some((prefs, drain)) = observation.drain else {
            if let Some(state) = self.project_state_mut(context) {
                state.update_auto_apply.reset();
            }
            return Vec::new();
        };
        let automatic = drain.automatic.unwrap_or(prefs.autonomous_mode);
        if automatic && !prefs.enabled {
            let withdrawn = self.project_state_mut(context).is_some_and(|state| {
                let scheduled = state.update_auto_apply.is_scheduled_for(&drain.version);
                state.update_auto_apply.reset();
                scheduled
            });
            return if withdrawn {
                vec![OutboundEvent::broadcast(BackendEvent::UpdateAutoApply {
                    version: drain.version,
                    phase: gwt::protocol::UpdateAutoApplyPhase::Cancelled,
                    grace_secs: None,
                })]
            } else {
                Vec::new()
            };
        }
        let enabled = self.automatic_updates_enabled();
        if automatic && !(enabled && self.update_hours.is_open(now)) {
            if !enabled {
                self.automatic_update_watch.switched_on(false);
            }
            return self.set_automatic_update_aside_events(
                context,
                &drain.version,
                &prefs.config_token(),
            );
        }
        let outcome = gwt::update_drain::update_quiescence(&observation.snapshot);
        let wait_reason = match &outcome {
            Ok(()) => "waiting for consecutive quiet observations or apply grace".to_string(),
            Err(blockers) => serde_json::to_string(blockers)
                .unwrap_or_else(|_| "host is not quiescent".to_string()),
        };
        let drained_for_secs = gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(&drain.since)
            .ok()
            .map(|since| (now - since).whole_seconds().max(0) as u64)
            .unwrap_or(0);
        let Some(state) = self.project_state_mut(context) else {
            return Vec::new();
        };
        let cancelled = state.update_auto_apply.is_cancelled(&drain.version);
        let step = state
            .update_auto_apply
            .tick(gwt::update_drain::UpdateAutoApplyObservation {
                version: &drain.version,
                now_secs: now.timestamp().max(0) as u64,
                drained_for_secs,
                outcome,
                notify_after_secs: prefs.autonomous_tuning.update_drain_notify_after_secs,
                grace_secs: gwt::update_drain::DEFAULT_AUTO_APPLY_GRACE_SECS,
            });
        let version = drain.version.clone();
        let (stage, reason, next) = if cancelled {
            (
                "pending_refused",
                "automatic apply cancelled; waiting for manual Restart now".to_string(),
                None,
            )
        } else {
            let next = Some(
                now + time::Duration::seconds(
                    terminal_convergence::TERMINAL_CONVERGENCE_TICK.as_secs() as i64,
                ),
            );
            match &step {
                gwt::update_drain::UpdateAutoApplyStep::Apply => (
                    "pending_applying",
                    "host quiescent and grace elapsed".to_string(),
                    None,
                ),
                gwt::update_drain::UpdateAutoApplyStep::Scheduled { apply_at_secs } => (
                    "pending_scheduled",
                    format!("automatic apply scheduled at unix time {apply_at_secs}"),
                    next,
                ),
                _ => ("pending_waiting", wait_reason, next),
            }
        };
        // Record identities when the bounded warning fires or a scheduled
        // apply is postponed, rather than writing the same blockers each tick.
        let blockers = if let gwt::update_drain::UpdateAutoApplyStep::StillDraining(blockers)
        | gwt::update_drain::UpdateAutoApplyStep::Postponed(blockers) = &step
        {
            serde_json::to_string(blockers).ok()
        } else {
            None
        };
        let log_version = version.clone();
        let project_root = context.project_root.clone();
        let logged = self.blocking_tasks.try_spawn(move || {
            record_pending_update_observation(
                &log_version,
                Some(&project_root),
                stage,
                &reason,
                now,
                next,
            );
            if let Some(blockers) = blockers {
                gwt_core::update::log_update_event(
                    "drain_blocked",
                    &[
                        ("version", &log_version),
                        ("project_root", &project_root.to_string_lossy()),
                        ("blockers", &blockers),
                    ],
                );
            }
        });
        if let Err(error) = logged {
            tracing::warn!(%error, "cannot spawn update drain logging worker");
        }
        let blocker_list = |blockers: &[gwt::update_drain::UpdateBlocker]| {
            blockers
                .iter()
                .map(|blocker| match blocker {
                    gwt::update_drain::UpdateBlocker::ActivePane { window_id, .. } => format!(
                        "{blocker} [{window_id}] — let the agent finish; inspect its pane if stalled"
                    ),
                    gwt::update_drain::UpdateBlocker::PendingAcquireClaim { .. } => format!(
                        "{blocker} — wait for the claim to settle; inspect Issues status if stalled"
                    ),
                    gwt::update_drain::UpdateBlocker::ActiveExecution { .. } => format!(
                        "{blocker} — have the owning agent verify and settle its execution"
                    ),
                    gwt::update_drain::UpdateBlocker::HeldVerificationLease { .. } => format!(
                        "{blocker} — wait for the owning verification to finish"
                    ),
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        match step {
            gwt::update_drain::UpdateAutoApplyStep::Idle => Vec::new(),
            gwt::update_drain::UpdateAutoApplyStep::StillDraining(blockers) => {
                vec![update_notice(
                    "warn",
                    format!(
                        "Update v{version} still pending after {} min; new launches are held — waiting for: {}. Agents are never stopped automatically.",
                        drained_for_secs / 60,
                        blocker_list(&blockers)
                    ),
                )]
            }
            gwt::update_drain::UpdateAutoApplyStep::Scheduled { .. } => {
                let grace = gwt::update_drain::DEFAULT_AUTO_APPLY_GRACE_SECS;
                vec![
                    update_notice(
                        "info",
                        format!(
                            "Update v{version} applies in {grace} s — the host is quiet. Cancel from the update banner to keep this gwt running."
                        ),
                    ),
                    OutboundEvent::broadcast(BackendEvent::UpdateAutoApply {
                        version,
                        phase: gwt::protocol::UpdateAutoApplyPhase::Scheduled,
                        grace_secs: Some(grace),
                    }),
                ]
            }
            gwt::update_drain::UpdateAutoApplyStep::Postponed(blockers) => vec![
                update_notice(
                    "info",
                    format!(
                        "Update v{version} automatic apply postponed; new launches are held — waiting for: {}.",
                        blocker_list(&blockers)
                    ),
                ),
                OutboundEvent::broadcast(BackendEvent::UpdateAutoApply {
                    version,
                    phase: gwt::protocol::UpdateAutoApplyPhase::Postponed,
                    grace_secs: None,
                }),
            ],
            gwt::update_drain::UpdateAutoApplyStep::Apply => {
                tracing::info!(
                    target: "gwt::update",
                    version,
                    "host quiescent and grace elapsed; requesting graceful update apply"
                );
                vec![
                    update_notice(
                        "info",
                        format!("Update v{version} applying now — gwt restarts and resumes."),
                    ),
                    OutboundEvent::broadcast(BackendEvent::UpdateAutoApply {
                        version,
                        phase: gwt::protocol::UpdateAutoApplyPhase::Applying,
                        grace_secs: None,
                    }),
                ]
            }
        }
    }

    /// A project's prefs and its `Auto` update drain, if raised.
    fn project_auto_update_drain(
        &self,
        context: &ProjectContext,
    ) -> Option<(gwt::SchedulerPrefs, gwt::SchedulerUpdateDrain)> {
        Self::read_project_auto_update_drain(context)
    }

    fn read_project_auto_update_drain(
        context: &ProjectContext,
    ) -> Option<(gwt::SchedulerPrefs, gwt::SchedulerUpdateDrain)> {
        let project_root = &context.project_root;
        let prefs = match gwt::scheduler::load_scheduler_prefs_for_running_version(
            &gwt::scheduler_prefs_path_for_repo_path(project_root),
        ) {
            Ok(prefs) => prefs,
            Err(error) => {
                if let Some(manifest) = gwt_core::update::load_pending_update_manifest() {
                    record_pending_update_observation(
                        &manifest.version,
                        Some(project_root),
                        "pending_failed",
                        &format!("cannot read update drain preferences: {error}"),
                        gwt_core::timestamp::UtcTimestamp::now(),
                        None,
                    );
                }
                return None;
            }
        };
        let drain = prefs
            .update_drain
            .clone()
            .filter(|drain| drain.reason == gwt::SchedulerUpdateDrainReason::Auto)?;
        Some((prefs, drain))
    }

    /// Issue #3906 AC-7 / AC-13 (#4076 AC-2): the user cancelled the
    /// automatic apply from the update banner.
    fn cancel_update_auto_apply_events(&mut self) -> Vec<OutboundEvent> {
        let versions: std::collections::BTreeSet<String> = self
            .project_contexts()
            .iter()
            .filter_map(|context| self.project_auto_update_drain(context))
            .map(|(_, drain)| drain.version)
            .collect();
        if versions.is_empty() {
            return vec![update_notice(
                "info",
                "No automatic update apply is pending.".to_string(),
            )];
        }
        let mut events = Vec::new();
        for version in versions {
            self.automatic_update_watch.call_off(&version);
            events.extend(
                self.release_update_auto_apply_events(&version, UpdateAutoApplyRelease::Cancelled),
            );
        }
        events
    }

    /// Release the `Auto` update drain for `version` without applying: the
    /// planner forgets the version, the hold is cleared through the same
    /// control the operator uses (launches resume), and the CTA plus the
    /// notification center learn why. The staged payload, when still on
    /// disk, stays available to the manual update button.
    pub(crate) fn release_update_auto_apply_events(
        &mut self,
        version: &str,
        release: UpdateAutoApplyRelease,
    ) -> Vec<OutboundEvent> {
        self.try_release_update_auto_apply_events(version, release)
            .unwrap_or_else(|(_, events)| events)
    }

    fn try_release_update_auto_apply_events(
        &mut self,
        version: &str,
        release: UpdateAutoApplyRelease,
    ) -> Result<Vec<OutboundEvent>, (String, Vec<OutboundEvent>)> {
        let mut events = Vec::new();
        let mut released = false;
        for context in self.project_contexts() {
            if release == UpdateAutoApplyRelease::Deferred
                && self
                    .project_state(&context)
                    .is_some_and(|state| state.update_auto_apply.is_cancelled(version))
            {
                continue;
            }
            match self.project_auto_update_drain(&context) {
                Some((prefs, drain)) if drain.version == version => {
                    if release == UpdateAutoApplyRelease::Deferred {
                        if !drain.automatic.unwrap_or(prefs.autonomous_mode) {
                            if let Some(state) = self.project_state_mut(&context) {
                                if state.update_auto_apply.is_scheduled_for(version) {
                                    state.update_auto_apply.reset();
                                    released = true;
                                }
                            }
                            continue;
                        }
                        if !prefs.enabled {
                            if let Some(state) = self.project_state_mut(&context) {
                                if state.update_auto_apply.is_scheduled_for(version) {
                                    state.update_auto_apply.cancel(version);
                                    released = true;
                                }
                            }
                            continue;
                        }
                    }
                    match self.release_update_auto_apply_for_project(
                        &context,
                        version,
                        &prefs.config_token(),
                    ) {
                        Ok(project_events) => {
                            events.extend(project_events);
                            released = true;
                        }
                        Err(error) => {
                            let message = error.to_string();
                            events.extend(self.scheduler_control_error_events(
                                Some(&context.project_root),
                                None,
                                error,
                                "update-drain",
                                None,
                            ));
                            return Err((message, events));
                        }
                    }
                }
                None => {
                    // A config clear can remove the hold before the runtime
                    // observes the matching manifest's deferral.
                    if let Some(state) = self.project_state_mut(&context) {
                        if state.update_auto_apply.is_scheduled_for(version) {
                            state.update_auto_apply.cancel(version);
                            released = true;
                        }
                    }
                }
                Some(_) => {}
            }
        }
        if release == UpdateAutoApplyRelease::DownloadCancelled
            || (release == UpdateAutoApplyRelease::Deferred && !released)
        {
            return Ok(events);
        }
        let (level, message) = match release {
            UpdateAutoApplyRelease::DownloadCancelled => unreachable!(),
            UpdateAutoApplyRelease::Cancelled | UpdateAutoApplyRelease::Deferred => (
                "info",
                format!(
                    "Update v{version} automatic apply cancelled — the update stays staged; use the update button when ready."
                ),
            ),
            UpdateAutoApplyRelease::PayloadMissing => (
                "error",
                format!(
                    "Update v{version} is no longer staged on disk — the drain was released; download it again from the update button."
                ),
            ),
            UpdateAutoApplyRelease::Superseded => (
                "info",
                format!("Update v{version} automatic apply was cancelled because a newer release is available."),
            ),
            UpdateAutoApplyRelease::RequiresElevation => (
                "warn",
                update_elevation_notice(version),
            ),
            UpdateAutoApplyRelease::PreviousFailure => (
                "warn",
                if gwt_core::update::load_pending_update_manifest()
                    .is_some_and(|manifest| manifest.version == version)
                {
                    format!("Update v{version} was not applied automatically because its previous apply failed; the update stays staged for manual retry.")
                } else {
                    format!("Update v{version} failed; its staged payload was discarded and the drain released.")
                },
            ),
        };
        self.record_update_apply_observation(
            version,
            match release {
                UpdateAutoApplyRelease::Cancelled | UpdateAutoApplyRelease::Deferred => {
                    "pending_refused"
                }
                UpdateAutoApplyRelease::DownloadCancelled => unreachable!(),
                UpdateAutoApplyRelease::PayloadMissing => "pending_failed",
                UpdateAutoApplyRelease::Superseded => "pending_superseded",
                UpdateAutoApplyRelease::RequiresElevation => "pending_refused",
                UpdateAutoApplyRelease::PreviousFailure => "pending_refused",
            },
            &message,
        );
        events.push(update_notice(level, message));
        events.push(OutboundEvent::broadcast(BackendEvent::UpdateAutoApply {
            version: version.to_string(),
            phase: if release == UpdateAutoApplyRelease::RequiresElevation {
                gwt::protocol::UpdateAutoApplyPhase::ElevationRequired
            } else {
                gwt::protocol::UpdateAutoApplyPhase::Cancelled
            },
            grace_secs: None,
        }));
        Ok(Self::deduplicate_update_host_events(events))
    }

    fn release_update_auto_apply_for_project(
        &mut self,
        context: &ProjectContext,
        version: &str,
        expected_config_token: &str,
    ) -> Result<Vec<OutboundEvent>, gwt::runtime_daemon_events::SchedulerControlPublishError> {
        if self.project_state(context).is_none() {
            return Ok(Vec::new());
        }
        let publication = self.publish_project_scheduler_control(
            context,
            serde_json::json!({ "config_set_if_matches": {
                "update_drain": false,
                "expected_config_token": expected_config_token,
            } }),
        );
        let events = match publication {
            Ok(()) => Vec::new(),
            Err(error) if error.allows_local_fallback() => {
                let (monitor, ()) = Self::try_commit_local_scheduler_control_with_timeout(
                    &context.project_root,
                    self.scheduler_fallback_commit_timeout,
                    |monitor| {
                        if monitor.prefs().config_token() != expected_config_token {
                            return Err(std::io::Error::new(
                                std::io::ErrorKind::WouldBlock,
                                "Issues configuration changed before update drain release; read the latest status and retry.",
                            ));
                        }
                        monitor.clear_update_drain();
                        Ok(())
                    },
                )?;
                self.scheduler_snapshot_events_for(None, Some(&context.project_root), monitor)
            }
            Err(error) => return Err(error),
        };
        if let Some(state) = self.project_state_mut(context) {
            state.update_auto_apply.cancel(version);
        }
        Ok(events)
    }

    fn deduplicate_update_host_events(mut events: Vec<OutboundEvent>) -> Vec<OutboundEvent> {
        let mut seen = HashSet::new();
        events.retain(|event| {
            if matches!(event.target, DispatchTarget::All)
                && matches!(
                    event.event,
                    BackendEvent::UpdateAutoApply { .. } | BackendEvent::SchedulerToast { .. }
                )
            {
                serde_json::to_string(&event.event)
                    .ok()
                    .is_none_or(|key| seen.insert(key))
            } else {
                true
            }
        });
        events
    }

    pub(crate) fn register_agent_backend_connection_probe(
        &mut self,
        client_id: &str,
        agent: gwt_agent::BuiltinAgentId,
    ) -> u64 {
        if self.agent_backend_probe_generation == u64::MAX {
            self.agent_backend_probe_generation = 0;
            self.agent_backend_latest_probe_generations.clear();
        }
        self.agent_backend_probe_generation += 1;
        let generation = self.agent_backend_probe_generation;
        self.agent_backend_latest_probe_generations
            .insert((client_id.to_string(), agent), generation);
        generation
    }

    fn spawn_hook_doctor(
        &self,
        context: &ProjectContext,
        client_id: ClientId,
        request_id: u64,
        repair: bool,
        user_hook_change: Option<gwt::user_hooks::UserHookChange>,
    ) -> Vec<OutboundEvent> {
        let project_root = context.project_root.clone();
        if !self
            .hook_doctor_in_flight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(project_root.clone())
        {
            return vec![OutboundEvent::reply(
                client_id,
                BackendEvent::HookDoctor {
                    project_root: project_root.to_string_lossy().into_owned(),
                    request_id,
                    report: None,
                    error: Some("Hook audit or regeneration is already in progress for this project. Retry after it finishes.".to_string()),
                },
            )];
        }
        // Own the reservation before enqueue so a rejected or discarded task
        // releases it as well as a completed or unwinding worker.
        let flight = HookDoctorFlight {
            in_flight: Arc::clone(&self.hook_doctor_in_flight),
            project_root: project_root.clone(),
        };
        let proxy = self.proxy.for_project(context.clone());
        let worker_root = project_root.clone();
        let worker_client = client_id.clone();
        if let Err(error) = self.blocking_tasks.try_spawn(move || {
            let mut input = gwt::cli::hook::health::ManagedHookHealthInput::new(&worker_root);
            // This is a project audit, not an observation of the GUI parent's
            // agent Session or its runtime sidecar.
            input.runtime_state_path = None;
            // A refused change is reported inside the audit so the screen
            // keeps the audit it was showing.
            let change_error = user_hook_change
                .and_then(|change| gwt::user_hooks::apply(&worker_root, change).err());
            let read = |repair| gwt::cli::hook::health::read_hook_doctor(&input, repair, None);
            // What could not be repaired is part of the audit too: the screen
            // says it on the row of the tool it is about.
            let audit = read(repair).or_else(|error| {
                if !repair {
                    return Err(error);
                }
                let mut report = read(false)?;
                report["repair_error"] = serde_json::json!({
                    "tool": gwt::managed_assets::hook_config_error_tool(&error),
                    "message": error.to_string(),
                });
                Ok(report)
            });
            let (report, error) = match audit {
                Ok(mut report) => {
                    report["user_hooks"]["change_error"] = change_error.into();
                    (Some(report), None)
                }
                Err(error) => (None, Some(error.to_string())),
            };
            drop(flight);
            proxy.send(UserEvent::Dispatch(vec![OutboundEvent::reply(
                worker_client,
                BackendEvent::HookDoctor {
                    project_root: worker_root.to_string_lossy().into_owned(),
                    request_id,
                    report,
                    error,
                },
            )]));
        }) {
            return vec![OutboundEvent::reply(
                client_id,
                BackendEvent::HookDoctor {
                    project_root: project_root.to_string_lossy().into_owned(),
                    request_id,
                    report: None,
                    error: Some(format!("Hook audit worker could not start: {error}")),
                },
            )];
        }
        Vec::new()
    }

    /// GitHub and the receipts are read off the event loop (SPEC
    /// bug-report-sheet); every request gets exactly one answer.
    /// The way back to a page of this project, or to one that shows none.
    pub(crate) fn proxy_for(&self, context: Option<&ProjectContext>) -> AppEventProxy {
        context.map_or_else(
            || self.proxy.clone(),
            |context| self.proxy.for_project(context.clone()),
        )
    }

    fn spawn_bug_report(
        &self,
        context: Option<&ProjectContext>,
        client_id: ClientId,
        request_id: u64,
        request: gwt::cli::user_report::BugReportRequest,
    ) -> Vec<OutboundEvent> {
        let proxy = self.proxy_for(context);
        let project_root = context.map_or_else(gwt_core::paths::gwt_home, |context| {
            context.project_root.clone()
        });
        let worker_client = client_id.clone();
        let Err(error) = self.blocking_tasks.try_spawn(move || {
            let reply = gwt::cli::user_report::answer(&project_root, request);
            proxy.send(UserEvent::Dispatch(vec![OutboundEvent::reply(
                worker_client,
                BackendEvent::BugReport { request_id, reply },
            )]));
        }) else {
            return Vec::new();
        };
        vec![OutboundEvent::reply(
            client_id,
            BackendEvent::BugReport {
                request_id,
                reply: gwt::cli::user_report::BugReportReply::Failed {
                    reason: format!("gwt could not start this work: {error}"),
                },
            },
        )]
    }

    fn spawn_agent_backend_connection_probe(
        &mut self,
        client_id: ClientId,
        agent: gwt_agent::BuiltinAgentId,
        base_url: String,
        api_key: String,
    ) {
        let generation = self.register_agent_backend_connection_probe(&client_id, agent);
        let proxy = self.proxy.clone();
        self.blocking_tasks.spawn_reading(move || {
            let event =
                gwt::agent_backend_dispatch::test_connection_event(agent, &base_url, &api_key);
            proxy.send(UserEvent::AgentBackendConnectionProbeComplete {
                client_id,
                agent,
                generation,
                event,
            });
        });
    }

    pub(crate) fn handle_agent_backend_connection_probe_complete(
        &mut self,
        client_id: ClientId,
        agent: gwt_agent::BuiltinAgentId,
        generation: u64,
        event: BackendEvent,
    ) -> Vec<OutboundEvent> {
        let key = (client_id.clone(), agent);
        if self
            .agent_backend_latest_probe_generations
            .get(&key)
            .copied()
            != Some(generation)
        {
            return Vec::new();
        }
        self.agent_backend_latest_probe_generations.remove(&key);
        vec![OutboundEvent::reply(client_id, event)]
    }

    fn frontend_project_log_scope(
        &self,
        context: Option<&ProjectContext>,
        event: &FrontendEvent,
    ) -> Option<gwt_core::logging::ProjectLogScope> {
        self.frontend_project_log_tab_id(context, event)
            .and_then(|id| self.project_log_scope_for_tab(id))
            .cloned()
    }

    fn frontend_project_log_tab_id<'a>(
        &'a self,
        context: Option<&'a ProjectContext>,
        event: &'a FrontendEvent,
    ) -> Option<&'a str> {
        match event {
            FrontendEvent::LoadLogs {
                scope: gwt::LogScopeSelection::Global,
                ..
            } => None,
            FrontendEvent::RebuildIndexCell { project_root, .. }
            | FrontendEvent::RefreshIndexStatus { project_root } => self
                .tabs
                .iter()
                .find(|tab| tab.project_root == Path::new(project_root))
                .map(|tab| tab.id.as_str()),
            FrontendEvent::LaunchWizardAction { .. } => context
                .and_then(|context| self.project_state(context))
                .and_then(|state| state.launch_wizard.as_ref())
                .map(|wizard| wizard.tab_id.as_str()),
            FrontendEvent::StartMigration { tab_id, .. }
            | FrontendEvent::SkipMigration { tab_id }
            | FrontendEvent::QuitMigration { tab_id } => Some(tab_id.as_str()),
            FrontendEvent::StartupTerminalReady { id, .. }
            | FrontendEvent::FocusWindow { id, .. }
            | FrontendEvent::ActivateWindowTab { id, .. }
            | FrontendEvent::PlaceAgentWindowInKanban { id, .. }
            | FrontendEvent::MoveAgentKanbanCard { id, .. }
            | FrontendEvent::UndockAgentWindow { id, .. }
            | FrontendEvent::DockAgentWindowToIssue { id, .. }
            | FrontendEvent::SetAgentKanbanCardCollapsed { id, .. }
            | FrontendEvent::UpdateTerminalGrid { id, .. }
            | FrontendEvent::UseTerminalHere { id }
            | FrontendEvent::CloseWindow { id, .. }
            | FrontendEvent::CloseFleetPane { id, .. }
            | FrontendEvent::RecoverRestoredWindow { id, .. }
            | FrontendEvent::StopWindow { id, .. }
            | FrontendEvent::RestartWindow { id, .. }
            | FrontendEvent::ResumeNextPoolAccount { id, .. }
            | FrontendEvent::TerminalInput { id, .. }
            | FrontendEvent::LoadPmConversation { id }
            | FrontendEvent::LoadPmReports { id, .. }
            | FrontendEvent::LoadPmRequestTask { id, .. }
            | FrontendEvent::ReopenPmRequestTask { id, .. }
            | FrontendEvent::CancelPmRequestTask { id, .. }
            | FrontendEvent::UpdatePmRequestTask { id, .. }
            | FrontendEvent::CompletePmRequestTask { id, .. }
            | FrontendEvent::AnswerDecision { id, .. }
            | FrontendEvent::DeferDecision { id, .. }
            | FrontendEvent::ReopenDecision { id, .. }
            | FrontendEvent::PasteImage { id, .. }
            | FrontendEvent::PasteImageUploaded { id, .. }
            | FrontendEvent::AttachmentUploadFailed { id, .. }
            | FrontendEvent::AttachFiles { id, .. }
            | FrontendEvent::LoadBranches { id, .. }
            | FrontendEvent::RequestRemoteStartWorkBranches { id, .. }
            | FrontendEvent::LoadBoard { id, .. }
            | FrontendEvent::LoadBoardHistory { id, .. }
            | FrontendEvent::LoadProfile { id, .. }
            | FrontendEvent::LoadLogs { id, .. }
            | FrontendEvent::ExportLogs { id, .. }
            | FrontendEvent::LoadCommandOutput { id, .. }
            | FrontendEvent::LoadKnowledgeBridge { id, .. }
            | FrontendEvent::CheckKnowledgeRevision { id, .. }
            | FrontendEvent::ReportKnowledgeError { id, .. }
            | FrontendEvent::SearchKnowledgeBridge { id, .. }
            | FrontendEvent::SearchProjectIndex { id, .. }
            | FrontendEvent::RequestWorkAdvisory { id, .. }
            | FrontendEvent::SelectKnowledgeBridgeEntry { id, .. }
            | FrontendEvent::EditIssueSubtask { id, .. }
            | FrontendEvent::EditIssue { id, .. }
            | FrontendEvent::RunBranchCleanup { id, .. }
            | FrontendEvent::SyncBranchCleanup { id, .. }
            | FrontendEvent::ClearBranchCleanupStatus { id, .. }
            | FrontendEvent::PostBoardEntry { id, .. }
            | FrontendEvent::OpenBoardOriginAgent { id, .. }
            | FrontendEvent::SelectProfile { id, .. }
            | FrontendEvent::CreateProfile { id, .. }
            | FrontendEvent::SetActiveProfile { id, .. }
            | FrontendEvent::SaveProfile { id, .. }
            | FrontendEvent::DeleteProfile { id, .. }
            | FrontendEvent::OpenIssueLaunchWizard { id, .. }
            | FrontendEvent::ResumeBranchLatestAgent { id, .. }
            | FrontendEvent::OpenLaunchWizard { id, .. }
            | FrontendEvent::OpenReleaseNotes { id, .. } => self
                .window_lookup
                .get(id)
                .map(|address| address.tab_id.as_str()),
            FrontendEvent::PmPaneSendInput { window_id, .. } => self
                .window_lookup
                .get(window_id)
                .map(|address| address.tab_id.as_str()),
            FrontendEvent::OpenStartWorkInAgentKanban { board_id, .. }
            | FrontendEvent::OpenAgentKanbanLaunchWizard { board_id, .. } => self
                .window_lookup
                .get(board_id)
                .map(|address| address.tab_id.as_str()),
            FrontendEvent::PaneSendInput { session_id, .. }
            | FrontendEvent::AnswerAgentQuestion { session_id, .. }
            | FrontendEvent::ResumeWorkspaceAgent { session_id, .. } => self
                .active_agent_sessions
                .iter()
                .find(|(_, session)| session.session_id == *session_id)
                .and_then(|(window_id, _)| self.window_lookup.get(window_id))
                .map(|address| address.tab_id.as_str()),
            // These operations target the authenticated project connection.
            FrontendEvent::CreateWindow { .. }
            | FrontendEvent::RetryWorkspaceStateLoad
            | FrontendEvent::RestoreWorkspaceStateCopy { .. }
            | FrontendEvent::RestartWedgedOwner { .. }
            | FrontendEvent::RepairProjectRecord { .. }
            | FrontendEvent::LoadSessionHistory { .. }
            | FrontendEvent::LoadSessionWork { .. }
            | FrontendEvent::LoadTaskNotes { .. }
            | FrontendEvent::LoadTaskTokens { .. }
            | FrontendEvent::ReplyToTaskNote { .. }
            | FrontendEvent::LoadStartByHand { .. }
            | FrontendEvent::StartByHand { .. }
            | FrontendEvent::LoadStartNote { .. }
            | FrontendEvent::SaveStartNote { .. }
            | FrontendEvent::LoadMergedChecks { .. }
            | FrontendEvent::ReportMergedCheck { .. }
            | FrontendEvent::StageSessionFiles { .. }
            | FrontendEvent::StopTask { .. }
            | FrontendEvent::AddFollowUpTask { .. }
            | FrontendEvent::ContinueSession { .. }
            | FrontendEvent::OpenActiveWorkLaunchWizard { .. }
            | FrontendEvent::RunWorkspaceCleanup { .. }
            | FrontendEvent::CycleFocus { .. }
            | FrontendEvent::SaveUiTrace { .. }
            | FrontendEvent::OpenPmAgent { .. }
            | FrontendEvent::RestartPmAgent { .. }
            | FrontendEvent::GetPmRepair { .. }
            | FrontendEvent::RepairPmRegistration { .. }
            | FrontendEvent::AgentRoster { .. }
            | FrontendEvent::AgentSchedule { .. }
            | FrontendEvent::AgentSwitch { .. }
            | FrontendEvent::OpenScheduler
            | FrontendEvent::ListScheduler
            | FrontendEvent::SchedulerQueuePush { .. }
            | FrontendEvent::SchedulerQueueRemove { .. }
            | FrontendEvent::SchedulerQueueAdopt { .. }
            | FrontendEvent::SchedulerQueueMove { .. }
            | FrontendEvent::GetRepositoryLabels { .. }
            | FrontendEvent::SchedulerRequeue { .. }
            | FrontendEvent::SchedulerConfigureIssue { .. } => {
                context.map(|context| context.tab_id.as_str())
            }
            // Settings, updates and project-picker operations remain machine diagnostics.
            _ => None,
        }
    }

    pub(crate) fn handle_frontend_event_in_scope(
        &mut self,
        client_id: ClientId,
        event: FrontendEvent,
        scope: &ClientScope,
    ) -> Vec<OutboundEvent> {
        if let Some(events) = self.close_project_request_events(&client_id, &event, scope) {
            log_frontend_user_action(&client_id, &event);
            return events;
        }
        match scope {
            ClientScope::Hub => self.handle_hub_frontend_event(client_id, event),
            ClientScope::Project(key) => {
                let Some(context) = self
                    .project_contexts()
                    .into_iter()
                    .find(|context| &context.project_key == key)
                else {
                    // Issue #4538 AC-2: a `/p/<hash>` tab may arrive before its
                    // Project is open; only its hydration request resolves it.
                    return match event {
                        FrontendEvent::FrontendReady => {
                            self.unopened_project_route_events(&client_id, key)
                        }
                        event => {
                            pm::rejected_member_settings_events(&client_id, key.as_str(), &event)
                                .or_else(|| self.rejected_attachment_request(&client_id, &event))
                                .or_else(|| {
                                    pm_chat::rejected_request_task_events(&client_id, &event)
                                })
                                .unwrap_or_default()
                        }
                    };
                };
                self.handle_frontend_event_for_project(&context, client_id, event)
            }
        }
    }

    fn handle_hub_frontend_event(
        &mut self,
        client_id: ClientId,
        event: FrontendEvent,
    ) -> Vec<OutboundEvent> {
        let project_scope = self.frontend_project_log_scope(None, &event);
        let _project_scope = project_scope.as_ref().map(|scope| scope.enter()).unwrap_or_else(|| {
            tracing::trace_span!(target: "gwt_log_scope", parent: None, "machine_frontend_event").entered()
        });
        log_frontend_user_action(&client_id, &event);
        match event {
            FrontendEvent::SetProjectAutonomy {
                project_key: Some(key),
                running,
                automatic,
                force_stop,
                now,
            } => {
                let Some(context) = self
                    .project_contexts()
                    .into_iter()
                    .find(|context| context.project_key.as_str() == key)
                else {
                    return Vec::new();
                };
                let mut events = self.set_project_autonomy_events(
                    &context,
                    client_id.clone(),
                    running,
                    automatic,
                    force_stop,
                );
                if now && !running {
                    events.extend(self.stop_all_tasks_events(&context, client_id));
                }
                events
            }
            FrontendEvent::RefreshOrphanDaemons => self.start_orphan_observation(client_id, None),
            FrontendEvent::LoadHomeConversation {
                request_id,
                project_key,
                history,
                all_before,
                answers,
            } => self.load_home_conversation_events(
                client_id,
                request_id,
                project_key.as_deref(),
                history,
                all_before,
                answers,
            ),
            FrontendEvent::HomeMessageMove {
                message_id,
                project_keys,
                request_id,
            } => self.home_message_events(client_id, message_id, Some(project_keys), request_id),
            FrontendEvent::HomeMessageCancel {
                message_id,
                request_id,
            } => self.home_message_events(client_id, message_id, None, request_id),
            FrontendEvent::LoadToday { request_id } => self.today_events(client_id, request_id),
            FrontendEvent::StartOverallPm {
                request_id,
                new_conversation,
            } => self.start_overall_pm_events(client_id, request_id, new_conversation),
            FrontendEvent::HomePmSend {
                project_key,
                text,
                request_id,
                attachments,
                name,
            } => self.home_pm_send_events(
                client_id,
                &project_key,
                &text,
                request_id,
                attachments,
                (
                    name.filter(|name| gwt::pm_words::PmWords::is_name(name)),
                    None,
                ),
            ),
            FrontendEvent::HomeAnswerDecision {
                project_key,
                decision_id,
                answer,
                request_id,
            } => self.home_decision_events(
                client_id,
                &project_key,
                request_id,
                decision_id,
                pm_chat::DecisionRequest::Answer(answer),
            ),
            FrontendEvent::HomeDeferDecision {
                project_key,
                decision_id,
                request_id,
            } => self.home_decision_events(
                client_id,
                &project_key,
                request_id,
                decision_id,
                pm_chat::DecisionRequest::Defer,
            ),
            FrontendEvent::HomeReopenDecision {
                project_key,
                decision_id,
                request_id,
            } => self.home_decision_events(
                client_id,
                &project_key,
                request_id,
                decision_id,
                pm_chat::DecisionRequest::Reopen,
            ),
            FrontendEvent::GetFirstRunSetup { refresh } => {
                if refresh {
                    // A tool installed while gwt runs is found by detecting again.
                    self.launch_wizard_cache.refresh_agent_options();
                }
                self.first_run_setup_events(client_id, None)
            }
            FrontendEvent::SaveFirstRunSetup {
                pm_member_id,
                pm_name,
            } => self.first_run_setup_events(
                client_id,
                Some(SetupSave::ProjectManager(pm_member_id, pm_name)),
            ),
            FrontendEvent::StartFirstRunSetup { crew } => {
                self.first_run_setup_events(client_id, Some(SetupSave::Crew(crew)))
            }
            FrontendEvent::GetSetupChecks => self.setup_check_events(client_id, None),
            FrontendEvent::SaveGitIdentity { name, email } => {
                self.setup_check_events(client_id, Some((name, email)))
            }
            FrontendEvent::FindProjectFolders => self.project_folders_events(client_id),
            FrontendEvent::InspectProject {
                request_id,
                repository,
                path,
                base_branch,
            } => self.project_inspection_events(
                client_id,
                request_id,
                repository,
                path,
                base_branch,
                None,
            ),
            FrontendEvent::PutUnderGit {
                request_id,
                path,
                github_name,
            } => self.project_inspection_events(
                client_id,
                request_id,
                None,
                Some(path),
                None,
                Some(PutUnderGit { github_name }),
            ),
            FrontendEvent::StartGithubSignIn { add_permission } => {
                self.start_github_sign_in_events(&client_id, add_permission)
            }
            FrontendEvent::StartToolSignIn { tool } => {
                self.start_tool_sign_in_events(&client_id, &tool)
            }
            FrontendEvent::GithubApps {
                action,
                project_key,
                person,
            } => self.github_apps_events(&client_id, None, project_key, person, action),
            FrontendEvent::ReapOrphanDaemon { observation_token } => {
                self.start_orphan_observation(client_id, Some(observation_token))
            }
            FrontendEvent::SetClosedProjectListed {
                project_key,
                listed,
            } => self.set_closed_project_listed_events(&project_key, listed),
            FrontendEvent::SaveUiTrace { trace } => {
                self.save_ui_trace_events(None, client_id, trace)
            }
            FrontendEvent::FrontendReady => {
                self.ensure_recent_project_keys();
                let mut events = self.frontend_sync_events(&client_id);
                events.extend(self.start_orphan_observation(client_id, None));
                events
            }
            FrontendEvent::SetClaudeAccountUsageEnabled { enabled } => {
                self.set_claude_account_usage_enabled_events(enabled)
            }
            FrontendEvent::RefreshUsage => self.request_usage_refresh_events(),
            FrontendEvent::StartupFirstFrame { navigation_ms, .. } => {
                gwt::perf::startup::first_frame(navigation_ms);
                gwt::perf::startup::mark(gwt::perf::startup::StartupPhase::ShellInteractive);
                Vec::new()
            }
            FrontendEvent::OpenProjectDialog => self.open_project_dialog_events(&client_id),
            FrontendEvent::SelectCloneProjectParent => {
                self.select_clone_project_parent_events(&client_id)
            }
            FrontendEvent::GithubRepositorySearch { query } => {
                self.github_repository_search_events(&client_id, &query)
            }
            FrontendEvent::CloneProjectStart {
                url,
                parent_path,
                accounts,
                base_branch,
                stopped,
                trusts_files,
            } => self.clone_project_start_events(
                &client_id,
                &url,
                &parent_path,
                project_tabs::OpeningChoices {
                    accounts,
                    base_branch,
                    stopped,
                    trusts_files,
                },
            ),
            FrontendEvent::ReopenRecentProject {
                path,
                request_id,
                accounts,
                base_branch,
                stopped,
                trusts_files,
            } => self.open_project_path_with_request_events(
                gwt::home_path::read(&path),
                request_id,
                project_tabs::OpeningChoices {
                    accounts,
                    base_branch,
                    stopped,
                    trusts_files,
                },
            ),
            FrontendEvent::CheckForUpdates => self.check_for_updates_events(),
            FrontendEvent::ApplyUpdate => self.apply_pending_update_events(&client_id),
            FrontendEvent::ApplyUpdateStart => self.apply_update_start_events(&client_id),
            FrontendEvent::ApplyUpdateToVersion { version } => {
                self.apply_update_to_version_events(&client_id, version)
            }
            FrontendEvent::CancelUpdateDownload { version } => {
                self.cancel_update_download_events(version)
            }
            FrontendEvent::ApplyUpdateLater => self.apply_update_later_events(&client_id),
            FrontendEvent::ApplyUpdateRestartNow => {
                self.apply_update_restart_now_events(&client_id)
            }
            FrontendEvent::GetUpdateRestartImpact { request_id } => {
                self.get_update_restart_impact_events(&client_id, &request_id)
            }
            FrontendEvent::ApplyUpdateWhenIdle => self.apply_update_when_idle_events(&client_id),
            FrontendEvent::CancelUpdateAutoApply => self.cancel_update_auto_apply_events(),
            FrontendEvent::SetAutoApplyUpdates { enabled } => {
                self.set_global_auto_apply_updates_events(&client_id, enabled)
            }
            FrontendEvent::SetUpdateHours { hours } => {
                self.set_update_hours_events(&client_id, hours)
            }
            FrontendEvent::OpenUpdateLog { log_path } => {
                self.open_update_log_events(&client_id, log_path)
            }
            FrontendEvent::OpenServerUrl { url } => self.open_server_url_events(&client_id, url),
            FrontendEvent::ListSupportedAgents => {
                self.spawn_supported_agent_list(client_id);
                Vec::new()
            }
            FrontendEvent::MaintainSupportedAgent { agent_id, action } => {
                self.maintain_supported_agent_events(client_id, agent_id, action)
            }
            FrontendEvent::ListAgentVersions { agent_id } => {
                self.list_agent_versions(client_id, agent_id);
                Vec::new()
            }
            FrontendEvent::KeepAgentVersion { agent_id, version } => {
                self.keep_agent_version_events(client_id, agent_id, version)
            }
            FrontendEvent::UseOfficialAgent { agent_id } => {
                self.use_official_agent_events(client_id, agent_id)
            }
            FrontendEvent::SetAgentAutoUpdate { agent_id, enabled } => {
                self.set_agent_auto_update_events(client_id, agent_id, enabled)
            }
            FrontendEvent::ListCustomAgents => vec![OutboundEvent::reply(
                client_id,
                gwt::custom_agents_dispatch::list_event(),
            )],
            FrontendEvent::ListCustomAgentPresets => vec![OutboundEvent::reply(
                client_id,
                gwt::custom_agents_dispatch::list_presets_event(),
            )],
            FrontendEvent::AddCustomAgentFromPreset { input } => {
                let event = gwt::custom_agents_dispatch::add_from_preset_event(
                    gwt::PresetId::ClaudeCodeOpenaiCompat,
                    serde_json::to_value(input)
                        .expect("custom agent preset payload should serialize"),
                );
                self.custom_agent_reply_with_cache_refresh(client_id, event)
            }
            FrontendEvent::UpdateCustomAgent { agent } => {
                let event = gwt::custom_agents_dispatch::update_event(*agent);
                self.custom_agent_reply_with_cache_refresh(client_id, event)
            }
            FrontendEvent::DeleteCustomAgent { agent_id } => {
                let event = gwt::custom_agents_dispatch::delete_event(agent_id);
                self.custom_agent_reply_with_cache_refresh(client_id, event)
            }
            FrontendEvent::TestBackendConnection { base_url, api_key } => {
                self.spawn_backend_connection_probe(client_id, base_url, api_key);
                Vec::new()
            }
            event @ (FrontendEvent::GetExecutionEnvironments
            | FrontendEvent::AddPoolAccount { .. }
            | FrontendEvent::SignInPoolAccount { .. }
            | FrontendEvent::SaveCopilotAccount { .. }
            | FrontendEvent::SaveApiKeyAccount { .. }
            | FrontendEvent::ModelServer { .. }
            | FrontendEvent::MovePoolAccount { .. }
            | FrontendEvent::UsePoolAccount { .. }
            | FrontendEvent::SetAccountOrder { .. }
            | FrontendEvent::SetAccountUsed { .. }
            | FrontendEvent::RenamePoolAccount { .. }
            | FrontendEvent::DeletePoolAccount { .. }
            | FrontendEvent::ResumeNextPoolAccount { .. }
            | FrontendEvent::PoolAccountLoginInput { .. }
            | FrontendEvent::ClosePoolAccountLogin { .. }
            | FrontendEvent::AddExecutionEnvironment { .. }
            | FrontendEvent::UpdateExecutionEnvironment { .. }
            | FrontendEvent::DeleteExecutionEnvironment { .. }
            | FrontendEvent::SetProjectAccounts { .. }
            | FrontendEvent::SetProjectRunsOn { .. }
            | FrontendEvent::SetProjectEnvironmentDocker { .. }
            | FrontendEvent::SetPmExecutionEnvironments { .. }
            | FrontendEvent::SetAgentExecutionEnvironments { .. }) => {
                self.execution_environment_events(&client_id, None, event)
            }
            FrontendEvent::ListAgentBackends { agent } => vec![OutboundEvent::reply(
                client_id,
                gwt::agent_backend_dispatch::list_event(agent),
            )],
            FrontendEvent::AddAgentBackend { agent, profile } => vec![OutboundEvent::reply(
                client_id,
                gwt::agent_backend_dispatch::add_event(agent, *profile),
            )],
            FrontendEvent::UpdateAgentBackend { agent, id, profile } => vec![OutboundEvent::reply(
                client_id,
                gwt::agent_backend_dispatch::update_event(agent, id, *profile),
            )],
            FrontendEvent::DeleteAgentBackend { agent, id } => vec![OutboundEvent::reply(
                client_id,
                gwt::agent_backend_dispatch::delete_event(agent, id),
            )],
            FrontendEvent::TestAgentBackendConnection {
                agent,
                base_url,
                api_key,
            } => {
                self.spawn_agent_backend_connection_probe(client_id, agent, base_url, api_key);
                Vec::new()
            }
            FrontendEvent::GetUpdateSettings => {
                vec![OutboundEvent::reply(
                    &client_id,
                    self.update_settings_event(None),
                )]
            }
            // Without a project, the reports are kept beside gwt's own data.
            FrontendEvent::BugReport {
                request_id,
                request,
            } => self.spawn_bug_report(None, client_id, request_id, request),
            FrontendEvent::OpenReleaseNotes { id, focus_version } => {
                self.release_notes_events(client_id, id, focus_version)
            }
            FrontendEvent::LoadPmOverview { request_id } => {
                self.pm_overview_events(client_id, request_id)
            }
            FrontendEvent::PmReview {
                request_id,
                request,
            } => self.pm_review_events(client_id, request_id, request),
            FrontendEvent::StandingInstructions {
                request_id,
                request,
            } => self.standing_instructions_events(None, client_id, request_id, request),
            FrontendEvent::NativeNotificationPermission { ask } => {
                self.native_notification_permission_events(None, &client_id, ask);
                Vec::new()
            }
            FrontendEvent::GetHookDoctor { request_id, .. }
            | FrontendEvent::UpdateUserHooks { request_id, .. } => vec![OutboundEvent::reply(
                client_id,
                BackendEvent::HookDoctor {
                    project_root: String::new(),
                    request_id,
                    report: None,
                    error: Some("Open a project to audit managed hooks.".to_string()),
                },
            )],
            FrontendEvent::GetSystemSettings => self.system_settings_get_events(client_id),
            FrontendEvent::GetNotificationSettings => {
                project_notifications::settings_events(client_id, None)
            }
            FrontendEvent::UpdateNotificationSettings { settings } => {
                project_notifications::settings_events(client_id, Some(settings))
            }
            FrontendEvent::MarkNotices { ids, action } => self.mark_notices(&ids, action),
            FrontendEvent::GetBoardAuthStatus => self.board_auth_status_events(client_id, None),
            FrontendEvent::BoardProviderSignIn { provider } => {
                self.board_provider_sign_in_events(client_id, &provider)
            }
            FrontendEvent::BoardProviderSignOut { provider } => {
                self.board_provider_sign_out_events(client_id, &provider)
            }
            FrontendEvent::UpdateBoardProviderConfig {
                provider,
                client_id: provider_client_id,
                default_channel,
                tenant_id,
                client_secret,
            } => self.board_provider_config_update_events(
                client_id,
                &provider,
                provider_client_id,
                default_channel,
                tenant_id,
                client_secret,
            ),
            FrontendEvent::UpdateBoardOauthPort { port } => {
                self.board_oauth_port_update_events(client_id, port)
            }
            FrontendEvent::UpdateBoardDiscussions { enabled, category } => {
                self.board_discussions_update_events(client_id, None, enabled, category)
            }
            FrontendEvent::UpdateSystemSettings {
                language,
                codex_trust_managed_hooks,
                board_provider,
                agent_resource,
            } => self.system_settings_update_events(
                client_id,
                language,
                codex_trust_managed_hooks,
                board_provider,
                agent_resource,
            ),
            FrontendEvent::DeveloperMode {
                request_id,
                request,
            } => self.developer_mode_events(client_id, request_id, request),
            // This page has no window: whatever the id, it reads gwt's own log.
            FrontendEvent::LoadLogs { scope, .. } => {
                self.load_logs_scoped_events(&client_id, gwt::MACHINE_LOGS_ID, scope, None)
            }
            FrontendEvent::ExportLogs {
                request_id, scope, ..
            } => self.export_logs_events(&client_id, gwt::MACHINE_LOGS_ID, request_id, scope, None),
            FrontendEvent::GetMachineSettings => self.machine_settings_events(client_id, None),
            FrontendEvent::LookAtProjectsFolder { folder } => {
                self.projects_folder_look_events(client_id, folder)
            }
            FrontendEvent::UpdateMachineSettings { change } => {
                self.machine_settings_events(client_id, Some(change))
            }
            FrontendEvent::GetAutostartStatus => self.autostart_status_events(client_id),
            FrontendEvent::UpdateAutostart { enabled } => {
                self.autostart_update_events(client_id, enabled)
            }
            event => self
                .rejected_attachment_request(&client_id, &event)
                .unwrap_or_default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn handle_frontend_event(
        &mut self,
        client_id: ClientId,
        event: FrontendEvent,
    ) -> Vec<OutboundEvent> {
        let scope = self
            .active_tab_id
            .as_deref()
            .and_then(|id| self.project_key_for_tab(id))
            .cloned()
            .map(ClientScope::Project)
            .unwrap_or(ClientScope::Hub);
        self.handle_frontend_event_in_scope(client_id, event, &scope)
    }

    /// Resolve payload identities against the authenticated connection before
    /// any handler can mutate a window or load another project's data.
    fn project_owns_frontend_request(
        &self,
        context: &ProjectContext,
        event: &FrontendEvent,
    ) -> bool {
        if !self.project_context_is_current(context) {
            return false;
        }
        // Unknown IDs still reach the handler's ordinary not-found response.
        // Existing windows, including recoverable lookup husks, must belong
        // to this connection's project.
        let owns_window = |id: &str| {
            let key = self.project_key_for_window(id).or_else(|| {
                self.tabs
                    .iter()
                    .find(|tab| {
                        tab.workspace
                            .persisted()
                            .windows
                            .iter()
                            .any(|window| combined_window_id(&tab.id, &window.id) == id)
                    })
                    .and_then(|tab| self.project_key_for_tab(&tab.id))
            });
            key.is_none_or(|key| key == &context.project_key)
        };
        match event {
            FrontendEvent::RebuildIndexCell { project_root, .. }
            | FrontendEvent::RefreshIndexStatus { project_root }
            | FrontendEvent::GetProjectBoardConfig { project_root }
            | FrontendEvent::RetryBoardSharing { project_root, .. }
            | FrontendEvent::UpdateProjectBoardConfig { project_root, .. } => {
                same_worktree_path(Path::new(project_root), &context.project_root)
            }
            FrontendEvent::StartupTerminalReady { id, .. }
            | FrontendEvent::FocusWindow { id, .. }
            | FrontendEvent::ActivateWindowTab { id, .. }
            | FrontendEvent::UndockAgentWindow { id, .. }
            | FrontendEvent::DockAgentWindowToIssue { id, .. }
            | FrontendEvent::SetAgentKanbanCardCollapsed { id, .. }
            | FrontendEvent::UpdateTerminalGrid { id, .. }
            | FrontendEvent::UseTerminalHere { id }
            | FrontendEvent::CloseWindow { id, .. }
            | FrontendEvent::CloseFleetPane { id, .. }
            | FrontendEvent::RecoverRestoredWindow { id, .. }
            | FrontendEvent::StopWindow { id, .. }
            | FrontendEvent::RestartWindow { id, .. }
            | FrontendEvent::ResumeNextPoolAccount { id, .. }
            | FrontendEvent::TerminalInput { id, .. }
            | FrontendEvent::LoadPmConversation { id }
            | FrontendEvent::LoadPmReports { id, .. }
            | FrontendEvent::LoadPmRequestTask { id, .. }
            | FrontendEvent::ReopenPmRequestTask { id, .. }
            | FrontendEvent::CancelPmRequestTask { id, .. }
            | FrontendEvent::UpdatePmRequestTask { id, .. }
            | FrontendEvent::CompletePmRequestTask { id, .. }
            | FrontendEvent::AnswerDecision { id, .. }
            | FrontendEvent::DeferDecision { id, .. }
            | FrontendEvent::ReopenDecision { id, .. }
            | FrontendEvent::PasteImage { id, .. }
            | FrontendEvent::PasteImageUploaded { id, .. }
            | FrontendEvent::AttachmentUploadFailed { id, .. }
            | FrontendEvent::AttachFiles { id, .. }
            | FrontendEvent::LoadBranches { id, .. }
            | FrontendEvent::RequestRemoteStartWorkBranches { id, .. }
            | FrontendEvent::LoadBoard { id, .. }
            | FrontendEvent::LoadBoardHistory { id, .. }
            | FrontendEvent::LoadProfile { id, .. }
            | FrontendEvent::LoadLogs { id, .. }
            | FrontendEvent::ExportLogs { id, .. }
            | FrontendEvent::LoadCommandOutput { id, .. }
            | FrontendEvent::LoadKnowledgeBridge { id, .. }
            | FrontendEvent::CheckKnowledgeRevision { id, .. }
            | FrontendEvent::ReportKnowledgeError { id, .. }
            | FrontendEvent::SearchKnowledgeBridge { id, .. }
            | FrontendEvent::SearchProjectIndex { id, .. }
            | FrontendEvent::RequestWorkAdvisory { id, .. }
            | FrontendEvent::SelectKnowledgeBridgeEntry { id, .. }
            | FrontendEvent::EditIssueSubtask { id, .. }
            | FrontendEvent::EditIssue { id, .. }
            | FrontendEvent::RunBranchCleanup { id, .. }
            | FrontendEvent::SyncBranchCleanup { id, .. }
            | FrontendEvent::ClearBranchCleanupStatus { id, .. }
            | FrontendEvent::PostBoardEntry { id, .. }
            | FrontendEvent::OpenBoardOriginAgent { id, .. }
            | FrontendEvent::SelectProfile { id, .. }
            | FrontendEvent::CreateProfile { id, .. }
            | FrontendEvent::SetActiveProfile { id, .. }
            | FrontendEvent::SaveProfile { id, .. }
            | FrontendEvent::DeleteProfile { id, .. }
            | FrontendEvent::OpenIssueLaunchWizard { id, .. }
            | FrontendEvent::ResumeBranchLatestAgent { id, .. }
            | FrontendEvent::OpenLaunchWizard { id, .. }
            | FrontendEvent::OpenReleaseNotes { id, .. } => owns_window(id),
            FrontendEvent::PmPaneSendInput { window_id, .. } => owns_window(window_id),
            FrontendEvent::OpenStartWorkInAgentKanban { board_id, .. }
            | FrontendEvent::OpenAgentKanbanLaunchWizard { board_id, .. } => owns_window(board_id),

            FrontendEvent::PlaceAgentWindowInKanban { id, board_id, .. }
            | FrontendEvent::MoveAgentKanbanCard { id, board_id, .. } => {
                owns_window(id) && owns_window(board_id)
            }
            FrontendEvent::StartMigration { tab_id, .. }
            | FrontendEvent::SkipMigration { tab_id }
            | FrontendEvent::QuitMigration { tab_id } => tab_id == &context.tab_id,
            _ => true,
        }
    }

    pub(crate) fn handle_frontend_event_for_project(
        &mut self,
        context: &ProjectContext,
        client_id: ClientId,
        event: FrontendEvent,
    ) -> Vec<OutboundEvent> {
        if !self.project_owns_frontend_request(context, &event) {
            tracing::warn!(project_key = %context.project_key, "rejected frontend request outside its project scope");
            return pm::rejected_member_settings_events(
                &client_id,
                context.project_key.as_str(),
                &event,
            )
            .or_else(|| self.rejected_attachment_request(&client_id, &event))
            .or_else(|| pm_chat::rejected_request_task_events(&client_id, &event))
            .unwrap_or_default();
        }
        let project_scope = self.frontend_project_log_scope(Some(context), &event);
        let _project_scope = project_scope.as_ref().map(|scope| scope.enter()).unwrap_or_else(|| {
            tracing::trace_span!(target: "gwt_log_scope", parent: None, "machine_frontend_event").entered()
        });
        log_frontend_user_action(&client_id, &event);
        if matches!(
            event,
            FrontendEvent::SetSchedulerEnabled { .. }
                | FrontendEvent::SetSchedulerAutonomousMode { .. }
                | FrontendEvent::SchedulerProfilesSet { .. }
                | FrontendEvent::GetSchedulerProfiles
                | FrontendEvent::SetSchedulerMaxActiveAgents { .. }
                | FrontendEvent::SetSchedulerDeliveryLimits { .. }
                | FrontendEvent::ReorderSchedulerIssues { .. }
                | FrontendEvent::SchedulerQueuePush { .. }
                | FrontendEvent::SchedulerQueueRemove { .. }
                | FrontendEvent::SchedulerQueueAdopt { .. }
                | FrontendEvent::SchedulerQueueMove { .. }
                | FrontendEvent::SchedulerRequeue { .. }
        ) {
            let revocation = matches!(
                event,
                FrontendEvent::SetSchedulerEnabled { enabled: false }
                    | FrontendEvent::SetSchedulerAutonomousMode { enabled: false }
            );
            if !revocation
                && self
                    .scheduler_profile_saves
                    .contains_key(&context.project_key)
            {
                self.defer_scheduler_control_during_profile_save(context, &client_id, event);
                return Vec::new();
            }
            if matches!(event, FrontendEvent::SchedulerProfilesSet { .. }) {
                if let Some(lane) = self.scheduler_control_lanes.get_mut(&context.project_key) {
                    lane.deferred_profiles.push(UserEvent::ProjectCompletion {
                        context: context.clone(),
                        event: Box::new(UserEvent::Frontend {
                            client_id: client_id.clone(),
                            client_scope: Some(ClientScope::Project(context.project_key.clone())),
                            event,
                            received_at: Instant::now(),
                        }),
                    });
                    return Vec::new();
                }
            }
            self.look_again_at_restored_project(&context.tab_id);
            if !matches!(event, FrontendEvent::GetSchedulerProfiles) {
                self.invalidate_scheduler_list(&context.project_root);
            }
        }
        match event {
            FrontendEvent::RefreshOrphanDaemons
            | FrontendEvent::ReapOrphanDaemon { .. }
            | FrontendEvent::SetClosedProjectListed { .. } => {
                vec![OutboundEvent::reply(
                    client_id,
                    BackendEvent::OrphanDaemonResult {
                        message: "Refresh the project list in the Hub.".into(),
                    },
                )]
            }
            // Issue #7639: the Home conversation belongs to the Hub connection.
            FrontendEvent::LoadHomeConversation { .. }
            | FrontendEvent::LoadToday { .. }
            | FrontendEvent::HomeMessageMove { .. }
            | FrontendEvent::HomeMessageCancel { .. } => Vec::new(),
            FrontendEvent::LoadDecisionCounts { request_id } => {
                let events = self.decision_counts_events(client_id, request_id);
                // The tasks in the navigation follow the same count.
                self.follow_waiting_decisions();
                events
            }
            FrontendEvent::LoadPmOverview { request_id } => {
                self.pm_overview_events(client_id, request_id)
            }
            FrontendEvent::PmReview {
                request_id,
                request,
            } => self.pm_review_events(client_id, request_id, request),
            FrontendEvent::StartOverallPm {
                request_id,
                new_conversation,
            } => self.start_overall_pm_events(client_id, request_id, new_conversation),
            FrontendEvent::StandingInstructions {
                request_id,
                request,
            } => self.standing_instructions_events(Some(context), client_id, request_id, request),
            // Issue #7731: so does the first-run setup.
            FrontendEvent::GetFirstRunSetup { .. }
            | FrontendEvent::SaveFirstRunSetup { .. }
            | FrontendEvent::InspectProject { .. }
            | FrontendEvent::FindProjectFolders
            | FrontendEvent::PutUnderGit { .. }
            | FrontendEvent::StartFirstRunSetup { .. }
            | FrontendEvent::StartToolSignIn { .. } => Vec::new(),
            // A project's page signs in to GitHub where it says that it has to
            // (pm-conversation-home FR-035), and from its settings.
            FrontendEvent::StartGithubSignIn { add_permission } => {
                self.start_github_sign_in_events(&client_id, add_permission)
            }
            // Settings shows the same checks (settings-and-profiles FR-032).
            FrontendEvent::GetSetupChecks => self.setup_check_events(client_id, None),
            FrontendEvent::SaveGitIdentity { name, email } => {
                self.setup_check_events(client_id, Some((name, email)))
            }
            FrontendEvent::HomePmSend { request_id, .. } => vec![OutboundEvent::reply(
                client_id,
                BackendEvent::PaneSendResult {
                    ok: false,
                    window_id: None,
                    error: Some("Send this from Home.".into()),
                    request_id: Some(request_id),
                    message_id: None,
                },
            )],
            FrontendEvent::HomeAnswerDecision {
                project_key,
                decision_id,
                request_id,
                ..
            }
            | FrontendEvent::HomeDeferDecision {
                project_key,
                decision_id,
                request_id,
            }
            | FrontendEvent::HomeReopenDecision {
                project_key,
                decision_id,
                request_id,
            } => vec![OutboundEvent::reply(
                client_id,
                BackendEvent::DecisionResult {
                    id: project_key,
                    request_id,
                    decision_id,
                    action: "home".into(),
                    ok: false,
                    error: Some("Answer this from Home.".into()),
                    sure: None,
                    decisions: None,
                },
            )],
            FrontendEvent::ProjectAggregateAck {
                revision,
                visible,
                focused,
            } => self.acknowledge_project_aggregate(context, revision, visible, focused),
            FrontendEvent::ProjectClientAttention {
                visible,
                focused,
                notification_permission,
            } => {
                self.notification_coordinator
                    .open_project(context.project_key.clone(), context.generation);
                self.notification_coordinator.report_attention(
                    &context.project_key,
                    context.generation,
                    &client_id,
                    visible,
                    focused,
                    notification_permission,
                );
                Vec::new()
            }
            FrontendEvent::NativeNotificationPermission { ask } => {
                self.native_notification_permission_events(Some(context), &client_id, ask);
                Vec::new()
            }
            FrontendEvent::FrontendReady => {
                // SPEC-2970: kick an immediate usage poll on connect so the
                // status-bar pill populates right away instead of waiting for
                // the next 30s poller tick (otherwise a freshly loaded page
                // shows an empty usage cell).
                if let Some(refresh) = &self.usage_refresh {
                    refresh.show();
                }
                let mut events = self.frontend_project_sync_events(&client_id, context);
                events.extend(self.project_view_challenge_events(context, &client_id));
                events
            }
            FrontendEvent::LoadTerminalSnapshots { ids } => {
                self.terminal_snapshot_events(&client_id, context, ids)
            }
            FrontendEvent::ProjectViewReady {
                generation,
                nonce,
                view_id,
            } => self.accept_project_view_ready(context, &client_id, generation, &nonce, &view_id),
            FrontendEvent::GetProjectExecutionStatus { operation_id, .. } => {
                vec![OutboundEvent::reply(
                    client_id,
                    BackendEvent::ProjectExecutionStatus {
                        status: self.project_execution_status(context, operation_id.as_deref()),
                    },
                )]
            }
            FrontendEvent::RestartWedgedOwner {
                confirmed,
                recovery_id,
            } => {
                let key = context.project_key.to_string();
                let wedged = self
                    .project_state(context)
                    .and_then(|state| state.project_owner_health.as_ref())
                    .is_some_and(|health| {
                        health.state == gwt::protocol::ProjectOwnerHealthState::Wedged
                            && health.recovery_id.as_deref() == Some(recovery_id.as_str())
                    });
                if !confirmed || !wedged {
                    return vec![OutboundEvent::reply(
                        client_id,
                        BackendEvent::SchedulerToast {
                            host_notice: false,
                            notification_transition: None,
                            notification_transition_id: None,
                            level: "error".into(),
                            message:
                                "Owner restart requires confirmation of the current wedged owner"
                                    .into(),
                            issue_number: None,
                        },
                    )];
                }
                let supervisor = self.daemon_supervisor.clone();
                let root = context.project_root.clone();
                let proxy = self.proxy.for_project(context.clone());
                self.blocking_tasks.spawn(move || {
                    let result = gwt::daemon_subscriber::restart_wedged_owner(&key, confirmed, &recovery_id)
                        .and_then(|()| supervisor.ensure_running(&root).map(|_| ()));
                    let (level, message) = match result {
                        Ok(()) => ("info", "Daemon stopped after saving diagnostics; reconnecting to its replacement".to_string()),
                        Err(error) => ("error", format!("Daemon restart: {error}")),
                    };
                    proxy.send(UserEvent::Dispatch(vec![OutboundEvent::reply(client_id, BackendEvent::SchedulerToast {
                        host_notice: false,
                        notification_transition: None, notification_transition_id: None,
                        level: level.into(), message, issue_number: None,
                    })]));
                });
                Vec::new()
            }
            FrontendEvent::RepairProjectRecord { id, keep } => {
                self.repair_project_record(context, client_id, id, keep);
                Vec::new()
            }
            FrontendEvent::RestoreWorkspaceStateCopy { copy_from } => {
                crate::spawn_workspace_projection_restore(
                    &self.blocking_tasks,
                    self.proxy.clone(),
                    context.clone(),
                    copy_from,
                );
                Vec::new()
            }
            FrontendEvent::RetryWorkspaceStateLoad => {
                spawn_workspace_projection_reload(
                    &self.blocking_tasks,
                    self.proxy.clone(),
                    context.clone(),
                );
                Vec::new()
            }
            FrontendEvent::SetClaudeAccountUsageEnabled { enabled } => {
                self.set_claude_account_usage_enabled_events(enabled)
            }
            FrontendEvent::AgentRoster {
                action,
                expected_revision,
                request_id,
                project_key,
            } => {
                if project_key
                    .as_deref()
                    .is_some_and(|key| key != context.project_key.as_str())
                    || matches!(
                        action,
                        gwt::agent_names::AgentRosterAction::SelectPm { .. }
                            | gwt::agent_names::AgentRosterAction::SetPmEligibility { .. }
                            | gwt::agent_names::AgentRosterAction::Remove { .. }
                            | gwt::agent_names::AgentRosterAction::SetTuning(_)
                    ) && project_key.is_none()
                {
                    self.invalidate_agent_roster_refreshes(context);
                    vec![OutboundEvent::reply(&client_id, BackendEvent::AgentRosterError {
                        project_key: context.project_key.to_string(),
                        message: "Load the current project's Agent roster before changing PM selection".into(), request_id,
                    })]
                } else {
                    self.agent_roster_events(
                        context,
                        &client_id,
                        action,
                        expected_revision,
                        request_id,
                    )
                }
            }
            FrontendEvent::GithubApps { action, person, .. } => self.github_apps_events(
                &client_id,
                Some(context.project_root.clone()),
                Some(context.project_key.to_string()),
                person,
                action,
            ),
            FrontendEvent::AgentSchedule { action } => {
                self.agent_schedule_events(context, &client_id, action)
            }
            FrontendEvent::AgentSwitch { action } => {
                self.agent_switch_events(context, &client_id, action)
            }
            FrontendEvent::RefreshUsage => self.request_usage_refresh_events(),
            FrontendEvent::StartupAutoResumeReady { .. } => self.startup_auto_resume_ready_events(),
            FrontendEvent::StartupFirstFrame { navigation_ms, .. } => {
                gwt::perf::startup::first_frame(navigation_ms);
                gwt::perf::startup::mark(gwt::perf::startup::StartupPhase::ShellInteractive);
                Vec::new()
            }
            FrontendEvent::StartupTerminalReady { id } => {
                gwt::perf::startup::terminal_ready(&id);
                Vec::new()
            }
            // SPEC-3431 FR-018/FR-019: one click always lands the user on the
            // PM — existing pane gets framed, a missing one is started first.
            FrontendEvent::OpenPmAgent {} => {
                let tab_id = context.tab_id.clone();
                self.ensure_pm_agent_for_tab(&tab_id, pm::PmEnsureTrigger::Explicit)
            }
            // SPEC-3431 FR-026/FR-132: PM settings. The three writes never touch the
            // running pane; only the explicit restart does.
            FrontendEvent::SetPmAutoStart { enabled } => {
                self.set_pm_auto_start_events(context, enabled)
            }
            FrontendEvent::SetPmPaused { paused } => self.set_pm_paused_events(context, paused),
            FrontendEvent::SetPmLoopInterval { loop_interval_secs } => {
                self.set_pm_loop_interval_events(context, loop_interval_secs)
            }
            FrontendEvent::SetPmLaunchProfile {
                project_key,
                member_id,
                request_id,
                expected_profile_revision,
                agent_id,
                model,
                reasoning,
                codex_speed,
                fast_mode,
            } => self.set_pm_launch_profile_events(
                context,
                &client_id,
                pm::PmProfileEdit {
                    project_key,
                    member_id,
                    request_id,
                    expected_profile_revision,
                    profile: gwt::pm_registry::PmLaunchProfile {
                        agent_id,
                        model,
                        reasoning,
                        version: None,
                        codex_speed,
                        fast_mode,
                    },
                },
            ),
            FrontendEvent::GetPmRepair { project_key } => {
                self.pm_repair_events(context, &client_id, project_key, None)
            }
            FrontendEvent::RepairPmRegistration {
                project_key,
                revision,
                session_id,
            } => self.pm_repair_events(
                context,
                &client_id,
                project_key,
                Some((revision, session_id)),
            ),
            FrontendEvent::RestartPmAgent { new_conversation } => {
                self.restart_pm_agent_events(context, &client_id, new_conversation)
            }
            FrontendEvent::OpenProjectDialog => self.open_project_dialog_events(&client_id),
            FrontendEvent::SelectCloneProjectParent => {
                self.select_clone_project_parent_events(&client_id)
            }
            FrontendEvent::GithubRepositorySearch { query } => {
                self.github_repository_search_events(&client_id, &query)
            }
            FrontendEvent::CloneProjectStart {
                url,
                parent_path,
                accounts,
                base_branch,
                stopped,
                trusts_files,
            } => self.clone_project_start_events(
                &client_id,
                &url,
                &parent_path,
                project_tabs::OpeningChoices {
                    accounts,
                    base_branch,
                    stopped,
                    trusts_files,
                },
            ),
            FrontendEvent::ReopenRecentProject {
                path,
                request_id,
                accounts,
                base_branch,
                stopped,
                trusts_files,
            } => self.open_project_path_with_request_events(
                gwt::home_path::read(&path),
                request_id,
                project_tabs::OpeningChoices {
                    accounts,
                    base_branch,
                    stopped,
                    trusts_files,
                },
            ),
            FrontendEvent::PreviewCloseProject { .. }
            | FrontendEvent::ConfirmCloseProject { .. }
            | FrontendEvent::CancelCloseProject { .. } => self
                .close_project_request_events(
                    &client_id,
                    &event,
                    &ClientScope::Project(context.project_key.clone()),
                )
                .unwrap_or_default(),
            FrontendEvent::CreateWindow {
                preset,
                surface_owner,
            } => self.create_window_events(context, preset, surface_owner),
            FrontendEvent::FocusWindow { id } => self.focus_window_events(&id),
            FrontendEvent::CycleFocus { direction } => self.cycle_focus_events(context, direction),

            FrontendEvent::ActivateWindowTab { id } => self.activate_window_tab_events(&id),

            FrontendEvent::PlaceAgentWindowInKanban {
                id,
                board_id,
                lane_id,
                order,
            } => self.place_agent_window_in_kanban_events(&id, &board_id, lane_id, order),
            FrontendEvent::MoveAgentKanbanCard {
                id,
                board_id,
                lane_id,
                order,
            } => self.move_agent_kanban_card_events(&id, &board_id, lane_id, order),
            FrontendEvent::UndockAgentWindow { id } => self.undock_agent_window_events(&id),
            FrontendEvent::DockAgentWindowToIssue { id } => {
                self.dock_agent_window_to_issue_events(&id)
            }
            FrontendEvent::SetAgentKanbanCardCollapsed { id, collapsed } => {
                self.set_agent_kanban_card_collapsed_events(&id, collapsed)
            }
            FrontendEvent::UpdateTerminalGrid { id, cols, rows } => {
                self.update_terminal_grid_events(&id, cols, rows)
            }
            // The transport answers it: it owns who sized a pane last.
            FrontendEvent::UseTerminalHere { .. } => Vec::new(),
            FrontendEvent::ListWindows => {
                vec![OutboundEvent::reply(
                    client_id,
                    self.list_windows_event_for_project(context),
                )]
            }
            FrontendEvent::ListFleetPanes => Vec::new(),

            FrontendEvent::CloseWindow { id, .. } => self.close_window_events(&id),
            FrontendEvent::CloseFleetPane { request_id, id, .. } => vec![OutboundEvent::reply(
                client_id,
                BackendEvent::FleetPaneCloseResult {
                    request_id,
                    ok: false,
                    window_id: id,
                    reason: Some(
                        "fleet close requires an authenticated agent WebSocket principal"
                            .to_string(),
                    ),
                },
            )],
            FrontendEvent::RecoverRestoredWindow { id, .. } => vec![OutboundEvent::reply(
                client_id,
                BackendEvent::PaneCloseResult {
                    ok: false,
                    window_id: id,
                    reason: Some(
                        "recovery requires an authenticated agent WebSocket principal".to_string(),
                    ),
                },
            )],
            FrontendEvent::StopWindow { id } => self.stop_window_events(&id),
            FrontendEvent::RestartWindow { id } => self.restart_window_events(&client_id, &id),
            FrontendEvent::TerminalInput { id, data } => self.terminal_input_events(&id, &data),
            FrontendEvent::LoadPmConversation { id } => {
                self.load_pm_conversation_events(context, client_id, &id)
            }
            FrontendEvent::LoadPmReports {
                id,
                request_id,
                version,
            } => self.load_pm_reports_events(context, client_id, &id, request_id, version),
            FrontendEvent::LoadPmRequestTask {
                id,
                request_id,
                task_id,
                task_key,
                receipt_operation_id,
            } => self.pm_request_task_events(
                context,
                client_id,
                &id,
                request_id,
                pm_chat::PmRequestTaskOperation::Read {
                    task_id,
                    task_key,
                    receipt_operation_id,
                },
            ),
            FrontendEvent::ReopenPmRequestTask {
                id,
                request_id,
                task_key,
                request,
            } => self.pm_request_task_events(
                context,
                client_id,
                &id,
                request_id,
                pm_chat::PmRequestTaskOperation::Reopen { request, task_key },
            ),
            FrontendEvent::CancelPmRequestTask {
                id,
                request_id,
                task_key,
                request,
            } => self.pm_request_task_events(
                context,
                client_id,
                &id,
                request_id,
                pm_chat::PmRequestTaskOperation::Cancel { request, task_key },
            ),
            FrontendEvent::UpdatePmRequestTask {
                id,
                request_id,
                task_key,
                request,
            } => self.pm_request_task_events(
                context,
                client_id,
                &id,
                request_id,
                pm_chat::PmRequestTaskOperation::Update { request, task_key },
            ),
            FrontendEvent::CompletePmRequestTask {
                id,
                request_id,
                task_key,
                request,
            } => self.pm_request_task_events(
                context,
                client_id,
                &id,
                request_id,
                pm_chat::PmRequestTaskOperation::Complete { request, task_key },
            ),
            FrontendEvent::AnswerDecision {
                id,
                request_id,
                decision_id,
                answer,
                // Only a phone is asked once more.
                sure: _,
            } => self.decision_events(
                context,
                client_id,
                &id,
                request_id,
                decision_id,
                pm_chat::DecisionRequest::Answer(answer),
            ),
            FrontendEvent::DeferDecision {
                id,
                request_id,
                decision_id,
            } => self.decision_events(
                context,
                client_id,
                &id,
                request_id,
                decision_id,
                pm_chat::DecisionRequest::Defer,
            ),
            FrontendEvent::ReopenDecision {
                id,
                request_id,
                decision_id,
            } => self.decision_events(
                context,
                client_id,
                &id,
                request_id,
                decision_id,
                pm_chat::DecisionRequest::Reopen,
            ),
            // Both are answered on the project's own connection.
            FrontendEvent::PaneName { .. } | FrontendEvent::AnswerAgentQuestion { .. } => {
                Vec::new()
            }
            FrontendEvent::PaneSendInput {
                session_id,
                text,
                request_id,
            } => self.pane_send_input_events(client_id, &session_id, &text, request_id),
            FrontendEvent::PmPaneSendInput {
                operation_id,
                window_id,
                ..
            } => vec![OutboundEvent::reply(
                client_id,
                BackendEvent::PmMessageSendResult {
                    operation_id,
                    status: "failed".to_string(),
                    window_id: Some(window_id),
                    reason: Some(
                        "pm.message.send requires an authenticated agent WebSocket principal"
                            .to_string(),
                    ),
                },
            )],
            event @ FrontendEvent::PasteImage { .. } => self
                .rejected_attachment_request(&client_id, &event)
                .expect("attachment refusal"),
            FrontendEvent::PasteImageUploaded {
                id,
                operation_id,
                expected_target,
                upload_id,
                mime_type,
                filename,
                size,
            } => self.paste_image_uploaded_operation_events(
                client_id,
                id,
                operation_id,
                expected_target,
                UploadedImagePasteOperation {
                    upload_id,
                    mime_type,
                    filename,
                    size,
                },
            ),
            FrontendEvent::AttachmentUploadFailed {
                id,
                operation_id,
                message,
            } => self.attachment_upload_failed_events(&id, &operation_id, &message),
            FrontendEvent::AttachFiles {
                id,
                operation_id,
                expected_target,
                files,
            } => self.attach_files_operation_events(
                client_id,
                id,
                operation_id,
                expected_target,
                files,
            ),
            FrontendEvent::LoadBranches { id } => self.load_branches_events(&client_id, &id),
            FrontendEvent::RequestRemoteStartWorkBranches { id } => {
                self.request_remote_start_work_branches_events(&client_id, &id)
            }
            FrontendEvent::LoadBoard { id, all } => self.load_board_events(&client_id, &id, all),
            FrontendEvent::LoadBoardHistory {
                id,
                before_entry_id,
                limit,
                all,
            } => self.load_board_history_events(
                &client_id,
                &id,
                before_entry_id.as_deref(),
                limit,
                all,
            ),
            FrontendEvent::LoadProfile { id } => self.load_profile_events(&client_id, &id),
            FrontendEvent::LoadLogs {
                id,
                scope,
                project_key,
            } => self.load_logs_scoped_events(&client_id, &id, scope, project_key.as_deref()),
            FrontendEvent::LoadCommandOutput { id, after } => {
                self.load_command_output_events(&client_id, &id, after)
            }
            FrontendEvent::ExportLogs {
                id,
                request_id,
                scope,
                project_key,
            } => self.export_logs_events(&client_id, &id, request_id, scope, project_key),
            FrontendEvent::CheckKnowledgeRevision { id, knowledge_kind } => {
                self.check_knowledge_revision_events(&client_id, &id, knowledge_kind)
            }
            FrontendEvent::LoadKnowledgeBridge {
                id,
                knowledge_kind,
                request_id,
                selected_number,
                refresh,
            } => self.load_knowledge_bridge_events(
                &client_id,
                KnowledgeLoadRequest {
                    id: &id,
                    kind: knowledge_kind,
                    request_id,
                    selected_number,
                    refresh,
                },
            ),
            FrontendEvent::ReportKnowledgeError { id, stage, message } => {
                self.report_knowledge_error(&id, &stage, &message);
                Vec::new()
            }
            FrontendEvent::SearchKnowledgeBridge {
                id,
                knowledge_kind,
                query,
                request_id,
                selected_number,
            } => self.search_knowledge_bridge_events(
                &client_id,
                KnowledgeSearchRequest {
                    id: &id,
                    kind: knowledge_kind,
                    query: &query,
                    request_id,
                    selected_number,
                },
            ),
            FrontendEvent::SearchProjectIndex {
                id,
                query,
                request_id,
                scopes,
                worktree_hash,
                match_mode,
            } => self.search_project_index_events(
                &client_id,
                ProjectIndexSearchRequest {
                    id: &id,
                    query: &query,
                    request_id,
                    scopes,
                    worktree_hash,
                    match_mode,
                },
            ),
            FrontendEvent::RequestWorkAdvisory {
                id,
                query,
                request_id,
            } => self.request_work_advisory_events(context, &client_id, &id, &query, request_id),
            FrontendEvent::SelectKnowledgeBridgeEntry {
                id,
                knowledge_kind,
                request_id,
                number,
            } => self.select_knowledge_bridge_entry_events(
                &client_id,
                &id,
                knowledge_kind,
                request_id,
                number,
            ),
            FrontendEvent::EditIssueSubtask {
                id,
                request_id,
                number,
                change,
            } => self.issue_subtask_events(&client_id, &id, request_id, number, change),
            FrontendEvent::EditIssue {
                id,
                request_id,
                number,
                change,
            } => self.issue_edit_events(&client_id, &id, request_id, number, change),
            FrontendEvent::RunBranchCleanup {
                id,
                branches,
                delete_remote,
                force_filesystem_delete,
                operation_id,
            } if id == gwt::repository_screen::REPOSITORY_SCREEN_ID => {
                self.run_repository_cleanup(
                    context,
                    branches,
                    &operation_id,
                    gwt::BranchCleanupOptions {
                        delete_remote,
                        force_filesystem_delete,
                    },
                );
                Vec::new()
            }
            FrontendEvent::RunBranchCleanup {
                id,
                branches,
                delete_remote,
                force_filesystem_delete,
                operation_id,
            } => self.run_branch_cleanup_events(
                &client_id,
                &id,
                &branches,
                delete_remote,
                force_filesystem_delete,
                &operation_id,
            ),
            FrontendEvent::RunWorkspaceCleanup {
                branch,
                delete_remote,
                force_filesystem_delete,
                operation_id,
            } => self.run_workspace_cleanup_events(
                context,
                &client_id,
                &branch,
                delete_remote,
                force_filesystem_delete,
                &operation_id,
            ),
            FrontendEvent::SyncBranchCleanup { id, operation_id } => {
                self.sync_branch_cleanup_events(context, &client_id, &id, &operation_id)
            }
            FrontendEvent::ClearBranchCleanupStatus { id, operation_id } => {
                self.clear_branch_cleanup_status_events(context, &id, &operation_id)
            }
            FrontendEvent::RebuildIndexCell {
                project_root,
                scope,
                worktree_hash,
            } => self.rebuild_index_cell_events(project_root, scope, worktree_hash),
            FrontendEvent::RefreshIndexStatus { project_root } => {
                self.refresh_index_status_events(project_root)
            }
            FrontendEvent::PostBoardEntry {
                id,
                entry_kind,
                body,
                title,
                parent_id,
                topics,
                owners,
                targets,
                mentions,
                target_workspace,
                broadcast,
                discussion,
            } => self.post_board_entry_events(
                &client_id,
                BoardPostRequest {
                    id,
                    entry_kind,
                    body,
                    title,
                    parent_id,
                    topics,
                    owners,
                    targets,
                    mentions,
                    target_workspace,
                    broadcast,
                    discussion,
                },
            ),
            FrontendEvent::RetryBoardSharing { allow_public, .. } => {
                self.retry_board_sharing_events(client_id, context, allow_public)
            }
            FrontendEvent::OpenBoardOriginAgent {
                id,
                origin_session_id,
            } => self.open_board_origin_agent_events(&client_id, &id, &origin_session_id),
            FrontendEvent::SelectProfile { id, profile_name } => {
                self.select_profile_events(&client_id, &id, &profile_name)
            }
            FrontendEvent::CreateProfile { id, name } => {
                self.create_profile_events(&client_id, &id, &name)
            }
            FrontendEvent::SetActiveProfile { id, profile_name } => {
                self.set_active_profile_events(&client_id, &id, &profile_name)
            }
            FrontendEvent::SaveProfile {
                id,
                current_name,
                name,
                description,
                env_vars,
                disabled_env,
            } => self.save_profile_events(
                &client_id,
                &id,
                ProfileSaveRequest {
                    current_name,
                    name,
                    description,
                    env_vars,
                    disabled_env,
                },
            ),
            FrontendEvent::DeleteProfile { id, profile_name } => {
                self.delete_profile_events(&client_id, &id, &profile_name)
            }
            FrontendEvent::OpenIssueLaunchWizard { id, issue_number } => {
                self.open_issue_launch_wizard_events(&client_id, &id, issue_number)
            }
            FrontendEvent::OpenStartWorkInAgentKanban { board_id, lane_id } => {
                self.open_start_work_in_agent_kanban(&client_id, &board_id, lane_id)
            }
            FrontendEvent::OpenAgentKanbanLaunchWizard { board_id, lane_id } => {
                self.open_agent_kanban_launch_wizard(&client_id, &board_id, lane_id)
            }
            FrontendEvent::ResumeWorkspace { source, journal_id } => {
                self.resume_workspace_events(context, &client_id, source, journal_id)
            }
            FrontendEvent::ListResumableAgents {
                operation_id,
                workspace_id,
            } => self.list_resumable_agents_events(context, &client_id, operation_id, workspace_id),
            FrontendEvent::ResumeWorkspaceAgent {
                operation_id,
                session_id,
                agent_session_id,
            } => self.resume_workspace_agent_events(
                context,
                &client_id,
                operation_id,
                session_id,
                agent_session_id,
            ),
            FrontendEvent::LoadSessionHistory {
                request_id,
                session_id,
                before,
                include_output,
            } => self.load_session_history_events(
                context,
                client_id,
                request_id,
                session_id,
                before,
                include_output,
            ),
            FrontendEvent::LoadSessionWork {
                request_id,
                session_id,
                work_id,
                before,
            } => self.load_session_work_events(
                context, client_id, request_id, session_id, work_id, before,
            ),
            FrontendEvent::LoadTaskTokens {
                request_id,
                issue_number,
            } => self.task_tokens_events(client_id, context, request_id, issue_number),
            FrontendEvent::LoadTaskNotes {
                request_id,
                issue_number,
            } => self.load_task_notes_events(context, client_id, request_id, issue_number),
            FrontendEvent::ReplyToTaskNote {
                request_id,
                issue_number,
                note_id,
                text,
            } => self.reply_to_task_note_events(
                context,
                client_id,
                request_id,
                issue_number,
                note_id,
                text,
            ),
            FrontendEvent::LoadStartByHand {
                request_id,
                issue_number,
                from_queue,
            } => self.start_by_hand_choices_events(
                context,
                client_id,
                request_id,
                issue_number,
                from_queue,
            ),
            FrontendEvent::StartByHand { ask } => {
                self.start_by_hand_events(context, &client_id, ask)
            }
            FrontendEvent::LoadStartNote {
                request_id,
                issue_number,
            } => self.start_note_events(context, client_id, request_id, issue_number, None),
            FrontendEvent::SaveStartNote {
                request_id,
                issue_number,
                text,
            } => self.start_note_events(context, client_id, request_id, issue_number, Some(text)),
            FrontendEvent::LoadMergedChecks {
                request_id,
                issue_number,
            } => self.merged_checks_events(context, client_id, request_id, issue_number),
            FrontendEvent::ReportMergedCheck {
                request_id,
                issue_number,
                criterion_id,
                text,
                works,
                note,
            } => match self.merged_check_report(
                context,
                issue_number,
                &criterion_id,
                &text,
                works,
                &note,
            ) {
                Ok(words) => self.home_pm_send_events(
                    client_id,
                    context.project_key.as_str(),
                    &words,
                    request_id,
                    Vec::new(),
                    (None, None),
                ),
                Err(error) => home_conversation::home_send_refusal(&client_id, request_id, &error),
            },
            FrontendEvent::StageSessionFiles {
                request_id,
                session_id,
                files,
            } => self.stage_session_files_events(context, client_id, request_id, session_id, files),
            FrontendEvent::AddFollowUpTask {
                request_id,
                issue_number,
                text,
            } => self.add_follow_up_task_events(context, client_id, request_id, issue_number, text),
            FrontendEvent::StopTask {
                request_id,
                issue_number,
                how,
                next,
                reason,
            } => self.stop_task_events(
                context,
                client_id,
                request_id,
                issue_number,
                how,
                next,
                reason,
            ),
            FrontendEvent::ContinueSession {
                operation_id,
                session_id,
                text,
            } => self.continue_session_events(context, &client_id, operation_id, session_id, &text),
            FrontendEvent::ContinueWork {
                operation_id,
                work_id,
            } => self.continue_work_events(context, &client_id, operation_id, work_id),
            FrontendEvent::ResumeBranchLatestAgent { id, branch_name } => {
                self.resume_branch_latest_agent_events(&client_id, &id, &branch_name)
            }
            // The Branches screen is not a backend window: the project it was
            // asked from is the one the wizard opens in.
            FrontendEvent::OpenLaunchWizard {
                id,
                branch_name,
                linked_issue_number,
            } if id == gwt::repository_screen::REPOSITORY_SCREEN_ID => self
                .open_branches_screen_launch_wizard(
                    context,
                    &client_id,
                    &branch_name,
                    linked_issue_number,
                ),
            FrontendEvent::OpenLaunchWizard {
                id,
                branch_name,
                linked_issue_number,
            } => self.open_launch_wizard(&client_id, &id, &branch_name, linked_issue_number),
            FrontendEvent::OpenActiveWorkLaunchWizard {
                branch_name,
                linked_issue_number,
            } => self.open_active_work_launch_wizard(
                context,
                &client_id,
                &branch_name,
                linked_issue_number,
            ),
            FrontendEvent::LaunchWizardAction { action } => {
                self.handle_launch_wizard_action_for_client(context, Some(&client_id), action)
            }
            FrontendEvent::SetSchedulerEnabled { enabled } => {
                if enabled {
                    if let Some(message) = self.scheduler_start_refusal(context) {
                        return self.scheduler_start_refused_events(context, &client_id, message);
                    }
                }
                let publication = self.publish_project_scheduler_control(
                    context,
                    serde_json::json!({ "enabled": enabled }),
                );
                let events = self.scheduler_authorizing_control_result_events(
                    context,
                    &client_id,
                    publication,
                    "enabled",
                    |monitor| {
                        monitor
                            .set_enabled_with_effect_revocation(enabled)
                            .ok_or_else(|| "authority epoch exhausted".to_string())?;
                        monitor.note_person_switch(
                            Some(enabled),
                            None,
                            &gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds(),
                        );
                        Ok(())
                    },
                );
                if !enabled {
                    self.give_up_the_start_with_the_first_order(context);
                }
                events
            }
            FrontendEvent::SetProjectAutonomy {
                project_key,
                running,
                automatic,
                force_stop,
                now,
            } => {
                if project_key
                    .as_deref()
                    .is_some_and(|key| key != context.project_key.as_str())
                {
                    tracing::warn!(project_key = %context.project_key, "rejected project stop/start for another project");
                    return Vec::new();
                }
                let mut events = self.set_project_autonomy_events(
                    context,
                    client_id.clone(),
                    running,
                    automatic,
                    force_stop,
                );
                if now && !running {
                    events.extend(self.stop_all_tasks_events(context, client_id));
                }
                events
            }
            FrontendEvent::SetSchedulerAutonomousMode { enabled } => {
                let publication = self.publish_project_scheduler_control(
                    context,
                    serde_json::json!({ "autonomous_mode": enabled }),
                );
                let events = self.scheduler_authorizing_control_result_events(
                    context,
                    &client_id,
                    publication,
                    "autonomous-mode",
                    |monitor| {
                        monitor
                            .set_autonomous_mode_with_effect_revocation(enabled)
                            .ok_or_else(|| "authority epoch exhausted".to_string())?;
                        monitor.note_person_switch(
                            None,
                            Some(enabled),
                            &gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds(),
                        );
                        Ok(())
                    },
                );
                if !enabled {
                    self.give_up_the_start_with_the_first_order(context);
                }
                events
            }
            FrontendEvent::SetAutoApplyUpdates { enabled } => {
                self.set_global_auto_apply_updates_events(&client_id, enabled)
            }
            FrontendEvent::SetUpdateHours { hours } => {
                self.set_update_hours_events(&client_id, hours)
            }
            FrontendEvent::SetProjectMark { mark, picture } => self.set_project_mark_events(
                context,
                &client_id,
                mark.as_deref(),
                picture.as_deref(),
            ),
            FrontendEvent::ListProjectPictures => self.project_pictures_events(context, client_id),
            FrontendEvent::GetProjectBaseBranch => {
                self.project_base_branch_events(context, client_id, None)
            }
            FrontendEvent::SetProjectBaseBranch { branch } => {
                self.project_base_branch_events(context, client_id, Some(branch))
            }
            FrontendEvent::GetRepositoryLabels { refresh } => {
                self.repository_labels_events(context, &client_id, refresh)
            }
            FrontendEvent::GetSchedulerProfiles => {
                let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&context.project_root);
                match gwt::load_scheduler_prefs(&prefs_path) {
                    Ok(prefs) => {
                        let profiles = prefs.launch_profile_pool();
                        let choices =
                            self.scheduler_profile_choices(&context.project_root, &profiles);
                        vec![OutboundEvent::reply(
                            client_id,
                            BackendEvent::SchedulerProfiles {
                                project_root: context.project_root.display().to_string(),
                                profiles,
                                choices,
                                request_id: None,
                            },
                        )]
                    }
                    Err(error) => self.scheduler_control_error_events(
                        Some(&context.project_root),
                        Some(&client_id),
                        gwt::runtime_daemon_events::SchedulerControlPublishError::Rejected(
                            format!("failed to load Issues profiles: {error}"),
                        ),
                        "profiles-get",
                        None,
                    ),
                }
            }
            FrontendEvent::SchedulerProfilesSet {
                profiles,
                usage_threshold_percent,
                request_id,
            } => self.scheduler_profiles_set_events(
                context,
                &client_id,
                profiles,
                usage_threshold_percent,
                request_id,
            ),
            FrontendEvent::SetSchedulerDeliveryLimits { change } => match change.check() {
                Ok(()) => self.enqueue_scheduler_lane_control(
                    context,
                    client_id,
                    SchedulerLaneControl::DeliveryLimits(change),
                ),
                Err(message) => self
                    .scheduler_project_notification(
                        Some(&context.project_root),
                        BackendEvent::SchedulerToast {
                            host_notice: false,
                            notification_transition: None,
                            notification_transition_id: None,
                            level: "error".to_string(),
                            message,
                            issue_number: None,
                        },
                    )
                    .into_iter()
                    .collect(),
            },
            FrontendEvent::SetSchedulerMaxActiveAgents { max_active_agents } => self
                .enqueue_scheduler_lane_control(
                    context,
                    client_id,
                    SchedulerLaneControl::MaxActive {
                        max_active_agents,
                        changed_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds(),
                        control_id: uuid::Uuid::new_v4().to_string(),
                    },
                ),
            FrontendEvent::ReorderSchedulerIssues { issue_numbers } => {
                let priority_order = issue_numbers;
                let publication = self.publish_project_scheduler_control(
                    context,
                    serde_json::json!({ "priority_order": priority_order.clone() }),
                );
                self.scheduler_control_result_events(
                    context,
                    &client_id,
                    publication,
                    "reorder",
                    |monitor| {
                        monitor.person_puts_in_order(
                            &priority_order,
                            &gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
                        );
                    },
                )
            }
            FrontendEvent::SchedulerQueuePush {
                issue_numbers,
                force,
            } => self.enqueue_scheduler_lane_control(
                context,
                client_id,
                SchedulerLaneControl::QueuePush {
                    issue_numbers,
                    force,
                    now: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
                },
            ),
            FrontendEvent::SchedulerQueueRemove { issue_numbers } => self
                .enqueue_scheduler_lane_control(
                    context,
                    client_id,
                    SchedulerLaneControl::QueueRemove {
                        issue_numbers,
                        now: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
                    },
                ),
            FrontendEvent::SchedulerQueueAdopt { terminal } => self.enqueue_scheduler_lane_control(
                context,
                client_id,
                SchedulerLaneControl::QueueAdopt {
                    terminal,
                    now: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
                },
            ),
            FrontendEvent::SchedulerQueueMove {
                issue_number,
                position,
            } => self.enqueue_scheduler_lane_control(
                context,
                client_id,
                SchedulerLaneControl::QueueMove {
                    issue_number,
                    position,
                    now: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
                },
            ),
            FrontendEvent::OpenScheduler => Vec::new(),
            FrontendEvent::ListScheduler => self.list_scheduler_events_with_reader(
                context,
                &client_id,
                gwt::daemon_publisher::read_scheduler_status,
            ),
            // Internal agent-listener command. Browser-scoped requests are
            // deliberately inert; the authenticated route below owns it.
            FrontendEvent::AgentSchedulerScanNow { .. } => Vec::new(),
            // Issue #3628 (AC-3): the recovery Launch Now never was. That path
            // only ever offered "start an agent", so an operator who
            // wanted the row back in the queue had to edit the state file.
            FrontendEvent::SchedulerRequeue { issue_number } => {
                let reason = gwt::scheduler::PUT_BACK_TO_GO_ON;
                let publication = self.publish_project_scheduler_control(
                    context,
                    serde_json::json!({
                        "requeue": { "issue_number": issue_number, "reason": reason }
                    }),
                );
                self.scheduler_control_result_events(
                    context,
                    &client_id,
                    publication,
                    "requeue",
                    |monitor| {
                        let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds();
                        // The driver owns the safety decision: a row a launch
                        // still owns is refused here exactly as it is in the
                        // daemon and the CLI.
                        monitor.requeue_failed_issue(issue_number, reason, &now);
                    },
                )
            }
            FrontendEvent::SchedulerConfigureIssue {
                issue_number,
                linked_issue_kind,
            } => self.open_scheduler_configure_wizard_events(
                context,
                &client_id,
                issue_number,
                linked_issue_kind.unwrap_or(gwt::LinkedIssueKind::Issue),
            ),
            FrontendEvent::SchedulerConfigureProfile => {
                self.open_scheduler_configure_profile_wizard_events(context, &client_id)
            }
            FrontendEvent::CheckForUpdates => self.check_for_updates_events(),
            FrontendEvent::ApplyUpdate => self.apply_pending_update_events(&client_id),
            FrontendEvent::ApplyUpdateStart => self.apply_update_start_events(&client_id),
            FrontendEvent::ApplyUpdateToVersion { version } => {
                self.apply_update_to_version_events(&client_id, version)
            }
            FrontendEvent::CloseWork {
                work_id,
                close_kind,
            } => self.close_work(context, &client_id, &work_id, &close_kind),
            FrontendEvent::CancelUpdateDownload { version } => {
                self.cancel_update_download_events(version)
            }
            FrontendEvent::ApplyUpdateLater => self.apply_update_later_events(&client_id),
            FrontendEvent::ApplyUpdateRestartNow => {
                self.apply_update_restart_now_events(&client_id)
            }
            FrontendEvent::GetUpdateRestartImpact { request_id } => {
                self.get_update_restart_impact_events(&client_id, &request_id)
            }
            FrontendEvent::ApplyUpdateWhenIdle => self.apply_update_when_idle_events(&client_id),
            FrontendEvent::CancelUpdateAutoApply => self.cancel_update_auto_apply_events(),
            FrontendEvent::OpenUpdateLog { log_path } => {
                self.open_update_log_events(&client_id, log_path)
            }
            FrontendEvent::OpenServerUrl { url } => self.open_server_url_events(&client_id, url),
            FrontendEvent::ListSupportedAgents => {
                self.spawn_supported_agent_list(client_id);
                Vec::new()
            }
            FrontendEvent::MaintainSupportedAgent { agent_id, action } => {
                self.maintain_supported_agent_events(client_id, agent_id, action)
            }
            FrontendEvent::ListAgentVersions { agent_id } => {
                self.list_agent_versions(client_id, agent_id);
                Vec::new()
            }
            FrontendEvent::KeepAgentVersion { agent_id, version } => {
                self.keep_agent_version_events(client_id, agent_id, version)
            }
            FrontendEvent::UseOfficialAgent { agent_id } => {
                self.use_official_agent_events(client_id, agent_id)
            }
            FrontendEvent::SetAgentAutoUpdate { agent_id, enabled } => {
                self.set_agent_auto_update_events(client_id, agent_id, enabled)
            }
            FrontendEvent::ListCustomAgents => vec![OutboundEvent::reply(
                client_id,
                gwt::custom_agents_dispatch::list_event(),
            )],
            FrontendEvent::ListCustomAgentPresets => vec![OutboundEvent::reply(
                client_id,
                gwt::custom_agents_dispatch::list_presets_event(),
            )],
            FrontendEvent::AddCustomAgentFromPreset { input } => {
                let event = gwt::custom_agents_dispatch::add_from_preset_event(
                    gwt::PresetId::ClaudeCodeOpenaiCompat,
                    serde_json::to_value(input)
                        .expect("custom agent preset payload should serialize"),
                );
                self.custom_agent_reply_with_cache_refresh(client_id, event)
            }
            FrontendEvent::UpdateCustomAgent { agent } => {
                let event = gwt::custom_agents_dispatch::update_event(*agent);
                self.custom_agent_reply_with_cache_refresh(client_id, event)
            }
            FrontendEvent::DeleteCustomAgent { agent_id } => {
                let event = gwt::custom_agents_dispatch::delete_event(agent_id);
                self.custom_agent_reply_with_cache_refresh(client_id, event)
            }
            FrontendEvent::TestBackendConnection { base_url, api_key } => {
                self.spawn_backend_connection_probe(client_id, base_url, api_key);
                Vec::new()
            }
            event @ (FrontendEvent::GetExecutionEnvironments
            | FrontendEvent::AddPoolAccount { .. }
            | FrontendEvent::SignInPoolAccount { .. }
            | FrontendEvent::SaveCopilotAccount { .. }
            | FrontendEvent::SaveApiKeyAccount { .. }
            | FrontendEvent::ModelServer { .. }
            | FrontendEvent::MovePoolAccount { .. }
            | FrontendEvent::UsePoolAccount { .. }
            | FrontendEvent::SetAccountOrder { .. }
            | FrontendEvent::SetAccountUsed { .. }
            | FrontendEvent::RenamePoolAccount { .. }
            | FrontendEvent::DeletePoolAccount { .. }
            | FrontendEvent::ResumeNextPoolAccount { .. }
            | FrontendEvent::PoolAccountLoginInput { .. }
            | FrontendEvent::ClosePoolAccountLogin { .. }
            | FrontendEvent::AddExecutionEnvironment { .. }
            | FrontendEvent::UpdateExecutionEnvironment { .. }
            | FrontendEvent::DeleteExecutionEnvironment { .. }
            | FrontendEvent::SetProjectAccounts { .. }
            | FrontendEvent::SetProjectRunsOn { .. }
            | FrontendEvent::SetProjectEnvironmentDocker { .. }
            | FrontendEvent::SetPmExecutionEnvironments { .. }
            | FrontendEvent::SetAgentExecutionEnvironments { .. }) => {
                self.execution_environment_events(&client_id, Some(context), event)
            }
            FrontendEvent::AddTask {
                request_id,
                task,
                queue,
            } => self.add_task_events(client_id, context, request_id, task, queue),
            FrontendEvent::LoadFinishedWork { request_id } => {
                self.finished_work_events(client_id, context, request_id)
            }
            FrontendEvent::LoadThemes {
                request_id,
                further,
            } => self.theme_events(
                client_id,
                context,
                request_id,
                further,
                themes::ThemeRequest::Read,
            ),
            FrontendEvent::Repository {
                request_id,
                request,
            } => self.repository_events(client_id, context, request_id, request),
            FrontendEvent::Team {
                request_id,
                request,
            } => self.team_events(client_id, context, request_id, request),
            FrontendEvent::OwnMachines {
                request_id,
                request,
            } => self.own_machines_events(client_id, context, request_id, request),
            FrontendEvent::LoadContainers { request_id } => {
                self.container_events(client_id, context, request_id, None)
            }
            FrontendEvent::ChangeContainer { request_id, change } => {
                self.container_events(client_id, context, request_id, Some(change))
            }
            FrontendEvent::LoadSpecs {
                request_id,
                spec,
                issue,
            } => self.project_spec_events(client_id, context, request_id, spec, issue),
            FrontendEvent::ProjectMemory {
                request_id,
                query,
                limit,
                change,
            } => self.project_memory_events(client_id, context, request_id, query, limit, change),
            FrontendEvent::LoadLandedMetric { request_id } => {
                self.landed_metric_events(context, request_id)
            }
            FrontendEvent::GetProjectEnvironmentSet => {
                self.project_environment_set_events(&client_id, &context.project_root, None)
            }
            FrontendEvent::SetProjectEnvironmentSet { name } => {
                self.project_environment_set_events(&client_id, &context.project_root, Some(name))
            }
            FrontendEvent::DeleteTheme {
                number,
                request_id,
                further,
            } => self.theme_events(
                client_id,
                context,
                request_id,
                further,
                themes::ThemeRequest::Delete(number),
            ),
            FrontendEvent::ChangeTheme {
                number,
                request_id,
                further,
                change,
            } => self.theme_events(
                client_id,
                context,
                request_id,
                further,
                themes::ThemeRequest::Change(number, change),
            ),
            FrontendEvent::ListAgentBackends { agent } => vec![OutboundEvent::reply(
                client_id,
                gwt::agent_backend_dispatch::list_event(agent),
            )],
            FrontendEvent::AddAgentBackend { agent, profile } => vec![OutboundEvent::reply(
                client_id,
                gwt::agent_backend_dispatch::add_event(agent, *profile),
            )],
            FrontendEvent::UpdateAgentBackend { agent, id, profile } => vec![OutboundEvent::reply(
                client_id,
                gwt::agent_backend_dispatch::update_event(agent, id, *profile),
            )],
            FrontendEvent::DeleteAgentBackend { agent, id } => vec![OutboundEvent::reply(
                client_id,
                gwt::agent_backend_dispatch::delete_event(agent, id),
            )],
            FrontendEvent::TestAgentBackendConnection {
                agent,
                base_url,
                api_key,
            } => {
                self.spawn_agent_backend_connection_probe(client_id, agent, base_url, api_key);
                Vec::new()
            }
            FrontendEvent::StartMigration { tab_id, recover } => {
                self.start_migration_events(&tab_id, recover)
            }
            FrontendEvent::SkipMigration { tab_id } => self.skip_migration_events(&tab_id),
            FrontendEvent::QuitMigration { tab_id } => self.quit_migration_events(&tab_id),
            FrontendEvent::GetUpdateSettings => vec![OutboundEvent::reply(
                &client_id,
                self.update_settings_event(Some(&context.project_root)),
            )],
            FrontendEvent::GetHookDoctor { request_id, repair } => {
                self.spawn_hook_doctor(context, client_id, request_id, repair, None)
            }
            FrontendEvent::BugReport {
                request_id,
                request,
            } => self.spawn_bug_report(Some(context), client_id, request_id, request),
            FrontendEvent::UpdateUserHooks { request_id, change } => {
                self.spawn_hook_doctor(context, client_id, request_id, false, Some(change))
            }
            FrontendEvent::GetSystemSettings => self.system_settings_get_events(client_id),
            FrontendEvent::GetNotificationSettings => {
                project_notifications::settings_events(client_id, None)
            }
            FrontendEvent::UpdateNotificationSettings { settings } => {
                project_notifications::settings_events(client_id, Some(settings))
            }
            FrontendEvent::MarkNotices { ids, action } => self.mark_notices(&ids, action),
            FrontendEvent::GetBoardAuthStatus => self.board_auth_status_events(client_id, None),
            FrontendEvent::BoardProviderSignIn { provider } => {
                self.board_provider_sign_in_events(client_id, &provider)
            }
            FrontendEvent::BoardProviderSignOut { provider } => {
                self.board_provider_sign_out_events(client_id, &provider)
            }
            FrontendEvent::UpdateBoardProviderConfig {
                provider,
                client_id: provider_client_id,
                default_channel,
                tenant_id,
                client_secret,
            } => self.board_provider_config_update_events(
                client_id,
                &provider,
                provider_client_id,
                default_channel,
                tenant_id,
                client_secret,
            ),
            FrontendEvent::UpdateBoardOauthPort { port } => {
                self.board_oauth_port_update_events(client_id, port)
            }
            FrontendEvent::UpdateBoardDiscussions { enabled, category } => {
                let root = Some(context.project_root.as_path());
                self.board_discussions_update_events(client_id, root, enabled, category)
            }
            FrontendEvent::GetProjectBoardConfig { project_root } => {
                self.project_board_config_events(client_id, project_root)
            }
            FrontendEvent::UpdateProjectBoardConfig {
                project_root,
                provider,
                channel,
                tenant,
            } => self.project_board_config_update_events(
                client_id,
                project_root,
                provider,
                channel,
                tenant,
            ),
            FrontendEvent::UpdateSystemSettings {
                language,
                codex_trust_managed_hooks,
                board_provider,
                agent_resource,
            } => self.system_settings_update_events(
                client_id,
                language,
                codex_trust_managed_hooks,
                board_provider,
                agent_resource,
            ),
            FrontendEvent::DeveloperMode {
                request_id,
                request,
            } => self.developer_mode_events(client_id, request_id, request),
            FrontendEvent::GetMachineSettings => self.machine_settings_events(client_id, None),
            FrontendEvent::LookAtProjectsFolder { folder } => {
                self.projects_folder_look_events(client_id, folder)
            }
            FrontendEvent::UpdateMachineSettings { change } => {
                self.machine_settings_events(client_id, Some(change))
            }
            FrontendEvent::GetAutostartStatus => self.autostart_status_events(client_id),
            FrontendEvent::UpdateAutostart { enabled } => {
                self.autostart_update_events(client_id, enabled)
            }
            FrontendEvent::SaveUiTrace { trace } => {
                self.save_ui_trace_events(Some(context), client_id, trace)
            }
            FrontendEvent::OpenReleaseNotes { id, focus_version } => {
                self.release_notes_events(client_id, id, focus_version)
            }
        }
    }

    pub(crate) fn frontend_sync_events(&mut self, client_id: &str) -> Vec<OutboundEvent> {
        self.refresh_github_limit();
        let mut events = vec![OutboundEvent::reply(
            client_id,
            BackendEvent::HubState {
                hub: self.hub_state_view(),
            },
        )];
        events.push(self.side_list_reply(client_id));
        events.push(self.notice_list_reply(client_id));
        if let Some(state) = &self.pending_update {
            events.push(OutboundEvent::reply(
                client_id,
                BackendEvent::UpdateState(state.clone()),
            ));
        }
        events.extend(self.staged_update_sync_events(client_id));
        events.push(OutboundEvent::reply(
            client_id,
            BackendEvent::UpdateCheckResult {
                checking: self.update_check_in_flight,
                offer_update: false,
                result: None,
                previous_failure: None,
            },
        ));
        events
    }

    /// Bootstrap may retain an automatic payload after OFF/Autonomous or
    /// elevation checks. Hydrate it as ready on every connection, including
    /// a fresh process whose release poll is suppressed by that manifest.
    fn staged_update_sync_events(&mut self, client_id: &str) -> Vec<OutboundEvent> {
        let current_exe = std::env::current_exe().ok();
        self.staged_update_sync_events_for_exe(client_id, current_exe.as_deref())
    }

    /// Issue #3807 (AC-1): `current_exe` locates the installed bundle whose
    /// version decides whether the staged release is still an update.
    fn staged_update_sync_events_for_exe(
        &mut self,
        client_id: &str,
        current_exe: Option<&std::path::Path>,
    ) -> Vec<OutboundEvent> {
        let current_version =
            gwt_core::update::effective_current_version_for(env!("CARGO_PKG_VERSION"), current_exe);
        let Some(manifest) = gwt_core::update::load_pending_update_manifest().filter(|manifest| {
            gwt_core::update::pending_version_is_newer(&manifest.version, &current_version)
                && gwt_core::update::update_awaiting_os_restart().is_none()
                && !matches!(&self.pending_update,
                    Some(gwt_core::update::UpdateState::Available { latest, .. })
                        if gwt_core::update::pending_version_is_newer(latest, &manifest.version))
        }) else {
            return Vec::new();
        };
        let state = gwt_core::update::UpdateState::Available {
            current: current_version,
            latest: manifest.version.clone(),
            release_url: manifest.asset_url.clone(),
            asset_url: Some(manifest.asset_url.clone()),
            checked_at: gwt_core::timestamp::UtcTimestamp::now(),
        };
        self.pending_update = Some(state.clone());
        let mut events = vec![
            OutboundEvent::reply(client_id, BackendEvent::UpdateState(state)),
            OutboundEvent::reply(
                client_id,
                BackendEvent::UpdateApplyPendingPersisted {
                    version: manifest.version.clone(),
                },
            ),
        ];
        if manifest.origin == gwt_core::update::PendingUpdateOrigin::Automatic
            && current_exe.is_none_or(|exe| {
                gwt_core::update::prepared_payload_requires_elevation(&manifest.payload, exe)
            })
        {
            events.push(OutboundEvent::reply(
                client_id,
                BackendEvent::UpdateAutoApply {
                    version: manifest.version.clone(),
                    phase: gwt::protocol::UpdateAutoApplyPhase::ElevationRequired,
                    grace_secs: None,
                },
            ));
            events.push(OutboundEvent::reply(
                client_id,
                update_notice("warn", update_elevation_notice(&manifest.version)).event,
            ));
        }
        events
    }

    /// What the terminals of this project show whose agent never started.
    pub(crate) fn launch_error_screens(&self, context: &ProjectContext) -> Vec<(String, Vec<u8>)> {
        let details = self.launch_error_terminal_details.iter();
        details
            .filter(|(id, _)| {
                self.project_key_for_window(id) == Some(&context.project_key)
                    && !self.runtimes.contains_key(*id)
                    && self.window_status(id) == Some(WindowProcessStatus::Error)
            })
            .map(|(id, detail)| (id.clone(), Self::launch_error_terminal_bytes(detail)))
            .collect()
    }

    pub(crate) fn frontend_project_sync_events(
        &mut self,
        client_id: &str,
        context: &ProjectContext,
    ) -> Vec<OutboundEvent> {
        if !self.project_context_is_current(context) {
            return Vec::new();
        }
        if let Some(state) = self.project_state(context) {
            // A new client has not seen the previous project broadcast.
            state.scheduler_inbox_broadcast_revision.set(None);
        }
        // Issue #7702: the sync view below is one slice. Snapshot requests
        // that do not fit continue on a fresh budget.
        let mut slice_budget = GuiSliceBudget::production();
        // Hydration replies only to its requesting client. Establish the first
        // baseline, but leave subsequent changes for the event-loop refresh so
        // other bound clients receive their project-scoped update as well.
        if self
            .project_aggregates
            .get(&context.project_key)
            .is_none_or(|state| state.generation != context.generation)
        {
            let _ = self.refresh_project_aggregate(context);
        }

        let terminal_statuses = self
            .window_details
            .iter()
            .filter(|(id, _)| self.project_key_for_window(id) == Some(&context.project_key))
            .filter_map(|(id, detail)| {
                self.window_status(id)
                    .map(|status| (id.clone(), status, detail.clone()))
            })
            .collect();
        let mut terminal_previews: HashMap<String, String> = self
            .remote_terminal_previews
            .iter()
            .filter(|(id, _)| self.project_key_for_window(id) == Some(&context.project_key))
            .map(|(id, text)| (id.clone(), text.clone()))
            .collect();
        let runtime_snapshot_ids = self
            .runtimes
            .iter()
            .filter(|(id, _)| self.project_key_for_window(id) == Some(&context.project_key))
            .map(|(id, runtime)| {
                terminal_previews.insert(
                    id.clone(),
                    runtime_events::terminal_preview_text(&runtime.screen),
                );
                id.clone()
            })
            .collect::<std::collections::HashSet<_>>();
        // Live projections contain only the visible grid. Request the owner's
        // semantic history instead of replacing xterm's scrollback with it.
        let screens = self.launch_error_screens(context).into_iter();
        let terminal_snapshots = screens.map(|(id, screen)| (id, screen, None)).collect();

        let mut events = build_frontend_sync_events(
            client_id,
            self.project_state_view(context)
                .expect("current project context"),
            terminal_statuses,
            terminal_snapshots,
            self.project_state(context)
                .and_then(|state| state.launch_wizard.as_ref())
                .map(|wizard| wizard.wizard.view()),
            self.pending_update.clone(),
        );
        events.extend(self.staged_update_sync_events(client_id));
        events.push(OutboundEvent::reply(
            client_id,
            BackendEvent::UpdateCheckResult {
                checking: self.update_check_in_flight,
                offer_update: false,
                result: None,
                previous_failure: None,
            },
        ));
        events.splice(
            1..1,
            terminal_previews.into_iter().map(|(id, text)| {
                OutboundEvent::reply(client_id, BackendEvent::TerminalPreview { id, text })
            }),
        );
        if let Some(event) = self.active_work_projection_reply(client_id, &context.tab_id) {
            events.insert(1, event);
        }
        events.push(OutboundEvent::reply(
            client_id,
            BackendEvent::WorkspaceStateNotice {
                notice: self
                    .project_state(context)
                    .and_then(|state| state.workspace_state_notice.clone()),
            },
        ));
        if let Some(health) = self
            .project_state(context)
            .and_then(|state| state.project_owner_health.clone())
        {
            events.push(OutboundEvent::reply(
                client_id,
                BackendEvent::ProjectOwnerHealth { health },
            ));
        }
        // SPEC-3431 FR-026: hydrate the PM settings panel on connect. Without
        // this a freshly loaded page shows the panel's built-in defaults until
        // some unrelated PM transition happens to broadcast.
        events.extend(self.pm_status_reply_events(context, client_id));
        if let Some(state) = self.project_aggregates.get(&context.project_key) {
            events.push(OutboundEvent::reply(
                client_id,
                BackendEvent::ProjectAgentAggregate {
                    aggregate: state.aggregate.clone(),
                },
            ));
        }
        // A page that was away missed the changes, and its next one builds on this.
        events.extend(self.task_standings_reply(context, client_id));
        // SPEC-1934 US-6.1: surface pending migrations to a newly-connected
        // frontend during state hydration so the modal opens without waiting
        // for another roundtrip.
        events.extend(self.migration_detected_replies(client_id, context));
        events.extend(self.migration_recovery_replies(client_id, context));
        // Issue #4433 AC-2: a WebView reload wipes the page's cleanup state, so
        // the reloaded client cannot name the operation to re-sync. Hand it
        // every live cleanup here instead, or it would see nothing until the
        // worker happens to emit again.
        events.extend(self.live_branch_cleanup_replies(context, client_id));
        slice_budget.record();
        let runtime_snapshot_ids = self.take_frontend_ready_snapshot_ids(
            client_id,
            context,
            runtime_snapshot_ids.into_iter().collect(),
            &mut slice_budget,
        );
        for id in runtime_snapshot_ids {
            events.extend(self.request_owner_snapshot(&id, Some(client_id.to_string())));
        }
        events.insert(
            0,
            OutboundEvent::reply(
                client_id,
                BackendEvent::HubState {
                    hub: self.hub_state_view(),
                },
            ),
        );
        events
    }
}

/// Process-local attention history, fenced by the open Project incarnation.
pub(crate) struct ProjectAggregateState {
    generation: u64,
    statuses: HashMap<String, WindowProcessStatus>,
    aggregate: gwt::protocol::ProjectAgentAggregate,
}

impl AppRuntime {
    fn project_agent_statuses(
        &self,
        context: &ProjectContext,
    ) -> HashMap<String, WindowProcessStatus> {
        let mut status_for = self.tab_window_status_reader(&context.tab_id);
        self.tab(&context.tab_id)
            .into_iter()
            .flat_map(|tab| tab.workspace.persisted().windows.iter())
            .filter(|window| window.preset.is_agent_terminal())
            .filter_map(|window| {
                let id = combined_window_id(&context.tab_id, &window.id);
                let status =
                    gwt::idle_seats::status_for_attention(status_for(&id)?, window.released);
                // The PM has its own mark, and works on no task: while nothing
                // is wrong with it, "1 running" would name work that is not there.
                let quiet = matches!(
                    status,
                    WindowProcessStatus::Running
                        | WindowProcessStatus::Starting
                        | WindowProcessStatus::Idle
                );
                (!quiet || !self.window_is_pm(&context.project_root, &id, window))
                    .then_some((id, status))
            })
            .collect()
    }

    /// SPEC #5016 AC-HS1 derived-state definition, kept in this one place:
    /// RUN is a working or launching agent; BLOCK is every agent that needs the
    /// operator, including stopped, interrupted and errored panes; IDLE waits for
    /// new work; ERROR is the subset of BLOCK whose runtime failed.
    fn aggregate_counts(
        statuses: &HashMap<String, WindowProcessStatus>,
    ) -> gwt::protocol::ProjectAgentAggregate {
        let mut aggregate = gwt::protocol::ProjectAgentAggregate::default();
        for status in statuses.values() {
            match status {
                WindowProcessStatus::Running | WindowProcessStatus::Starting => {
                    aggregate.running_count += 1
                }
                WindowProcessStatus::Waiting => {
                    aggregate.block_count += 1;
                    aggregate.waiting_count += 1;
                }
                WindowProcessStatus::Stopped | WindowProcessStatus::Interrupted => {
                    aggregate.block_count += 1
                }
                WindowProcessStatus::Error => {
                    aggregate.block_count += 1;
                    aggregate.error_count += 1;
                }
                WindowProcessStatus::Idle => aggregate.idle_count += 1,
            }
        }
        aggregate
    }

    pub(crate) fn refresh_project_aggregates(&mut self) -> Vec<OutboundEvent> {
        let contexts = self.project_contexts();
        self.project_aggregates.retain(|key, state| {
            contexts.iter().any(|context| {
                &context.project_key == key && context.generation == state.generation
            })
        });
        contexts
            .iter()
            .filter_map(|context| self.refresh_project_aggregate(context))
            .collect()
    }

    fn refresh_project_aggregate(&mut self, context: &ProjectContext) -> Option<OutboundEvent> {
        if !self.project_context_is_current(context) {
            return None;
        }
        let statuses = self.project_agent_statuses(context);
        let previous = self
            .project_aggregates
            .get(&context.project_key)
            .filter(|previous| previous.generation == context.generation);
        if previous.is_some_and(|previous| previous.statuses == statuses) {
            return None;
        }
        let mut aggregate = Self::aggregate_counts(&statuses);
        // A restored stopped pane is baseline state, not a newly arrived event.
        // Provider Idle is never interpreted as completion or new attention.
        aggregate.unread = previous.is_some_and(|previous| {
            previous.aggregate.unread
                || statuses.iter().any(|(id, status)| {
                    previous.statuses.get(id) != Some(status)
                        && matches!(
                            status,
                            WindowProcessStatus::Waiting
                                | WindowProcessStatus::Stopped
                                | WindowProcessStatus::Error
                        )
                })
        });
        self.next_project_aggregate_revision = self
            .next_project_aggregate_revision
            .checked_add(1)
            .expect("project aggregate revision exhausted");
        aggregate.revision = self.next_project_aggregate_revision;
        self.project_aggregates.insert(
            context.project_key.clone(),
            ProjectAggregateState {
                generation: context.generation,
                statuses,
                aggregate: aggregate.clone(),
            },
        );
        Some(OutboundEvent::project(
            context.project_key.clone(),
            BackendEvent::ProjectAgentAggregate { aggregate },
        ))
    }

    fn acknowledge_project_aggregate(
        &mut self,
        context: &ProjectContext,
        revision: u64,
        visible: bool,
        focused: bool,
    ) -> Vec<OutboundEvent> {
        let mut events: Vec<_> = self
            .refresh_project_aggregate(context)
            .into_iter()
            .collect();
        if !visible || !focused || !self.project_context_is_current(context) {
            return events;
        }
        let Some(state) = self.project_aggregates.get_mut(&context.project_key) else {
            return events;
        };
        // Only the exact server-issued revision was observed for this Project.
        // A future number can belong to another Project, so it is not an ack.
        if !state.aggregate.unread || revision != state.aggregate.revision {
            return events;
        }
        self.next_project_aggregate_revision = self
            .next_project_aggregate_revision
            .checked_add(1)
            .expect("project aggregate revision exhausted");
        state.aggregate.unread = false;
        state.aggregate.revision = self.next_project_aggregate_revision;
        events.push(OutboundEvent::project(
            context.project_key.clone(),
            BackendEvent::ProjectAgentAggregate {
                aggregate: state.aggregate.clone(),
            },
        ));
        events
    }

    pub(crate) fn tray_snapshot_after_aggregate_refresh(
        &self,
    ) -> gwt::cli::tray::menu::TraySnapshot {
        use gwt::cli::tray::menu::{TrayProjectEntry, TraySnapshot};
        let counts = self.side_list_counts();
        let open = self
            .project_contexts()
            .into_iter()
            .filter_map(|context| {
                let tab = self.tab(&context.tab_id)?;
                let (running_count, error_count) = counts
                    .get(context.project_key.as_str())
                    .copied()
                    .unwrap_or_default();
                Some(TrayProjectEntry {
                    project_key: context.project_key,
                    title: tab.title.clone(),
                    open: true,
                    running_count,
                    error_count,
                })
            })
            .collect();
        let recent = self
            .recent_projects
            .iter()
            .filter(|project| !project.off_list)
            .filter_map(|project| {
                Some(TrayProjectEntry {
                    project_key: self.recent_project_key(&project.path)?.clone(),
                    title: project.title.clone(),
                    open: false,
                    running_count: 0,
                    error_count: 0,
                })
            })
            .collect();
        TraySnapshot::new(open, recent, self.waiting_decisions.now)
    }

    /// A reopened project has a new ProjectContext generation even when its key is unchanged.
    fn sync_orphan_context(&self) -> String {
        let mut contexts = self
            .project_contexts()
            .into_iter()
            .map(|context| {
                (
                    context.project_key.to_string(),
                    context.generation,
                    context.tab_id,
                )
            })
            .collect::<Vec<_>>();
        contexts.sort();
        let generation = format!("{contexts:?}");
        self.daemon_supervisor.update_orphan_context(
            generation.clone(),
            contexts.into_iter().map(|context| context.0).collect(),
        );
        generation
    }

    fn start_orphan_observation(
        &self,
        client_id: ClientId,
        token: Option<String>,
    ) -> Vec<OutboundEvent> {
        let generation = self.sync_orphan_context();
        let roots = self
            .recent_projects
            .iter()
            .map(|project| project.path.clone())
            .collect::<Vec<_>>();
        let supervisor = Arc::clone(&self.daemon_supervisor);
        let proxy = self.proxy.clone();
        let failure_client = client_id.clone();
        if let Err(error) = self.blocking_tasks.try_spawn(move || {
            let result = if let Some(token) = token {
                supervisor
                    .reap_orphan(&generation, &token)
                    .and_then(|()| supervisor.observe_orphans(&generation, roots))
            } else {
                supervisor.observe_orphans(&generation, roots)
            };
            proxy.send(UserEvent::OrphanDaemonsObserved {
                client_id,
                generation,
                result,
            });
        }) {
            return vec![OutboundEvent::reply(
                failure_client,
                BackendEvent::OrphanDaemonResult {
                    message: format!("Could not refresh the project list: {error}"),
                },
            )];
        }
        Vec::new()
    }

    pub(crate) fn handle_orphan_daemons_observed(
        &self,
        client_id: ClientId,
        generation: String,
        result: Result<(), String>,
    ) -> Vec<OutboundEvent> {
        let current = self.sync_orphan_context();
        let message = if current != generation {
            "This observation is stale. Refresh and try again.".to_string()
        } else {
            result.err().unwrap_or_default()
        };
        vec![
            OutboundEvent::reply(client_id, BackendEvent::OrphanDaemonResult { message }),
            self.hub_state_broadcast(),
        ]
    }

    /// Issue #7728: the one project stop/start. Stop pauses the PM patrol and
    /// Issues assignment together; running sessions finish their work.
    /// Start resumes the PM only once assignment can start (fail closed).
    pub(crate) fn set_project_autonomy_events(
        &mut self,
        context: &ProjectContext,
        client_id: ClientId,
        running: bool,
        automatic: bool,
        force_stop: Option<gwt::scheduler::ProjectForceStop>,
    ) -> Vec<OutboundEvent> {
        let mut events = Vec::new();
        if !running {
            // At once, before anything that still waits its turn to start.
            events.extend(self.stop_from_home(context));
            // Before the PM is paused: the yes is only looked at while it works.
            self.give_up_the_start_with_the_first_order(context);
        }
        if let Some(force) = force_stop {
            if running {
                return events;
            }
            self.invalidate_scheduler_list(&context.project_root);
            events.extend(self.project_force_stop_worker(context, client_id, Some(force)));
            return events;
        }
        if running {
            // Nothing starts by halves: without an account the project stays
            // stopped, and the PM with it.
            if let Some(message) = self.scheduler_start_refusal(context) {
                events = self.scheduler_start_refused_events(context, &client_id, message);
                // The list on Home waits for this answer too.
                events.push(self.hub_state_broadcast());
                return events;
            }
        }
        events.extend(self.set_pm_paused_events(context, !running));
        if running {
            if automatic && self.start_turns_automatic_on(context) {
                events.extend(self.handle_frontend_event_for_project(
                    context,
                    client_id.clone(),
                    FrontendEvent::SetSchedulerAutonomousMode { enabled: true },
                ));
            }
            events.extend(self.handle_frontend_event_for_project(
                context,
                client_id,
                FrontendEvent::SetSchedulerEnabled { enabled: true },
            ));
        } else {
            self.invalidate_scheduler_list(&context.project_root);
            let publication = self.publish_project_scheduler_control(
                context,
                serde_json::json!({ "enabled": false, "project_drain": true }),
            );
            events.extend(self.scheduler_authorizing_control_result_events(
                context,
                &client_id,
                publication,
                "project-stop",
                |monitor| {
                    monitor
                        .begin_project_drain()
                        .ok_or_else(|| "authority epoch exhausted".to_string())?;
                    monitor.note_person_switch(
                        Some(false),
                        None,
                        &gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds(),
                    );
                    Ok(())
                },
            ));
        }
        events.push(self.hub_state_broadcast());
        events
    }

    /// Why work cannot start in this project yet. `None` once it has a launch
    /// list to start with.
    fn scheduler_start_refusal(&self, context: &ProjectContext) -> Option<String> {
        let root = context.project_root.as_path();
        let saved = gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(root));
        if saved.is_ok_and(|prefs| !prefs.launch_profile_pool().is_empty()) {
            return None;
        }
        let tab = self.tab(&context.tab_id);
        if tab.is_some_and(|tab| tab.kind != gwt::ProjectKind::Git) {
            return Some("Tasks need a Git project.".to_string());
        }
        if tab.is_some_and(|tab| tab.migration_pending) {
            let name = tab.map(|tab| tab.title.as_str()).unwrap_or_default();
            return Some(format!(
                "{name} did not start. Its folder must be laid out for gwt first. Open the project, choose Change the layout, and then press Start again."
            ));
        }
        match fill_again_when_out_of_time(|| fill_scheduler_launch_profiles(root)) {
            Ok(true) => None,
            Ok(false) => Some(NO_ACCOUNT_FOR_TASKS.to_string()),
            Err(error) if gwt_core::operation_deadline::is_deadline_expired(&error) => {
                tracing::warn!(project_root = %root.display(), %error, "the launch list was not saved in time");
                let name = tab.map(|tab| tab.title.as_str()).unwrap_or_default();
                Some(format!(
                    "{name} did not start. This computer was too busy to save its settings in time. Press Start again."
                ))
            }
            Err(error) => Some(format!("The project could not start: {error}")),
        }
    }

    /// Say why the project did not start, and put the switch back.
    fn scheduler_start_refused_events(
        &mut self,
        context: &ProjectContext,
        client_id: &str,
        message: String,
    ) -> Vec<OutboundEvent> {
        let project_root = context.project_root.as_path();
        let prefs =
            gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(project_root))
                .unwrap_or_else(|_| gwt::SchedulerPrefs::recovery_default());
        let mut monitor = gwt::SchedulerState::with_prefs(gwt::SchedulerConfig::default(), prefs);
        gwt::scheduler_worker::bind_scheduler_source_repository(&mut monitor, project_root);
        let mut status = monitor.status_view();
        self.apply_scheduler_launch_profile_status(&mut status, Some(project_root));
        self.fill_update_drain_blocking(&mut status, &monitor);
        self.remember_scheduler_status(Some(project_root), &status);
        let needs_account = message == NO_ACCOUNT_FOR_TASKS;
        vec![
            tell_client_or_project(
                context,
                client_id,
                BackendEvent::ProjectStartRefused {
                    needs_account,
                    message,
                },
            ),
            tell_client_or_project(
                context,
                client_id,
                BackendEvent::SchedulerStatus {
                    status: Box::new(status),
                },
            ),
        ]
    }

    /// Read again at the press, so a mode the user set meanwhile stays.
    fn start_turns_automatic_on(&self, context: &ProjectContext) -> bool {
        gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(
            &context.project_root,
        ))
        .is_ok_and(|prefs| {
            gwt::SchedulerState::with_prefs(gwt::SchedulerConfig::default(), prefs)
                .start_turns_automatic_on()
        })
    }

    /// A refresh after an intervening control reads the status only. It must
    /// never repeat the user-confirmed stop.
    fn project_force_stop_worker(
        &self,
        context: &ProjectContext,
        client_id: ClientId,
        force: Option<gwt::scheduler::ProjectForceStop>,
    ) -> Vec<OutboundEvent> {
        let Some(state) = self.project_state(context) else {
            return Vec::new();
        };
        let revision = ProjectForceStopRevision {
            control: state.scheduler_list_revision.get(),
            status: state.scheduler_status_revision.get(),
            full_status: state.scheduler_full_status_revision.get(),
        };
        let mut events = Vec::new();
        let root = context.project_root.clone();
        let proxy = self.proxy.for_project(context.clone());
        let worker_client = client_id.clone();
        if let Err(error) = self.blocking_tasks.try_spawn(move || {
            // Both the ownership checks and the resulting snapshot can
            // wait on other writers. Keep them off the GUI event loop.
            let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
                std::time::Instant::now() + SCHEDULER_COMMIT_BUDGET,
            );
            let mut error =
                force.and_then(|target| gwt::cli::force_stop_project_launch(&root, target).err());
            let status =
                match gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&root)) {
                    Ok(prefs) => {
                        let monitor = gwt::SchedulerState::with_prefs(Default::default(), prefs);
                        Some(Box::new(monitor.status_view()))
                    }
                    Err(cause) => {
                        error.get_or_insert_with(|| {
                            format!("Could not refresh project stop status: {cause}")
                        });
                        None
                    }
                };
            proxy.send(UserEvent::ProjectForceStopComplete {
                project_root: root,
                client_id: worker_client,
                revision,
                error,
                status,
            });
        }) {
            events.push(Self::project_force_stop_error(
                client_id,
                format!("Could not start the project stop worker: {error}"),
            ));
        }
        events
    }

    fn project_force_stop_error(client_id: ClientId, message: String) -> OutboundEvent {
        OutboundEvent::reply(
            client_id,
            BackendEvent::SchedulerToast {
                level: "error".into(),
                message,
                issue_number: None,
                host_notice: false,
                notification_transition: None,
                notification_transition_id: None,
            },
        )
    }

    pub(crate) fn project_force_stop_complete_events(
        &self,
        project_root: &Path,
        client_id: ClientId,
        revision: ProjectForceStopRevision,
        error: Option<String>,
        status: Option<Box<gwt::SchedulerStatusView>>,
    ) -> Vec<OutboundEvent> {
        let Some(context) = self.project_context_for_root(project_root) else {
            return Vec::new();
        };
        let mut events = Vec::new();
        if let Some(message) = error {
            events.push(Self::project_force_stop_error(client_id.clone(), message));
        }
        if let Some(mut status) = status {
            let Some(state) = self.project_state(&context) else {
                return events;
            };
            // A control invalidates the read. A newer full status supersedes
            // it, while a capacity observation supersedes only its own fields.
            if state.scheduler_list_revision.get() != revision.control {
                events.extend(self.project_force_stop_worker(&context, client_id, None));
                return events;
            }
            if state.scheduler_full_status_revision.get() != revision.full_status {
                let Some(current) = state.scheduler_status_cache.borrow().clone() else {
                    return events;
                };
                *status = current;
            } else {
                if state.scheduler_status_revision.get() != revision.status {
                    if let Some(current) = state.scheduler_status_cache.borrow().as_ref() {
                        status.agent_capacity.clone_from(&current.agent_capacity);
                        status.max_active_agents = current.max_active_agents;
                        status.max_active_agents_override = current.max_active_agents_override;
                    }
                }
                self.remember_scheduler_status(Some(project_root), &status);
            }
            events.push(OutboundEvent::project(
                context.project_key,
                BackendEvent::SchedulerStatus { status },
            ));
            events.push(self.hub_state_broadcast());
        }
        events
    }

    pub(super) fn project_autonomy_view(
        &self,
        context: &ProjectContext,
    ) -> Option<gwt::ProjectAutonomyView> {
        let state = self.project_state(context)?;
        let cached = state
            .scheduler_status_cache
            .borrow()
            .as_ref()
            .map(|status| {
                (
                    status.enabled,
                    status.active_count,
                    Some(tasks_in_line(state, status)),
                    status.automatic_start_notice,
                    status.drain.clone(),
                )
            });
        let (monitor_enabled, active_agents, queued, start_notice, drain) = match cached {
            Some(observed) => observed,
            None => {
                let prefs = gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(
                    &context.project_root,
                ))
                .ok()?;
                let enabled = prefs.enabled;
                let monitor =
                    gwt::SchedulerState::with_prefs(gwt::SchedulerConfig::default(), prefs);
                (
                    enabled,
                    monitor.active_issue_numbers().len(),
                    None,
                    monitor.start_turns_automatic_on(),
                    monitor.project_drain(),
                )
            }
        };
        let pm_paused = gwt::pm_registry::load_pm_prefs(
            &gwt::pm_registry::pm_prefs_path_for_repo_path(&context.project_root),
        )
        .ok()?
        .settings
        .paused;
        Some(gwt::ProjectAutonomyView {
            monitor_enabled,
            pm_paused,
            active_agents: u32::try_from(active_agents).unwrap_or(u32::MAX),
            queued_tasks: queued.map(|queued| u32::try_from(queued).unwrap_or(u32::MAX)),
            start_notice,
            drain,
        })
    }

    pub(crate) fn hub_state_view(&self) -> gwt::HubStateView {
        self.sync_orphan_context();
        gwt::HubStateView {
            orphan_daemons: self.daemon_supervisor.orphan_views(),
            app_version: crate::runtime_support::current_app_version().to_string(),
            device_name: gwt::process::current_hostname(),
            projects: self
                .listed_tabs()
                .filter_map(|tab| {
                    Some(gwt::HubProjectView {
                        execution: self
                            .project_context(&tab.id)
                            .map(|context| self.project_execution_status(&context, None)),
                        autonomy: self
                            .project_context(&tab.id)
                            .and_then(|context| self.project_autonomy_view(&context)),
                        owner_health: self
                            .project_state_for_tab(&tab.id)
                            .and_then(|state| state.project_owner_health.clone()),
                        id: tab.id.clone(),
                        project_key: self.project_key_for_tab(&tab.id)?.to_string(),
                        title: tab.title.clone(),
                        kind: tab.kind,
                        path: gwt::home_path::shown(&tab.project_root),
                    })
                })
                .collect(),
            recent_projects: self
                .recent_projects
                .iter()
                .filter(|project| !project.off_list)
                .map(|project| gwt::RecentProjectView {
                    path: gwt::home_path::shown(&project.path),
                    title: project.title.clone(),
                    kind: project.kind,
                    opened_at: project.opened_at.clone(),
                    folder_gone: self.recent_folder_is_gone(&project.path),
                    project_key: self
                        .recent_project_key(&project.path)
                        .map(ToString::to_string),
                })
                .collect(),
            github_limit: self
                .github_limit
                .borrow()
                .clone()
                .filter(|limit| limit.until > gwt_core::timestamp::UtcTimestamp::now()),
            github_sign_in: gwt_core::github_sign_in::problem(
                &gwt_core::github_budget::BudgetLedger::global(),
            ),
            // Read again on the next tick, which tells every page.
            github_app_stop: self.github_app_stop.borrow().stopped.clone(),
        }
    }

    pub(crate) fn project_state_view(&self, context: &ProjectContext) -> Option<gwt::AppStateView> {
        if !self.project_context_is_current(context) {
            return None;
        }
        let tab = self.tab(&context.tab_id)?;
        Some(gwt::AppStateView {
            app_version: crate::runtime_support::current_app_version().to_string(),
            tabs: vec![self.project_tab_view(tab, WorktreeFormProjection::Resolve)],
            active_tab_id: Some(context.tab_id.clone()),
            recent_projects: Vec::new(),
        })
    }

    pub(crate) fn hub_state_broadcast(&self) -> OutboundEvent {
        let hub = self.hub_state_view();
        self.github_sign_in.replace(hub.github_sign_in.clone());
        for project in &hub.projects {
            if let Some(state) = self.project_state_for_tab(&project.id) {
                state.last_hub_autonomy.replace(project.autonomy.clone());
            }
        }
        let mut event = OutboundEvent::reply("", BackendEvent::HubState { hub });
        event.target = DispatchTarget::Hub;
        event
    }

    #[cfg(test)]
    pub(crate) fn app_state_view(&self) -> gwt::AppStateView {
        gwt::AppStateView {
            app_version: crate::runtime_support::current_app_version().to_string(),
            tabs: self
                .tabs
                .iter()
                .map(|tab| self.project_tab_view(tab, WorktreeFormProjection::Resolve))
                .collect(),
            active_tab_id: self.active_tab_id.clone(),
            recent_projects: self
                .recent_projects
                .iter()
                .map(|project| gwt::RecentProjectView {
                    path: project.path.display().to_string(),
                    title: project.title.clone(),
                    kind: project.kind,
                    opened_at: None,
                    folder_gone: false,
                    project_key: None,
                })
                .collect(),
        }
    }

    fn project_tab_view(
        &self,
        tab: &ProjectTabRuntime,
        worktree_form_projection: WorktreeFormProjection,
    ) -> gwt::ProjectTabView {
        let workspace = self.workspace_view_for_tab_with(tab, worktree_form_projection);
        let running_agents = crate::runtime_support::collect_running_agents(&workspace.windows);
        gwt::ProjectTabView {
            id: tab.id.clone(),
            project_key: self.project_tab_incarnations[&tab.id]
                .project_key
                .to_string(),
            title: tab.title.clone(),
            project_root: tab.project_root.display().to_string(),
            place_names: gwt::home_path::names(),
            project_scope: self
                .project_log_scope_for_tab(&tab.id)
                .map(|scope| scope.as_str().to_string())
                .or_else(|| {
                    self.project_tab_incarnations
                        .get(&tab.id)
                        .map(|entry| entry.project_key.as_str().to_string())
                })
                .unwrap_or_default(),
            kind: tab.kind,
            workspace,
            running_agent_count: running_agents.len() as u32,
            running_agents,
            execution: self
                .project_context(&tab.id)
                .map(|context| self.project_execution_status(&context, None)),
        }
    }

    fn workspace_view_for_tab(&self, tab: &ProjectTabRuntime) -> gwt::WorkspaceView {
        self.workspace_view_for_tab_with(tab, WorktreeFormProjection::Resolve)
    }

    fn workspace_view_for_tab_with(
        &self,
        tab: &ProjectTabRuntime,
        worktree_form_projection: WorktreeFormProjection,
    ) -> gwt::WorkspaceView {
        let mut status_for = self.tab_window_status_reader(&tab.id);
        gwt::WorkspaceView {
            windows: tab
                .workspace
                .persisted()
                .windows
                .iter()
                .cloned()
                .map(|mut window| {
                    gwt::project_runtime::agent_dispatch::qualify_window_projection(
                        &mut window,
                        &tab.id,
                    );
                    // SPEC-3431 FR-020: mark the resident PM window so the
                    // frontend can give it distinct chrome and target it from
                    // the PM launcher.
                    window.is_pm = self.window_is_pm(&tab.project_root, &window.id, &window);
                    // SPEC-3885 T-020: the live PTY runtime owns the agent's
                    // start time, so the Issue row's elapsed time survives a
                    // frontend reload. A window with no runtime reports none.
                    window.runtime_started_at_ms = self
                        .runtimes
                        .get(&window.id)
                        .map(|runtime| runtime.started_at_ms);
                    window.pm_activity = window.is_pm.then(|| {
                        gwt::pm_registry::load_pm_prefs(
                            &gwt::pm_registry::pm_prefs_path_for_repo_path(&tab.project_root),
                        )
                        .ok()
                        .and_then(|prefs| {
                            gwt::pm_activity::for_window(
                                &prefs,
                                window.session_id.as_deref(),
                                window.runtime_started_at_ms,
                                gwt::pm_activity::pm_wake_stalled(&tab.project_root),
                            )
                        })
                        .unwrap_or(gwt::pm_activity::PmActivity::Starting)
                    });
                    if worktree_form_projection == WorktreeFormProjection::Resolve {
                        window.worktree_form = self
                            .active_agent_sessions
                            .get(&window.id)
                            .map(|session| {
                                if self.session_uses_ephemeral_worktree(session) {
                                    gwt::WindowWorktreeForm::Ephemeral
                                } else {
                                    gwt::WindowWorktreeForm::BranchBacked
                                }
                            })
                            .unwrap_or(gwt::WindowWorktreeForm::Unknown);
                    }
                    if let Some(status) = status_for(&window.id) {
                        window.status = status;
                    }
                    window
                })
                .collect(),
            work_items: Vec::new(),
            launches: self.window_launch_views(tab),
            not_resumed: self.not_resumed_views(tab),
        }
    }

    /// Agents of this tab that did not come back. A window that runs again, or
    /// that a new start already claimed, has left this list.
    fn not_resumed_views(
        &self,
        tab: &ProjectTabRuntime,
    ) -> Vec<gwt::session_history::SessionNotResumedView> {
        if self.not_resumed.is_empty() {
            return Vec::new();
        }
        tab.workspace
            .persisted()
            .windows
            .iter()
            .filter(|window| {
                !self
                    .runtimes
                    .contains_key(&combined_window_id(&tab.id, &window.id))
            })
            .filter_map(|window| self.not_resumed.get(window.session_id.as_deref()?).cloned())
            .collect()
    }

    /// Launches of this tab that have no running agent, with the reason when
    /// one failed. A window whose agent runs has left this list.
    fn window_launch_views(
        &self,
        tab: &ProjectTabRuntime,
    ) -> Vec<gwt::launch_stage::WindowLaunchView> {
        tab.workspace
            .persisted()
            .windows
            .iter()
            .filter_map(|window| {
                let id = combined_window_id(&tab.id, &window.id);
                if self.runtimes.contains_key(&id) {
                    return None;
                }
                let mut launch = self.window_launches.get(&id)?.clone();
                let going_on = self
                    .pending_launch_completions
                    .get(&id)
                    .is_some_and(|pending| pending.launch_in_flight);
                if !going_on {
                    launch.failure = Some(self.launch_error_terminal_details.get(&id)?.clone());
                }
                Some(launch)
            })
            .collect()
    }

    pub(crate) fn workspace_state_broadcast(&self, context: &ProjectContext) -> OutboundEvent {
        OutboundEvent::project(
            context.project_key.clone(),
            BackendEvent::WorkspaceState {
                workspace: self
                    .project_state_view(context)
                    .expect("workspace producer owns a current project"),
            },
        )
    }

    #[cfg(test)]
    pub(crate) fn push_workspace_and_active_work_projection_broadcasts(
        &self,
        events: &mut Vec<OutboundEvent>,
    ) {
        events.push(self.workspace_state_broadcast(&self.test_context()));
        if let Some(event) =
            self.active_work_projection_broadcast_for_tab(&self.test_context().tab_id)
        {
            events.push(event);
        }
    }

    /// Resolve a whole tab against one snapshot of its stored rows. Legacy
    /// duplicate IDs use the first row, just like WindowRegistry::window.
    fn tab_window_status_reader<'a>(
        &'a self,
        tab_id: &'a str,
    ) -> impl FnMut(&str) -> Option<WindowProcessStatus> + 'a {
        let tab = self.tab(tab_id);
        let mut rows = None;
        move |id| {
            self.window_status_with_row(id, |address| {
                if address.tab_id != tab_id {
                    return self.addressed_window(address);
                }
                // Shell-only aggregates and live runtimes never need stored rows.
                let windows = &tab?.workspace.persisted().windows;
                rows.get_or_insert_with(|| {
                    let mut rows = HashMap::with_capacity(windows.len());
                    for window in windows {
                        rows.entry(window.id.as_str()).or_insert(window);
                    }
                    rows
                })
                .get(address.raw_id.as_str())
                .copied()
            })
        }
    }

    fn addressed_window(&self, address: &WindowAddress) -> Option<&gwt::PersistedWindowState> {
        self.tab(&address.tab_id)?.workspace.window(&address.raw_id)
    }

    pub(crate) fn window_status(&self, window_id: &str) -> Option<WindowProcessStatus> {
        self.window_status_with_row(window_id, |address| self.addressed_window(address))
    }

    /// Whether the process behind the window still runs. `Interrupted` is also
    /// what a live agent shows after its turn was cut short, so there the
    /// confirmed exit decides, or, for a restored window, that nothing reports.
    pub(crate) fn window_is_live(&self, window_id: &str) -> bool {
        self.window_status(window_id)
            .is_some_and(|status| match status {
                WindowProcessStatus::Stopped | WindowProcessStatus::Error => false,
                WindowProcessStatus::Interrupted => match self.runtimes.get(window_id) {
                    Some(runtime) => !runtime.exit_confirmed,
                    None => self.window_hook_states.contains_key(window_id),
                },
                _ => true,
            })
    }

    fn window_status_with_row<'a>(
        &self,
        window_id: &str,
        row: impl FnOnce(&WindowAddress) -> Option<&'a gwt::PersistedWindowState>,
    ) -> Option<WindowProcessStatus> {
        if let Some(runtime) = self.runtimes.get(window_id) {
            return Some(runtime.status);
        }
        let window = row(self.window_lookup.get(window_id)?)?;
        let base = self.base_status_for_row(window_id, window);
        Some(
            if self.window_approval_waiting.contains_key(window_id)
                && gwt::window_state::uses_agent_hook_state(window.preset)
                && !matches!(
                    base,
                    WindowProcessStatus::Stopped
                        | WindowProcessStatus::Error
                        | WindowProcessStatus::Interrupted
                )
            {
                WindowProcessStatus::Waiting
            } else {
                base
            },
        )
    }

    fn base_window_status(&self, window_id: &str) -> Option<WindowProcessStatus> {
        let row = self.addressed_window(self.window_lookup.get(window_id)?)?;
        Some(self.base_status_for_row(window_id, row))
    }

    fn base_status_for_row(
        &self,
        window_id: &str,
        row: &gwt::PersistedWindowState,
    ) -> WindowProcessStatus {
        let preset = row.preset;
        let pty_state = self
            .window_pty_statuses
            .get(window_id)
            .copied()
            .unwrap_or(row.status);
        let hook_state = self.window_hook_states.get(window_id).copied();
        let composed = gwt::window_state::compose_window_state_with_active_session(
            pty_state,
            preset,
            hook_state,
            self.active_agent_sessions.contains_key(window_id),
        );
        // Issue #3616: applied on the shared base so every reader of a window's
        // status agrees with the state `recompute_window_state` persisted.
        let composed = gwt::window_state::apply_provider_quota_block(
            composed,
            self.provider_quota_holds.contains_key(window_id),
        );
        // Issue #4584: the same shared base, for the same reason.
        gwt::window_state::apply_provider_api_error_block(
            composed,
            self.provider_api_error_holds.contains_key(window_id),
        )
    }

    fn persistable_workspace_state(&self, tab: &ProjectTabRuntime) -> gwt::PersistedWindowRegistry {
        let mut state = tab.workspace.persistable_state();
        for window in &mut state.windows {
            let window_id = combined_window_id(&tab.id, &window.id);
            if self.window_approval_waiting.contains_key(&window_id) {
                if let Some(base) = self.base_window_status(&window_id) {
                    window.status = base;
                }
            }
        }
        state
    }

    fn persistable_owner_layout_state(
        &self,
        tab: &ProjectTabRuntime,
    ) -> gwt::PersistedWindowRegistry {
        let mut layout = self.persistable_workspace_state(tab);
        let Some(prefix) = self
            .project_key_for_tab(&tab.id)
            .map(|key| format!("{key}::"))
        else {
            return layout;
        };
        for window in &mut layout.windows {
            let alias = combined_window_id(&tab.id, &window.id);
            let owner_id = self
                .runtimes
                .get(&alias)
                .map(|runtime| runtime.owner_pane_id.as_str())
                .or_else(|| {
                    self.pending_launch_completions
                        .get(&alias)
                        .map(|pending| pending.owner_pane_id.as_str())
                });
            if let Some(raw) = owner_id.and_then(|id| id.strip_prefix(&prefix)) {
                window.id = raw.to_string();
            }
        }
        layout
    }

    pub(crate) fn register_window(&mut self, tab_id: &str, raw_id: &str) {
        self.invalidate_workspace_projection_patch(tab_id);
        let window_id = combined_window_id(tab_id, raw_id);
        self.invalidate_launch_delivery_ack(&window_id);
        self.initial_launch_workers.remove(&window_id);
        self.pending_launch_completions.remove(&window_id);
        self.window_lookup.insert(
            window_id.clone(),
            WindowAddress {
                tab_id: tab_id.to_string(),
                raw_id: raw_id.to_string(),
            },
        );
        self.window_lifecycle_generations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(window_id, next_window_runtime_incarnation());
    }

    pub(crate) fn set_window_status(
        &mut self,
        tab_id: &str,
        raw_id: &str,
        status: WindowProcessStatus,
    ) {
        if let Some(tab) = self.tab_mut(tab_id) {
            let _ = tab.workspace.set_status(raw_id, status);
            if let Some(window) = tab.workspace.window(raw_id) {
                let window_id = combined_window_id(tab_id, raw_id);
                if window.preset.requires_process() {
                    self.window_pty_statuses.insert(window_id, status);
                } else {
                    self.window_pty_statuses.remove(&window_id);
                }
            }
        }
    }

    pub(crate) fn tab(&self, tab_id: &str) -> Option<&ProjectTabRuntime> {
        self.tabs.iter().find(|tab| tab.id == tab_id)
    }

    #[cfg(test)]
    pub(crate) fn active_project_root(&self) -> Option<&Path> {
        let active_tab_id = self.active_tab_id.as_ref()?;
        self.tab(active_tab_id)
            .map(|tab| tab.project_root.as_path())
    }

    /// Hand this project's bootstrap worktree listing to its index probe once.
    pub(crate) fn take_startup_worktree_inventory(
        &mut self,
        context: &ProjectContext,
    ) -> Option<std::sync::Arc<Vec<gwt::worktree_inventory::WorktreeEntry>>> {
        self.startup_worktree_inventories
            .remove(&context.project_root)
    }

    pub(crate) fn tab_mut(&mut self, tab_id: &str) -> Option<&mut ProjectTabRuntime> {
        self.tabs.iter_mut().find(|tab| tab.id == tab_id)
    }

    #[cfg(test)]
    pub(crate) fn set_active_tab(&mut self, tab_id: String) -> bool {
        self.active_tab_id = Some(tab_id);
        false
    }

    pub(crate) fn rebuild_window_lookup(&mut self) {
        self.window_lookup.clear();
        let pairs = self
            .tabs
            .iter()
            .flat_map(|tab| {
                tab.workspace
                    .persisted()
                    .windows
                    .iter()
                    .map(|window| (tab.id.clone(), window.id.clone()))
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        for (tab_id, raw_id) in pairs {
            self.register_window(&tab_id, &raw_id);
        }
    }

    fn window_preset(&self, window_id: &str) -> Option<WindowPreset> {
        Some(
            self.addressed_window(self.window_lookup.get(window_id)?)?
                .preset,
        )
    }

    pub(crate) fn seed_window_pty_statuses(&mut self) {
        self.window_pty_statuses.clear();
        self.window_output_bytes.clear();
        self.pending_runtime_outputs.clear();
        for tab in &self.tabs {
            for window in &tab.workspace.persisted().windows {
                if window.preset.requires_process() {
                    self.window_pty_statuses
                        .insert(combined_window_id(&tab.id, &window.id), window.status);
                }
            }
        }
        self.window_hook_states.clear();
        self.window_approval_waiting.clear();
        self.recoverable_agent_error_windows.clear();
        self.provider_quota_holds.clear();
        self.released_provider_quota_notices.clear();
    }

    fn active_window_for_runtime_event(&self, event: &gwt::RuntimeHookEvent) -> Option<String> {
        let window_for_session_id = |session_id: &str| {
            self.active_agent_sessions
                .iter()
                .find(|(_, session)| session.session_id == session_id)
                .map(|(window_id, _)| window_id.clone())
        };
        // SessionStart is the readiness receipt that can finalize or abort a
        // Prepared execution. Its Host-issued gwt identity is authoritative;
        // provider conversation ids remain a compatibility fallback only for
        // non-readiness runtime events.
        if event.source_event.as_deref() == Some("SessionStart") {
            return event
                .gwt_session_id
                .as_deref()
                .and_then(window_for_session_id);
        }
        [
            event.gwt_session_id.as_deref(),
            event.agent_session_id.as_deref(),
        ]
        .into_iter()
        .flatten()
        .find_map(window_for_session_id)
    }

    /// Whether `event` is one more tool of an agent that is shown as running
    /// already, or a hook that says nothing about a status: the owner of the
    /// project tells a changed one by itself. An agent at work sends two of
    /// these for every tool it uses.
    pub(crate) fn already_shown_as_running(&self, event: &UserEvent) -> bool {
        use gwt::project_runtime::events::OwnerEvent;
        let hook = match event {
            UserEvent::ProjectCompletion { event, .. } => {
                return self.already_shown_as_running(event)
            }
            UserEvent::ProjectOwnerEvent {
                event: OwnerEvent::Hook { event },
                ..
            }
            | UserEvent::DaemonRuntimeHook(event)
            | UserEvent::RuntimeHook(event) => event,
            _ => return false,
        };
        let running = WindowProcessStatus::Running;
        let of_a_tool = matches!(
            hook.source_event.as_deref(),
            Some("PreToolUse" | "PostToolUse")
        );
        of_a_tool
            && match gwt::window_state::runtime_hook_window_state(hook) {
                None => true,
                Some(state) if state != running => false,
                Some(_) => self
                    .active_window_for_runtime_event(hook)
                    .is_some_and(|id| {
                        self.window_hook_states.get(&id) == Some(&running)
                            && self.runtimes.get(&id).map(|runtime| runtime.status) == Some(running)
                    }),
            }
    }

    fn recompute_window_state(&mut self, window_id: &str) -> Option<WindowProcessStatus> {
        let preset = self.window_preset(window_id)?;
        let pty_state = if preset.requires_process() {
            self.window_pty_statuses.get(window_id).copied()?
        } else {
            let address = self.window_lookup.get(window_id)?;
            let tab = self.tab(&address.tab_id)?;
            tab.workspace.window(&address.raw_id)?.status
        };
        let hook_state = self.window_hook_states.get(window_id).copied();
        let composed = gwt::window_state::compose_window_state_with_approval_wait(
            pty_state,
            preset,
            hook_state,
            self.active_agent_sessions.contains_key(window_id),
            self.window_approval_waiting.contains_key(window_id),
        );
        let composed = gwt::window_state::apply_provider_quota_block(
            composed,
            self.provider_quota_holds.contains_key(window_id),
        );
        let composed = gwt::window_state::apply_provider_api_error_block(
            composed,
            self.provider_api_error_holds.contains_key(window_id),
        );
        let address = self.window_lookup.get(window_id)?.clone();
        if let Some(tab) = self.tab_mut(&address.tab_id) {
            let _ = tab.workspace.set_status(&address.raw_id, composed);
        }
        self.observe_pm_agent_idle_transition(window_id, composed);
        self.observe_notification_transition_at(window_id, composed, Instant::now());
        Some(composed)
    }

    fn remove_window_state_tracking(&mut self, window_id: &str) {
        self.forget_pm_agent_idle_window(window_id);
        self.invalidate_launch_delivery_ack(window_id);
        self.pending_launch_completions.remove(window_id);
        self.window_pty_statuses.remove(window_id);
        self.notices.forget_window(window_id);
        self.window_output_bytes.remove(window_id);
        self.pending_runtime_outputs.remove(window_id);
        self.remote_terminal_previews.remove(window_id);
        self.window_last_output_at.remove(window_id);
        self.window_hook_states.remove(window_id);
        self.clear_runtime_approval_latch_without_status(window_id, true);
        self.recoverable_agent_error_windows.remove(window_id);
        self.provider_quota_holds.remove(window_id);
        self.provider_quota_candidates.remove(window_id);
        self.provider_api_error_holds.remove(window_id);
        self.released_provider_quota_notices.remove(window_id);
        self.board_all_view_windows.remove(window_id);
    }

    /// Snapshot only projects whose durable Monitor prefs may be updated by
    /// the usage worker. Plain and migration-pending tabs remain untouched.
    pub(crate) fn provider_usage_project_roots(&self) -> Vec<PathBuf> {
        self.tabs
            .iter()
            .filter(|tab| tab.kind == gwt::ProjectKind::Git && !tab.migration_pending)
            .map(|tab| tab.project_root.clone())
            .collect()
    }

    /// Issue #3616: record the newest account-level usage snapshot and act on
    /// any candidate it now corroborates.
    ///
    /// The snapshot is corroboration only. `limit_reached` is read from local
    /// rollout files (Codex) or an opt-in account endpoint (Claude), so it can
    /// be absent exactly when a block is real; the screen notice remains the
    /// trigger.
    pub(crate) fn handle_provider_usage_snapshot(
        &mut self,
        accounts: Vec<gwt_core::usage::ProviderUsage>,
        _now: gwt_core::timestamp::UtcTimestamp,
    ) -> Vec<OutboundEvent> {
        // Collection remains host-wide. The immutable reading is applied by
        // each physical owner, which alone releases or corroborates its panes.
        self.relay_provider_usage_to_owners(&accounts);
        self.provider_usage_accounts = accounts;
        Vec::new()
    }

    #[cfg(test)]
    pub(crate) fn set_provider_usage_accounts(
        &mut self,
        accounts: Vec<gwt_core::usage::ProviderUsage>,
    ) {
        self.relay_provider_usage_to_owners(&accounts);
        self.provider_usage_accounts = accounts;
    }

    fn tracked_window_exists(&self, window_id: &str) -> bool {
        let Some(address) = self.window_lookup.get(window_id) else {
            return false;
        };
        self.tab(&address.tab_id)
            .and_then(|tab| tab.workspace.window(&address.raw_id))
            .is_some()
    }

    const EXACT_SESSION_RESTORE_UNAVAILABLE_DETAIL: &str =
        "Exact session restore is unavailable: no exact provider session id \
         is recorded for this agent window. It stays paused instead of \
         resuming a different conversation; launch a new agent session when \
         you want to continue.";

    pub(crate) fn seed_restored_window_details(&mut self) {
        self.window_details.clear();
        // SPEC-1921 Phase 65 (T337): classify restored Agent-family
        // placeholders before seeding details. An exact auto-resume candidate
        // resumes as soon as the frontend surfaces are ready, so labeling it with
        // the generic paused message would flash a wrong state; an agent
        // placeholder without an exact provider session id stays stopped and
        // must explain why instead of implying a plain paused terminal.
        let mut seeded = Vec::new();
        for tab in &self.tabs {
            for window in &tab.workspace.persisted().windows {
                if !(window.preset.requires_process()
                    && window.status == WindowProcessStatus::Stopped)
                {
                    continue;
                }
                let combined = combined_window_id(&tab.id, &window.id);
                if crate::runtime_support::window_is_agent_pane(window) {
                    let detail = match self.restored_window_session(window) {
                        Some(_) if window.released => gwt::idle_seats::RELEASED_DETAIL,
                        Some(session) if session.interrupted_repeatedly() => {
                            gwt::project_runtime::installation::INTERRUPTED_REPEATEDLY_DETAIL
                        }
                        Some(_) => continue,
                        None => Self::EXACT_SESSION_RESTORE_UNAVAILABLE_DETAIL,
                    };
                    seeded.push((combined, detail.to_string()));
                } else {
                    seeded.push((
                        combined,
                        "Restored window is paused. Launch a new terminal when you want to start it."
                            .to_string(),
                    ));
                }
            }
        }
        self.window_details.extend(seeded);
    }

    /// The persisted session behind a restored, stopped Agent-family
    /// placeholder when it supports exact resume (real provider session id
    /// and an existing worktree) — the same gate the startup auto-resume queue
    /// applies to placeholder-backed sessions (SPEC-1921 Phase 65).
    fn restored_window_session(
        &self,
        window: &gwt::PersistedWindowState,
    ) -> Option<gwt_agent::Session> {
        let session_id = window.session_id.as_deref()?;
        let path = self.sessions_dir.join(format!("{session_id}.toml"));
        gwt_agent::Session::load(&path).ok().filter(|session| {
            session.exact_resume_session_id().is_some() && session.worktree_path.exists()
        })
    }

    /// Capture the current session + workspace state and hand it off to the
    /// persist dispatcher. The dispatcher writes the snapshot atomically on a
    /// worker thread, so this call returns without blocking on disk I/O.
    /// Bursts of `persist()` calls collapse to a single disk write because the
    /// dispatcher keeps only the latest snapshot.
    ///
    /// Issue #2694 Phase B: prior to this change the call wrote
    /// `session-state.json` and every active workspace file synchronously on
    /// the tao event-loop thread, which Windows Defender / EDR scans amplified
    /// into multi-hundred-millisecond freezes during routine UI interactions.
    pub(crate) fn persist(&self) -> std::io::Result<()> {
        let snapshot = persist_dispatcher::PersistSnapshot {
            session_path: self.session_state_path.clone(),
            session: gwt::PersistedSessionState {
                tabs: self
                    .tabs
                    .iter()
                    .map(|tab| gwt::PersistedSessionTabState {
                        id: tab.id.clone(),
                        title: tab.title.clone(),
                        project_root: tab.project_root.clone(),
                        kind: tab.kind,
                        migration_pending: tab.migration_pending,
                    })
                    .collect(),
                // Issue #4535 AC-4: read-only legacy field — never written
                // back, so the key leaves `session-state.json` on first save.
                legacy_active_tab_id: None,
                recent_projects: self.recent_projects.clone(),
            },
            workspaces: self
                .tabs
                .iter()
                .map(|tab| persist_dispatcher::ProjectLayoutSnapshot {
                    project_root: tab.project_root.clone(),
                    layout: self.persistable_owner_layout_state(tab),
                })
                .collect(),
        };
        self.persist_dispatcher.enqueue(snapshot);
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct WorkBranchScanTarget {
    branch: String,
    worktree_paths: Vec<PathBuf>,
    has_merged_pr: bool,
}

#[derive(Default)]
pub(crate) struct WorkMergeScanQueue {
    workers: Arc<crate::work_events_ingest::WorkEventsIngestQueue>,
    pr_requests: std::sync::Mutex<HashMap<gwt_core::repo_hash::ProjectKey, ProjectContext>>,
}

impl WorkMergeScanQueue {
    fn request(
        &self,
        context: ProjectContext,
        pr_titles: bool,
    ) -> Option<crate::work_events_ingest::WorkEventsIngestWorker> {
        if pr_titles {
            self.pr_requests
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(context.project_key.clone(), context.clone());
        }
        self.workers.request(context)
    }

    fn take_pr_request(&self, context: &ProjectContext) -> bool {
        let mut pending = self
            .pr_requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if pending.get(&context.project_key) != Some(context) {
            return false;
        }
        pending.remove(&context.project_key);
        true
    }
}

#[derive(Default)]
pub(crate) struct WorkMergeScanCache {
    readiness: gwt_git::branch::CleanupReadinessCache,
    inputs: work_scans::WorkScanInputs,
    status: work_scans::WorktreeStatusCache,
    last_inputs: Option<(Vec<WorkBranchScanTarget>, u64, ProjectContext)>,
    snapshot: Option<WorkMergeScanSnapshot>,
    measured: bool,
}

struct WorkMergeScanSnapshot {
    merged: HashMap<String, gwt_core::timestamp::UtcTimestamp>,
    cleanup: HashMap<String, String>,
    dirty: HashSet<String>,
    refs: Option<HashSet<String>>,
}

impl WorkMergeScanSnapshot {
    fn from_event(event: &UserEvent) -> Self {
        let UserEvent::WorkMergeStatus {
            merged_branches,
            cleanup_ready_branches,
            dirty_branches,
            known_branch_refs,
            ..
        } = event
        else {
            unreachable!("merge worker produces only merge status");
        };
        Self {
            merged: merged_branches.clone(),
            cleanup: cleanup_ready_branches.clone(),
            dirty: dirty_branches.clone(),
            refs: known_branch_refs.clone(),
        }
    }

    fn event(&self, project_root: PathBuf, live_process_branches: HashSet<String>) -> UserEvent {
        UserEvent::WorkMergeStatus {
            project_root,
            merged_branches: self.merged.clone(),
            cleanup_ready_branches: self.cleanup.clone(),
            dirty_branches: self.dirty.clone(),
            live_process_branches,
            known_branch_refs: self.refs.clone(),
        }
    }
}

fn work_branch_scan_targets(
    projection: &gwt_core::workspace_projection::WorkItemsProjection,
) -> Vec<WorkBranchScanTarget> {
    let mut by_branch: HashMap<String, WorkBranchScanTarget> = HashMap::new();
    for item in &projection.work_items {
        for container in &item.execution_containers {
            let Some(branch) = container
                .branch
                .as_deref()
                .map(crate::runtime_support::normalize_branch_name)
                .filter(|branch| !branch.is_empty())
            else {
                continue;
            };
            // Issue #3447: closing Work does not remove its materialization.
            // Keep scanning existing issue worktrees without reopening Work.
            if item.is_terminal()
                && (!branch.starts_with("work/issue-")
                    || !container
                        .worktree_path
                        .as_ref()
                        .is_some_and(|path| path.is_dir()))
            {
                continue;
            }
            let target = by_branch
                .entry(branch.clone())
                .or_insert_with(|| WorkBranchScanTarget {
                    branch,
                    worktree_paths: Vec::new(),
                    has_merged_pr: false,
                });
            target.has_merged_pr |= container
                .pr_state
                .as_deref()
                .is_some_and(|state| state.eq_ignore_ascii_case("merged"));
            if let Some(path) = &container.worktree_path {
                if !target
                    .worktree_paths
                    .iter()
                    .any(|existing| existing == path)
                {
                    target.worktree_paths.push(path.clone());
                }
            }
        }
    }
    let mut targets: Vec<WorkBranchScanTarget> = by_branch.into_values().collect();
    targets.sort_by(|left, right| left.branch.cmp(&right.branch));
    targets
}

fn append_workspace_projection_scan_target(
    project_root: &Path,
    targets: &mut Vec<WorkBranchScanTarget>,
) {
    let Ok(Some(projection)) =
        gwt_core::workspace_projection::load_workspace_projection(project_root)
    else {
        return;
    };
    let Some(details) = projection.git_details else {
        return;
    };
    let Some(branch) = details
        .branch
        .as_deref()
        .map(crate::runtime_support::normalize_branch_name)
        .filter(|branch| !branch.is_empty())
    else {
        return;
    };
    let target = if let Some(target) = targets.iter_mut().find(|target| target.branch == branch) {
        target
    } else {
        targets.push(WorkBranchScanTarget {
            branch: branch.clone(),
            worktree_paths: Vec::new(),
            has_merged_pr: false,
        });
        targets.last_mut().expect("just pushed scan target")
    };
    target.has_merged_pr |= details
        .pr_state
        .as_deref()
        .is_some_and(|state| state.eq_ignore_ascii_case("merged"));
    if let Some(path) = details.worktree_path {
        if !target
            .worktree_paths
            .iter()
            .any(|existing| existing == &path)
        {
            target.worktree_paths.push(path);
        }
    }
    targets.sort_by(|left, right| left.branch.cmp(&right.branch));
}

fn work_merge_scan_needs_dirty_check(
    readiness: Option<&gwt_git::branch::CleanupReadinessTarget>,
    has_merged_pr: bool,
) -> bool {
    readiness.is_some() || has_merged_pr
}

#[cfg(test)]
fn work_branch_has_dirty_worktree(target: &WorkBranchScanTarget) -> bool {
    work_branch_dirty_state(target, worktree_is_dirty).unwrap_or(true)
}

fn work_branch_dirty_state(
    target: &WorkBranchScanTarget,
    mut is_dirty: impl FnMut(&Path) -> gwt_core::Result<bool>,
) -> gwt_core::Result<bool> {
    for path in &target.worktree_paths {
        // A projected worktree may belong to another host or be removed.
        // Its absence is a stable input and must keep cleanup conservative.
        if matches!(path.try_exists(), Ok(false)) {
            return Ok(true);
        }
        if is_dirty(path)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn worktree_is_dirty(path: &Path) -> gwt_core::Result<bool> {
    // This scan only reads status. Refreshing/writing the index would
    // invalidate its own inputs (including creation of an empty index).
    let output = gwt_core::process::run_git_logged(
        &[
            "--no-optional-locks",
            "status",
            "--porcelain=v1",
            "--untracked-files=all",
        ],
        Some(path),
    )
    .map_err(|error| gwt_core::GwtError::Git(format!("status: {error}")))?;
    if !output.status.success() {
        return Err(gwt_core::GwtError::Git(format!(
            "status: {}",
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    Ok(
        gwt_git::diff::parse_porcelain_status(&String::from_utf8_lossy(&output.stdout))
            .iter()
            .any(|entry| !work_branch_status_entry_is_gwt_write(path, entry)),
    )
}

/// Issue #4009: gwt rewrites the merged hook configs on every materialization
/// and appends to `.gwt/` on every Work event, so counting those entries as
/// user work marked nearly every worktree dirty and starved `CLEAN UP READY`.
/// Only the hook configs that still hold *no* user content are discounted, so
/// a hand-edited one keeps its worktree.
/// Issue #3447: also discount the canonical agent work log, not arbitrary
/// files in `tasks/`, which may contain production code.
fn work_branch_status_entry_is_gwt_write(
    worktree: &Path,
    entry: &gwt_git::diff::FileEntry,
) -> bool {
    let Some(relative) = entry.path.to_str() else {
        return false;
    };
    relative == "tasks/todo.md"
        || gwt_git::worktree::status_entry_is_gwt_runtime_write(relative)
        || crate::runtime_support::intake_hook_config_is_disposable(worktree, relative)
}

fn work_branches_with_live_processes(targets: &[WorkBranchScanTarget]) -> HashSet<String> {
    let mut worktrees = Vec::new();
    for target in targets {
        for path in &target.worktree_paths {
            let Ok(path) = dunce::canonicalize(path) else {
                continue;
            };
            if !worktrees
                .iter()
                .any(|(branch, existing)| branch == &target.branch && existing == &path)
            {
                worktrees.push((target.branch.clone(), path));
            }
        }
    }
    if worktrees.is_empty() {
        return HashSet::new();
    }

    let Ok(mut system) = System::new() else {
        // An unavailable census cannot authorize collection of any worktree.
        return worktrees.into_iter().map(|(branch, _)| branch).collect();
    };
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().with_cwd(UpdateKind::Always),
    );

    let mut live_branches = HashSet::new();
    for process in system.processes().values() {
        let Some(cwd) = process.cwd() else {
            continue;
        };
        let Ok(cwd) = dunce::canonicalize(cwd) else {
            continue;
        };
        for (branch, worktree) in &worktrees {
            if cwd == *worktree || cwd.starts_with(worktree) {
                live_branches.insert(branch.clone());
            }
        }
    }
    live_branches
}

#[cfg(test)]
pub(crate) mod tests;

impl AppRuntime {
    pub(crate) fn handle_project_owner_health(
        &mut self,
        context: &ProjectContext,
        connection_id: u64,
        identity: Option<gwt::daemon_subscriber::ProjectOwnerIdentity>,
        health: gwt::protocol::ProjectOwnerHealthView,
    ) -> Vec<OutboundEvent> {
        if !self.project_context_is_current(context)
            || health.project_key != context.project_key.as_str()
        {
            return Vec::new();
        }
        let Some(state) = self.project_state_mut(context) else {
            return Vec::new();
        };
        if connection_id < state.project_owner_connection_id
            || (health.state == gwt::protocol::ProjectOwnerHealthState::Healthy
                && identity.is_none())
        {
            return Vec::new();
        }
        let changed = state.project_owner_health.as_ref() != Some(&health)
            || state.project_owner_connection_id != connection_id
            || state.project_owner_identity != identity;
        let input_connection_changed = state.project_owner_connection_id != connection_id
            || state.project_owner_identity != identity
            || health.state != gwt::protocol::ProjectOwnerHealthState::Healthy;
        if changed {
            state.project_owner_execution_status = None;
        }
        state.project_owner_connection_id = connection_id;
        state.project_owner_identity =
            if health.state == gwt::protocol::ProjectOwnerHealthState::Healthy {
                identity
            } else {
                None
            };
        state.project_owner_health = Some(health.clone());
        if !changed {
            return Vec::new();
        }
        tracing::debug!(
            target: "gwt.terminal.delivery",
            stage = "owner_connection",
            process_id = std::process::id(),
            project_key = context.project_key.as_str(),
            connection_id,
            state = ?health.state,
            "project owner connection changed"
        );
        let mut events = vec![
            OutboundEvent::project(
                context.project_key.clone(),
                BackendEvent::ProjectOwnerHealth {
                    health: health.clone(),
                },
            ),
            self.hub_state_broadcast(),
        ];
        if input_connection_changed {
            let ids = self
                .runtimes
                .keys()
                .filter(|id| self.project_key_for_window(id) == Some(&context.project_key))
                .cloned()
                .collect::<Vec<_>>();
            for id in ids {
                events.extend(self.discard_pending_remote_input(
                    &id,
                    "Queued input was discarded because the project connection changed. Retype it.",
                ));
            }
        }
        if health.state == gwt::protocol::ProjectOwnerHealthState::Healthy {
            events.extend(self.queue_owner_inventory(context, Some(connection_id), None, None));
        }
        events
    }

    fn project_owner_event_is_current(
        &self,
        context: &ProjectContext,
        connection_id: u64,
        identity: &gwt::daemon_subscriber::ProjectOwnerIdentity,
    ) -> bool {
        self.project_context_is_current(context)
            && self.project_state(context).is_some_and(|state| {
                state.project_owner_connection_id == connection_id
                    && state.project_owner_identity.as_ref() == Some(identity)
            })
    }

    fn remote_runtime_is_current(
        &self,
        context: &ProjectContext,
        identity: &gwt::daemon_subscriber::ProjectOwnerIdentity,
        id: &str,
        incarnation: u64,
    ) -> bool {
        self.project_key_for_window(id) == Some(&context.project_key)
            && self.runtimes.get(id).is_some_and(|runtime| {
                runtime.incarnation == incarnation && &runtime.owner_identity == identity
            })
    }

    fn window_id_for_owner_pane(
        &self,
        context: &ProjectContext,
        identity: &gwt::daemon_subscriber::ProjectOwnerIdentity,
        owner_pane_id: &str,
        incarnation: u64,
    ) -> Option<String> {
        self.runtimes
            .iter()
            .find(|(id, runtime)| {
                runtime.owner_pane_id == owner_pane_id
                    && self.remote_runtime_is_current(context, identity, id, incarnation)
            })
            .map(|(id, _)| id.clone())
    }

    pub(crate) fn request_owner_snapshot(
        &mut self,
        id: &str,
        client_id: Option<ClientId>,
    ) -> Vec<OutboundEvent> {
        let Some(runtime) = self.runtimes.get(id) else {
            return Vec::new();
        };
        let Some(context) = self
            .window_lookup
            .get(id)
            .and_then(|address| self.project_context(&address.tab_id))
        else {
            return Vec::new();
        };
        let Some(state) = self.project_state(&context) else {
            return Vec::new();
        };
        if runtime.has_final_snapshot {
            let event = BackendEvent::TerminalSnapshot {
                id: id.to_string(),
                data_base64: base64::engine::general_purpose::STANDARD.encode(&runtime.screen_ansi),
            };
            let event = if let Some(client_id) = client_id {
                OutboundEvent::reply(client_id, event)
                    .with_terminal_project(context.project_key.clone())
            } else {
                OutboundEvent::project(context.project_key.clone(), event)
            };
            return vec![event.with_terminal_stream_seq(Some(runtime.screen_seq))];
        }
        if state.project_owner_identity.as_ref() != Some(&runtime.owner_identity) {
            return Vec::new();
        }
        let connection_id = state.project_owner_connection_id;
        let identity = runtime.owner_identity.clone();
        let incarnation = runtime.incarnation;
        let status_revision = runtime.status_revision;
        let client = runtime.client.clone();
        let owner_pane_id = runtime.owner_pane_id.clone();
        if owner_pane_id.is_empty() {
            return Vec::new();
        }
        let runtime = self.runtimes.get_mut(id).expect("snapshot runtime");
        if let Some(pending) = &mut runtime.pending_snapshot {
            if pending.connection_id == connection_id {
                if !pending.targets.contains(&client_id) {
                    pending.targets.push(client_id);
                }
                return Vec::new();
            }
        }
        // Held output belongs to the replaced connection's stream.
        let mut targets = runtime
            .pending_snapshot
            .take()
            .map(|pending| pending.targets)
            .unwrap_or_default();
        if !targets.contains(&client_id) {
            targets.push(client_id.clone());
        }
        runtime.pending_snapshot = Some(PendingOwnerSnapshot {
            connection_id,
            targets,
            retry_at: None,
            held: HeldOwnerOutput::default(),
        });
        let id = id.to_string();
        let pending_id = id.clone();
        let proxy = self.proxy.clone();
        if let Err(error) = self.blocking_tasks.try_spawn_reading(move || {
            let result = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|error| error.to_string())
                .and_then(|runtime| {
                    runtime.block_on(async {
                        tokio::time::timeout(
                            Duration::from_secs(5),
                            client.command_as(
                                gwt::project_runtime::events::OwnerCommand::Snapshot {
                                    id: owner_pane_id,
                                    incarnation,
                                },
                            ),
                        )
                        .await
                        .map_err(|_| "project snapshot timed out".to_string())?
                    })
                });
            proxy.send(UserEvent::ProjectOwnerSnapshot(Box::new(
                RemoteOwnerSnapshotCompletion {
                    context,
                    connection_id,
                    identity,
                    id,
                    incarnation,
                    status_revision,
                    client_id,
                    result,
                },
            )));
        }) {
            if let Some(pending) = self
                .runtimes
                .get_mut(&pending_id)
                .and_then(|runtime| runtime.pending_snapshot.as_mut())
            {
                pending.retry_at = Some(Instant::now() + Duration::from_secs(1));
            }
            tracing::warn!(%error, "could not enqueue project snapshot");
        }
        Vec::new()
    }

    pub(crate) fn handle_project_owner_snapshot(
        &mut self,
        completion: RemoteOwnerSnapshotCompletion,
    ) -> Vec<OutboundEvent> {
        let RemoteOwnerSnapshotCompletion {
            context,
            connection_id,
            identity,
            id,
            incarnation,
            status_revision,
            client_id,
            result,
        } = completion;
        let context = &context;
        let identity = &identity;
        let id = id.as_str();
        if !self.project_owner_event_is_current(context, connection_id, identity)
            || !self.remote_runtime_is_current(context, identity, id, incarnation)
        {
            return Vec::new();
        }
        let runtime = self.runtimes.get_mut(id).expect("fenced remote runtime");
        let (mut targets, held) = runtime
            .pending_snapshot
            .take()
            .map(|pending| (pending.targets, pending.held))
            .unwrap_or_else(|| (vec![client_id], HeldOwnerOutput::default()));
        let snapshot = match result {
            Ok(snapshot)
                if runtime.owner_pane_id == snapshot.id && snapshot.incarnation == incarnation =>
            {
                snapshot
            }
            Err(error) => {
                // Output was withheld for these targets. Retry even if the
                // owner goes idle, with a delay so transport failures cannot spin.
                runtime.pending_snapshot = Some(PendingOwnerSnapshot {
                    connection_id,
                    targets,
                    retry_at: Some(Instant::now() + Duration::from_secs(1)),
                    held,
                });
                tracing::warn!(%error, id, "project snapshot failed; retry scheduled");
                return Vec::new();
            }
            _ => return Vec::new(),
        };
        if snapshot.screen_seq < runtime.output_seq {
            // Never replace output already forwarded to clients with an older
            // snapshot. Preserve every target until the owner catches up.
            let mut events = Vec::new();
            for target in targets {
                events.extend(self.request_owner_snapshot(id, target));
            }
            if let Some(pending) = self
                .runtimes
                .get_mut(id)
                .and_then(|runtime| runtime.pending_snapshot.as_mut())
            {
                pending.held = held;
            }
            return events;
        }
        // HTTP snapshots can overtake the output WebSocket. Every client needs
        // the bytes that advancing this shared cursor will skip on that stream.
        if snapshot.screen_seq > runtime.output_seq && !targets.contains(&None) {
            targets.push(None);
        }
        self.pending_runtime_outputs.remove(id);
        let behind_current_screen = snapshot.screen_seq < runtime.screen_seq;
        // Output withheld while the snapshot was in flight continues it when
        // its chain reaches the newest projection; otherwise repair again.
        let continuation = behind_current_screen
            .then(|| held.continuing(snapshot.screen_seq))
            .flatten()
            .filter(|chain| {
                chain
                    .last()
                    .is_some_and(|(seq, _)| *seq >= runtime.screen_seq)
            });
        let data_base64 = base64::engine::general_purpose::STANDARD.encode(&snapshot.screen_ansi);
        if !behind_current_screen {
            runtime.screen = snapshot.screen;
            runtime.screen_ansi = snapshot.screen_ansi;
            runtime.screen_seq = snapshot.screen_seq;
        }
        runtime.has_unsent_user_input.store(
            snapshot.has_unsent_user_input || runtime.input_delivery_pending(),
            std::sync::atomic::Ordering::Release,
        );
        runtime.observe_input(snapshot.input_observation);
        runtime.output_seq = runtime.output_seq.max(snapshot.screen_seq);
        runtime.started_at_ms = snapshot.started_at_ms;
        runtime.child_pid = snapshot.child_pid;
        if runtime.status_revision == status_revision {
            runtime.raw_status = snapshot.raw_status;
            runtime.status = snapshot.status;
            runtime.detail = snapshot.detail;
            runtime.exit_confirmed = snapshot.exit_confirmed;
            runtime.exit_code = snapshot.exit_code;
        }
        let status = runtime.status;
        let detail = runtime.detail.clone();
        let snapshot_event = BackendEvent::TerminalSnapshot {
            id: id.to_string(),
            data_base64,
        };
        let status_events = self.apply_owner_status_projection(id, status, detail);
        let mut events = Vec::new();
        for target in targets {
            let event = if let Some(client_id) = &target {
                OutboundEvent::reply(client_id, snapshot_event.clone())
                    .with_terminal_project(context.project_key.clone())
            } else {
                OutboundEvent::project(context.project_key.clone(), snapshot_event.clone())
            };
            events.push(event.with_terminal_stream_seq(Some(snapshot.screen_seq)));
            for mut event in status_events.clone() {
                if let Some(client_id) = &target {
                    event.target = DispatchTarget::Client(client_id.clone());
                }
                events.push(event);
            }
            if behind_current_screen && continuation.is_none() {
                // Gap repair must make progress even while output overtakes
                // every worker. Keep the newer projection and converge with
                // one shared follow-up request, without rolling clients back.
                events.extend(self.request_owner_snapshot(id, target));
            }
        }
        // Every client now holds the snapshot, so the held chain follows it as
        // ordinary contiguous output.
        for (seq, data) in continuation.into_iter().flatten() {
            let Some(runtime) = self.runtimes.get_mut(id) else {
                break;
            };
            runtime.output_seq = seq;
            let screen = runtime.screen.clone();
            events.extend(self.handle_owner_runtime_output(id.to_string(), data, seq, screen));
        }
        events
    }

    fn apply_owner_status_projection(
        &mut self,
        id: &str,
        status: WindowProcessStatus,
        detail: Option<String>,
    ) -> Vec<OutboundEvent> {
        let Some(address) = self.window_lookup.get(id).cloned() else {
            return Vec::new();
        };
        self.set_window_status(&address.tab_id, &address.raw_id, status);
        self.observe_pm_agent_idle_transition(id, status);
        let released = self
            .addressed_window(&address)
            .is_some_and(|window| window.released);
        self.observe_notification_transition_at(
            id,
            gwt::idle_seats::status_for_attention(status, released),
            Instant::now(),
        );
        let detail =
            detail.or_else(|| released.then(|| gwt::idle_seats::RELEASED_DETAIL.to_string()));
        match detail.as_ref() {
            Some(detail) => {
                self.window_details.insert(id.to_string(), detail.clone());
            }
            None => {
                self.window_details.remove(id);
            }
        }
        // All durable Session/Work/Monitor mutations have already happened in the owner.
        let mut events = self.status_events(id.to_string(), status, detail);
        if matches!(
            status,
            WindowProcessStatus::Error | WindowProcessStatus::Stopped
        ) || (status == WindowProcessStatus::Interrupted && !self.window_is_live(id))
        {
            if let Some(context) = self.project_context(&address.tab_id) {
                if let Some(event) =
                    self.cached_active_work_projection_broadcast_for_tab(&address.tab_id)
                {
                    events.push(event);
                }
                self.schedule_runtime_hook_active_work_projection_refresh(
                    &context.project_root,
                    "owner_status",
                    if status == WindowProcessStatus::Error {
                        "error"
                    } else {
                        "stopped"
                    },
                );
                self.proxy.for_project(context.clone()).send(
                    UserEvent::ActiveWorkProjectionChanged {
                        project_root: context.project_root,
                    },
                );
            }
        }
        events
    }

    fn apply_owner_window_removed_projection(
        &mut self,
        context: &ProjectContext,
        id: &str,
    ) -> Vec<OutboundEvent> {
        let mut events = self.flush_runtime_output_batch(id);
        events.extend(self.discard_recovering_remote_commands(id));
        if !close_window_from_workspace(
            &mut self.tabs,
            &mut self.window_lookup,
            &mut self.window_details,
            id,
        ) {
            return events;
        }
        if let Some(session) = self.active_agent_sessions.get(id) {
            // Installed owner projections have already resolved this ledger off-thread.
            self.launch_wizard_cache.forget_session(&session.session_id);
        }
        self.record_restore_window_outcome(id, Err(startup::RestoreRefusal::WindowClosed));
        self.remove_window_state_tracking(id);
        self.forget_window_scoped_state(id);
        self.inflight_launches.retain(|_, (window, _)| window != id);
        self.window_lifecycle_generations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(id);
        self.invalidate_workspace_projection_patch(&context.tab_id);
        events.push(self.workspace_state_broadcast(context));
        if let Some(tab) = self.tab(&context.tab_id) {
            events.push(OutboundEvent::project(
                context.project_key.clone(),
                BackendEvent::ActiveWorkProjectionPatch {
                    projection: Box::new(
                        self.in_memory_active_work_projection_for_tab(&context.tab_id, tab),
                    ),
                },
            ));
        }
        // WindowRemoved precedes Closed, which can no longer resolve this alias.
        // Reobserve activity after removal; cached proof keeps its old timestamp.
        self.schedule_runtime_hook_active_work_projection_refresh(
            &context.project_root,
            "owner_window_removed",
            "closed",
        );
        self.proxy
            .for_project(context.clone())
            .send(UserEvent::SchedulerScheduledTick);
        events
    }

    pub(crate) fn handle_project_owner_event(
        &mut self,
        context: &ProjectContext,
        connection_id: u64,
        identity: &gwt::daemon_subscriber::ProjectOwnerIdentity,
        event: gwt::project_runtime::events::OwnerEvent,
    ) -> Vec<OutboundEvent> {
        use gwt::project_runtime::events::OwnerEvent;
        if !self.project_owner_event_is_current(context, connection_id, identity) {
            return Vec::new();
        }
        if matches!(
            &event,
            OwnerEvent::Status { .. }
                | OwnerEvent::WindowRemoved { .. }
                | OwnerEvent::Closed { .. }
                | OwnerEvent::Invalidated
                | OwnerEvent::AgentStarted { .. }
                | OwnerEvent::PmLifecycle { .. }
                | OwnerEvent::ContinueWorkOutcome { .. }
        ) {
            self.project_state_mut(context)
                .expect("fenced owner")
                .project_owner_execution_status = None;
        }
        let pending_alias = |owner_id: &str, operation_id: Option<&str>| {
            self.pending_launch_completions
                .iter()
                .find(|(_, pending)| {
                    pending.owner_pane_id == owner_id
                        && operation_id.is_none_or(|operation| pending.operation_id == operation)
                        && pending.context.as_ref() == Some(context)
                        && pending.current.load(std::sync::atomic::Ordering::Acquire)
                })
                .map(|(id, _)| id.clone())
        };
        if matches!(&event, OwnerEvent::AgentStarted { .. }) {
            self.rescan_work_branches(&context.project_root);
        }
        match event {
            OwnerEvent::ProjectExecutionStatus { status } => {
                if status.project_key != context.project_key.as_str()
                    || status.generation != context.generation
                {
                    return Vec::new();
                }
                let operation = status
                    .operation_outcome
                    .as_ref()
                    .map(|receipt| receipt.operation_id.clone());
                self.project_state_mut(context)
                    .expect("fenced owner")
                    .project_owner_execution_status = Some(status);
                let mut events = self.reconcile_project_choice(context, operation.as_deref());
                events.extend([
                    OutboundEvent::project(
                        context.project_key.clone(),
                        BackendEvent::ProjectExecutionStatus {
                            status: self.project_execution_status(context, None),
                        },
                    ),
                    self.hub_state_broadcast(),
                ]);
                events
            }
            OwnerEvent::Output {
                id: owner_pane_id,
                incarnation,
                data,
                seq,
                previous_seq,
                screen,
                screen_ansi,
                screen_seq,
            } => {
                let Some(id) =
                    self.window_id_for_owner_pane(context, identity, &owner_pane_id, incarnation)
                else {
                    return Vec::new();
                };
                let runtime = self.runtimes.get_mut(&id).expect("fenced remote runtime");
                if seq <= runtime.output_seq {
                    return Vec::new();
                }
                runtime.has_final_snapshot = false;
                // Positions are process-wide, so another pane may legitimately
                // occupy every numerical position between these two outputs.
                let gap = previous_seq != Some(runtime.output_seq);
                if gap {
                    tracing::debug!(
                        target: "gwt.terminal.delivery",
                        stage = "output_gap",
                        process_id = std::process::id(),
                        project_key = context.project_key.as_str(),
                        connection_id,
                        pane_id = owner_pane_id.as_str(),
                        window_id = id.as_str(),
                        incarnation,
                        accepted_seq = runtime.output_seq,
                        previous_seq = ?previous_seq,
                        seq,
                        screen_seq,
                        repair = "request_snapshot",
                        "owner output predecessor requires snapshot repair"
                    );
                }
                if screen_seq >= runtime.screen_seq {
                    runtime.screen = screen;
                    runtime.screen_ansi = screen_ansi;
                    runtime.screen_seq = screen_seq;
                }
                // A visible grid cannot restore scrollback. Hold raw output
                // during repair too, so contiguous output cannot overtake every
                // pending snapshot. All clients need the withheld output, so
                // coalesce a broadcast target with any private restore target.
                if gap || runtime.pending_snapshot.is_some() {
                    self.pending_runtime_outputs.remove(&id);
                    let events = self.request_owner_snapshot(&id, None);
                    if let Some(pending) = self
                        .runtimes
                        .get_mut(&id)
                        .and_then(|runtime| runtime.pending_snapshot.as_mut())
                    {
                        pending.held.hold(seq, previous_seq, data);
                    }
                    return events;
                }
                runtime.output_seq = seq;
                let screen = runtime.screen.clone();
                self.handle_owner_runtime_output(id, data, seq, screen)
            }
            OwnerEvent::Status {
                id,
                incarnation,
                raw_status,
                status,
                detail,
                exit_confirmed,
                exit_code,
                hook_status,
                stopped_by,
            } => {
                let Some(id) = self.window_id_for_owner_pane(context, identity, &id, incarnation)
                else {
                    return Vec::new();
                };
                let runtime = self.runtimes.get_mut(&id).expect("fenced remote runtime");
                runtime.status_revision = runtime.status_revision.saturating_add(1);
                runtime.raw_status = raw_status;
                runtime.status = status;
                runtime.detail = detail.clone();
                runtime.exit_confirmed = exit_confirmed;
                runtime.exit_code = exit_code;
                // The owner consumes runtime-state hooks itself; mirror its hook
                // state so the idle wake can tell an observed turn from launch.
                match hook_status {
                    Some(hook_status) => self.window_hook_states.insert(id.clone(), hook_status),
                    None => self.window_hook_states.remove(&id),
                };
                self.observe_early_stop(&id, stopped_by);
                let mut events = self.flush_runtime_output_batch(&id);
                events.extend(self.apply_owner_status_projection(&id, status, detail));
                events
            }
            OwnerEvent::WindowRemoved {
                id,
                incarnation,
                session_id,
            } => {
                let alias = self
                    .window_id_for_owner_pane(context, identity, &id, incarnation)
                    .or_else(|| {
                        // A diagnostic canvas row may outlive its remote cache.
                        // Only the authenticated current owner may remove that
                        // exact Session, and never an in-flight replacement.
                        let session_id = session_id.as_ref()?;
                        let tab = self.tab(&context.tab_id)?;
                        let mut rows = tab
                            .workspace
                            .persisted()
                            .windows
                            .iter()
                            .filter(|row| row.session_id.as_ref() == Some(session_id));
                        let row = rows.next()?;
                        if rows.next().is_some() {
                            return None;
                        }
                        let alias = combined_window_id(&context.tab_id, &row.id);
                        (!self.runtimes.contains_key(&alias)
                            && !self.pending_launch_completions.contains_key(&alias)
                            && !self
                                .inflight_launches
                                .values()
                                .any(|(window, _)| window == &alias))
                        .then_some(alias)
                    });
                let Some(alias) = alias else {
                    return Vec::new();
                };
                if session_id.as_ref().is_some_and(|expected| {
                    self.window_lookup
                        .get(&alias)
                        .and_then(|address| {
                            self.tab(&address.tab_id)?.workspace.window(&address.raw_id)
                        })
                        .is_none_or(|row| row.session_id.as_ref() != Some(expected))
                        || self
                            .active_agent_sessions
                            .get(&alias)
                            .is_some_and(|active| &active.session_id != expected)
                }) {
                    return Vec::new();
                }
                self.apply_owner_window_removed_projection(context, &alias)
            }
            OwnerEvent::PmLifecycle {
                id,
                incarnation,
                outcome,
            } => {
                let Some(id) = self.window_id_for_owner_pane(context, identity, &id, incarnation)
                else {
                    return Vec::new();
                };
                if self
                    .active_agent_sessions
                    .get(&id)
                    .is_none_or(|session| session.session_id != outcome.session_id)
                {
                    return Vec::new();
                }
                // Successful physical cleanup releases the restore reservation
                // before preparation can finish ahead of the later Closed event.
                self.active_agent_sessions.remove(&id);
                self.owner_pm_lifecycle_events(context, outcome)
            }
            OwnerEvent::Closed {
                id,
                incarnation,
                error,
                explicit_stop,
                released,
                final_screen,
            } => {
                let alias = self.window_id_for_owner_pane(context, identity, &id, incarnation);
                tracing::info!(target: "gwt.restart.diagnostic", stage = "owner_closed",
                    gwt_project_scope = context.project_key.as_str(), project_key = %context.project_key,
                    connection_id, owner_pid = identity.pid, owner_started_at = identity.host_started_at,
                    owner_pane_id = %id, incarnation, alias_matched = alias.is_some(),
                    window_id = ?alias.as_deref(), cleanup_ok = error.is_none(),
                    final_screen_present = final_screen.is_some(),
                    active_source_session_id = ?alias.as_ref().and_then(|alias| self.active_agent_sessions.get(alias)).map(|active| active.session_id.as_str()),
                    pending_operation_id = ?alias.as_ref().and_then(|alias| self.pending_launch_completions.get(alias)).filter(|pending| pending.owner_pane_id == id).map(|pending| pending.operation_id.as_str()),
                    "exact owner close observed by GUI");
                let Some(id) = alias else {
                    return Vec::new();
                };
                if let Some(error) = error {
                    return self.status_events(id, WindowProcessStatus::Error, Some(error));
                }
                // A diagnostic row keeps its read-only screen for new clients;
                // the owner has already retired the exact physical runtime.
                let runtime = self.runtimes.get_mut(&id).expect("fenced remote runtime");
                runtime.closed = true;
                let final_snapshot = final_screen
                    .filter(|frame| frame.screen_seq >= runtime.screen_seq)
                    .map(|frame| {
                        runtime.screen = frame.screen;
                        runtime.screen_ansi = frame.screen_ansi;
                        runtime.screen_seq = frame.screen_seq;
                        runtime.has_final_snapshot = true;
                        runtime.output_seq = runtime.output_seq.max(frame.screen_seq);
                        OutboundEvent::project(
                            context.project_key.clone(),
                            BackendEvent::TerminalSnapshot {
                                id: id.clone(),
                                data_base64: base64::engine::general_purpose::STANDARD
                                    .encode(&runtime.screen_ansi),
                            },
                        )
                        .with_terminal_stream_seq(Some(frame.screen_seq))
                    });
                runtime.status_revision = runtime.status_revision.saturating_add(1);
                let (status, detail) = if runtime.exit_confirmed
                    && matches!(
                        runtime.status,
                        WindowProcessStatus::Error
                            | WindowProcessStatus::Waiting
                            | WindowProcessStatus::Stopped
                            | WindowProcessStatus::Interrupted
                    ) {
                    (runtime.status, runtime.detail.clone())
                } else {
                    (WindowProcessStatus::Stopped, None)
                };
                runtime.exit_confirmed = true;
                runtime.status = status;
                runtime.detail = detail.clone();
                if explicit_stop {
                    if let Some(address) = self.window_lookup.get(&id).cloned() {
                        if let Some(tab) = self.tab_mut(&address.tab_id) {
                            if tab
                                .workspace
                                .window(&address.raw_id)
                                .is_some_and(crate::runtime_support::window_is_agent_pane)
                            {
                                tab.workspace.set_persist(&address.raw_id, false);
                            }
                        }
                    }
                }
                if self.active_agent_sessions.remove(&id).is_some() {
                    self.rescan_work_branches(&context.project_root);
                }
                self.schedule_sign_in_removal();
                if released {
                    self.mark_seat_released(&id);
                }
                let mut events = Vec::new();
                if let Some(snapshot) = final_snapshot {
                    self.pending_runtime_outputs.remove(&id);
                    events.push(snapshot);
                }
                let status_events = self.apply_owner_status_projection(&id, status, detail);
                if explicit_stop || released {
                    // Retain the transcript before the status projection's
                    // empty census can remove its live Works entry.
                    events.push(self.workspace_state_broadcast(context));
                }
                events.extend(status_events);
                events
            }
            OwnerEvent::LaunchProgress {
                id,
                incarnation,
                operation_id,
                message,
                stage,
            } => {
                let Some(id) = self
                    .window_id_for_owner_pane(context, identity, &id, incarnation)
                    .or_else(|| pending_alias(&id, Some(&operation_id)))
                else {
                    return Vec::new();
                };
                let mut stage_started_at_ms = None;
                if let Some((launch, stage)) = self.window_launches.get_mut(&id).zip(stage) {
                    launch.enter(stage);
                    stage_started_at_ms = Some(launch.stage_started_at_ms);
                }
                vec![OutboundEvent::project(
                    context.project_key.clone(),
                    BackendEvent::LaunchProgress {
                        id,
                        message,
                        stage,
                        stage_started_at_ms,
                    },
                )]
            }
            OwnerEvent::PreparationOutput {
                id,
                incarnation,
                operation_id,
                data,
            } => {
                let Some(id) = self
                    .window_id_for_owner_pane(context, identity, &id, incarnation)
                    .or_else(|| pending_alias(&id, Some(&operation_id)))
                else {
                    return Vec::new();
                };
                vec![OutboundEvent::project(
                    context.project_key.clone(),
                    BackendEvent::TerminalOutput {
                        id,
                        data_base64: base64::engine::general_purpose::STANDARD.encode(data),
                    },
                )]
            }
            OwnerEvent::LaunchFailed {
                id,
                incarnation,
                detail,
            } => {
                let Some(id) = self
                    .window_id_for_owner_pane(context, identity, &id, incarnation)
                    .or_else(|| pending_alias(&id, None))
                else {
                    return Vec::new();
                };
                let mut events = self.status_events(
                    id.clone(),
                    WindowProcessStatus::Error,
                    Some(detail.clone()),
                );
                events.extend(self.owner_launch_failure_feedback_events(context, &id, &detail));
                events
            }
            OwnerEvent::Notice {
                level,
                message,
                issue_number,
            } => vec![OutboundEvent::project(
                context.project_key.clone(),
                BackendEvent::SchedulerToast {
                    host_notice: false,
                    level,
                    message,
                    issue_number,
                    notification_transition: None,
                    notification_transition_id: None,
                },
            )],
            OwnerEvent::FocusExisting { id, incarnation } => {
                if let Some(window_id) =
                    self.window_id_for_owner_pane(context, identity, &id, incarnation)
                {
                    self.focus_window_events(&window_id)
                } else {
                    self.queue_owner_inventory(context, Some(connection_id), Some(id), None)
                }
            }
            OwnerEvent::ContinueWorkOutcome {
                client_id,
                operation_id,
                work_id,
                outcome,
                message,
                error_code,
                retryable,
            } => vec![OutboundEvent::reply(
                client_id,
                BackendEvent::ContinueWorkOutcome {
                    operation_id,
                    work_id,
                    outcome,
                    message,
                    error_code,
                    retryable,
                },
            )],
            OwnerEvent::AgentSwitch { snapshot } => vec![OutboundEvent::project(
                context.project_key.clone(),
                BackendEvent::AgentSwitch { snapshot },
            )],
            OwnerEvent::Invalidated | OwnerEvent::AgentStarted { .. } => {
                self.invalidate_project_snapshots(&context.project_root);
                if let Some(state) = self.project_state(context) {
                    state
                        .active_work_projection_payload_cache
                        .borrow_mut()
                        .remove(&context.tab_id);
                }
                self.invalidate_workspace_projection_patch(&context.tab_id);
                let _ = self.active_work_projection_broadcast_for_tab(&context.tab_id);
                self.queue_owner_inventory(context, Some(connection_id), None, None)
            }
            OwnerEvent::Hook { event } => {
                self.invalidate_project_snapshots(&context.project_root);
                if event.kind == gwt::RuntimeHookEventKind::CoordinationEvent
                    && event.source_event.as_deref()
                        == Some(gwt::daemon_runtime::PM_STATUS_CHANGED_SOURCE_EVENT)
                    && event.gwt_session_id.as_deref().is_some_and(|session_id| {
                        gwt::pm_registry::session_is_registered_pm(
                            &gwt::pm_registry::pm_prefs_path_for_repo_path(&context.project_root),
                            session_id,
                        )
                    })
                {
                    // The census below carries the PM title activity. Active
                    // Work depends only on the PM status file (#8121).
                    if self.pm_status_write_needs_active_work_refresh(&context.project_root) {
                        self.schedule_runtime_hook_active_work_projection_refresh(
                            &context.project_root,
                            "pm_status_changed",
                            "unchanged",
                        );
                    }
                    return self.queue_owner_inventory(context, Some(connection_id), None, None);
                }
                self.observe_pm_turn_end(context, &event);
                Vec::new()
            }
        }
    }
}

/// Close/setup races retain the original request and share its successful ACK.
async fn cancel_remote_owner_launch(
    owner_pane_id: &str,
    operation_id: &str,
    client_cell: &RemoteLaunchClientCell,
    cancel_ack: &RemoteLaunchCancelAck,
) -> Result<(), String> {
    // This per-operation lock is acquired only in background workers. Holding it
    // through the RPC makes concurrent close/setup paths share the same exact ACK.
    let mut cancellation = cancel_ack.lock().await;
    if let Some(result @ Ok(())) = cancellation.acknowledgement.as_ref() {
        return result.clone();
    }
    let expected_request = match &cancellation.request {
        RemoteLaunchRequestProof::Captured(request) => request.clone(),
        RemoteLaunchRequestProof::UnsentByWorker => return Ok(()),
        // A queued cancellation must not wait for the launch worker: test task
        // queues can run that cancellation first on the same thread. Only the
        // launch worker can later prove that it never sent the request.
        RemoteLaunchRequestProof::PreparingCold => {
            return Err(
                "launch cancellation awaits the original request capture or worker unsent proof"
                    .into(),
            );
        }
        RemoteLaunchRequestProof::Unknown => {
            let result = Err("launch cancellation has no original request proof".to_string());
            cancellation.acknowledgement = Some(result.clone());
            return result;
        }
    };
    let result = tokio::time::timeout(Duration::from_secs(120), async {
        loop {
            let captured = client_cell
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            match captured {
                Some(Ok(client)) => {
                    return client
                        .command(
                            gwt::project_runtime::events::OwnerCommand::PendingCancelExact {
                                id: owner_pane_id.to_string(),
                                operation_id: operation_id.to_string(),
                                expected_request: expected_request.clone(),
                            },
                        )
                        .await
                        .map(|_| ())
                }
                Some(Err(error)) => return Err(error),
                None => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
    })
    .await
    .map_err(|_| "project launch cancellation timed out".to_string())
    .and_then(|result| result);
    cancellation.acknowledgement = Some(result.clone());
    result
}

fn read_owner_session(
    snapshot: &RemoteRuntimeSnapshot,
    sessions_dir: &Path,
) -> Option<gwt_agent::Session> {
    let id = snapshot.session_id.as_ref()?;
    if gwt::session_launch::durable_launch_recovery_exists(sessions_dir, id).unwrap_or_else(
        |error| {
            tracing::warn!(session_id = %id, error_kind = ?error.kind(), %error,
            "excluding owner snapshot with unreadable launch recovery receipt");
            true
        },
    ) {
        return None;
    }
    let session = gwt_agent::Session::load(&sessions_dir.join(format!("{id}.toml"))).ok()?;
    (session.id == *id).then_some(session)
}

fn read_owner_failure_session(
    failure: &gwt::project_runtime::events::OwnerLaunchFailure,
    sessions_dir: &Path,
) -> Option<gwt_agent::Session> {
    let session =
        gwt_agent::Session::load(&sessions_dir.join(format!("{}.toml", failure.session_id)))
            .ok()?;
    (session.id == failure.session_id
        && gwt::project_runtime::events::launch_failure_session_fingerprint(&session)
            .ok()
            .as_deref()
            == Some(failure.session_fingerprint.as_str()))
    .then_some(session)
}

fn read_owner_diagnostic_outcome(
    receipt: &serde_json::Value,
    incarnation: u64,
    sessions_dir: &Path,
) -> Result<RemoteOwnerLaunchOutcome, String> {
    let status: WindowProcessStatus =
        serde_json::from_value(receipt["status"].clone()).map_err(|error| error.to_string())?;
    if !matches!(
        status,
        WindowProcessStatus::Error
            | WindowProcessStatus::Stopped
            | WindowProcessStatus::Interrupted
    ) {
        return Err("owner diagnostic exit has no terminal status".into());
    }
    let session_id = receipt["session_id"].as_str().map(str::to_string);
    let session = session_id
        .as_ref()
        .and_then(|id| gwt_agent::Session::load(&sessions_dir.join(format!("{id}.toml"))).ok())
        .filter(|session| Some(&session.id) == session_id.as_ref());
    Ok(RemoteOwnerLaunchOutcome::DiagnosticClosed {
        incarnation,
        status,
        detail: receipt["detail"].as_str().map(str::to_string),
        session_id,
        session,
    })
}

impl AppRuntime {
    pub(crate) fn queue_project_owner_launch(
        &mut self,
        context: &ProjectContext,
        window_id: String,
        window_generation: Option<u64>,
        config: Box<gwt_agent::LaunchConfig>,
        metadata: Box<gwt::project_runtime::launch_payload::OwnerLaunchMetadata>,
    ) -> Result<Vec<OutboundEvent>, String> {
        let operation_id = metadata
            .manual_successor
            .as_ref()
            .map(|choice| choice.operation_id.clone())
            .or_else(|| {
                metadata
                    .launch_feedback_context
                    .as_ref()
                    .and_then(|feedback| feedback.scheduler_delivery_id.as_ref())
                    .map(|id| format!("monitor-delivery:{id}"))
            })
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        self.queue_project_owner_launch_request(
            context,
            window_id,
            window_generation,
            operation_id,
            RemoteOwnerLaunchRequest::Agent { config, metadata },
        )
    }

    pub(crate) fn queue_project_owner_shell(
        &mut self,
        context: &ProjectContext,
        window_id: String,
        window_generation: Option<u64>,
        config: Box<gwt::launch_wizard::ShellLaunchConfig>,
        terminal_window_only: bool,
    ) -> Result<Vec<OutboundEvent>, String> {
        self.queue_project_owner_launch_request(
            context,
            window_id,
            window_generation,
            uuid::Uuid::new_v4().to_string(),
            RemoteOwnerLaunchRequest::ConfiguredShell {
                config,
                terminal_window_only,
            },
        )
    }

    pub(crate) fn queue_project_owner_restore(
        &mut self,
        context: &ProjectContext,
        window_id: String,
        window_generation: Option<u64>,
        expected_source: Box<gwt_agent::Session>,
        origin: gwt_agent::SessionLaunchOrigin,
        placeholder_existed: bool,
    ) -> Result<Vec<OutboundEvent>, String> {
        self.queue_project_owner_launch_request(
            context,
            window_id,
            window_generation,
            uuid::Uuid::new_v4().to_string(),
            RemoteOwnerLaunchRequest::RestoreSavedSession {
                expected_source,
                origin,
                placeholder_existed,
            },
        )
    }

    pub(crate) fn queue_project_owner_cold_restore(
        &mut self,
        context: &ProjectContext,
        window_id: String,
        window_generation: Option<u64>,
        source_session_id: String,
        placeholder_existed: bool,
    ) -> Result<Vec<OutboundEvent>, String> {
        self.queue_project_owner_launch_request(
            context,
            window_id,
            window_generation,
            uuid::Uuid::new_v4().to_string(),
            RemoteOwnerLaunchRequest::ColdAutomaticRestore {
                source_session_id,
                placeholder_existed,
            },
        )
    }

    fn queue_project_owner_launch_request(
        &mut self,
        context: &ProjectContext,
        window_id: String,
        window_generation: Option<u64>,
        operation_id: String,
        request: RemoteOwnerLaunchRequest,
    ) -> Result<Vec<OutboundEvent>, String> {
        if !self.project_context_is_current(context) {
            return Err("Project is closed".into());
        }
        let lineage = match &request {
            RemoteOwnerLaunchRequest::Agent { config, .. } => {
                gwt::project_execution_policy::agent_lineage(&context.project_root, config)
            }
            RemoteOwnerLaunchRequest::RestoreSavedSession {
                expected_source, ..
            } => gwt::project_execution_policy::session_lineage(
                &context.project_root,
                expected_source,
            ),
            RemoteOwnerLaunchRequest::ColdAutomaticRestore {
                source_session_id, ..
            } => {
                let source = gwt_agent::Session::load(
                    &self.sessions_dir.join(format!("{source_session_id}.toml")),
                )
                .map_err(|error| format!("Automatic restore source unavailable: {error}"))?;
                gwt::project_execution_policy::session_lineage(&context.project_root, &source)
            }
            _ => Vec::new(),
        };
        if let Err(reason) = self.project_execution_admission(context, &lineage) {
            if !matches!(&request, RemoteOwnerLaunchRequest::Agent { config, metadata }
                if gwt::project_execution_policy::monitor_agent_permitted(&context.project_root, config, metadata))
            {
                return Err(reason);
            }
        }
        let generation = window_generation.ok_or("window generation is unavailable")?;
        let stable_shell_id = matches!(&request, RemoteOwnerLaunchRequest::ConfiguredShell { .. })
            .then(|| {
                let address = self.window_lookup.get(&window_id)?;
                self.tab(&context.tab_id)?
                    .workspace
                    .window(&address.raw_id)
                    .filter(|window| window.persist)
                    .map(|window| window.id.clone())
            })
            .flatten();
        let raw_owner_id = stable_shell_id.unwrap_or_else(|| {
            gwt::project_runtime::continuation::manual_successor_stable_component(
                gwt::persistence::OWNER_OPERATION_PANE_PREFIX,
                &operation_id,
            )
        });
        let owner_pane_id = format!("{}::{raw_owner_id}", context.project_key);
        if self.pending_launch_completions.contains_key(&window_id) {
            return Err("window already has a pending owner launch".into());
        }
        let current = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let client_cell: RemoteLaunchClientCell = Arc::new(Mutex::new(None));
        let pm_restart_resume = matches!(&request, RemoteOwnerLaunchRequest::Agent { config, .. }
                    if config.session_mode == gwt_agent::SessionMode::Resume
                        && config.env_vars.contains_key("GWT_PM_EXPECTED_MEMBER_ID"));
        let manual_request = matches!(&request,
            RemoteOwnerLaunchRequest::Agent { metadata, .. } if metadata.manual_successor.is_some())
        .then(|| request.clone());
        let expects_manual_failure = manual_request.is_some();
        let restore_source = match &request {
            RemoteOwnerLaunchRequest::RestoreSavedSession {
                expected_source, ..
            } => Some(expected_source.id.clone()),
            RemoteOwnerLaunchRequest::ColdAutomaticRestore {
                source_session_id, ..
            } => Some(source_session_id.clone()),
            _ => None,
        };
        let mut restore_feedback = match &request {
            RemoteOwnerLaunchRequest::RestoreSavedSession {
                expected_source,
                origin,
                placeholder_existed,
            } => Some((
                Some(expected_source.clone()),
                if *origin == gwt_agent::SessionLaunchOrigin::AutomaticRestore {
                    startup::RestoreOrigin::Automatic
                } else {
                    startup::RestoreOrigin::UserRequested
                },
                *placeholder_existed,
            )),
            RemoteOwnerLaunchRequest::ColdAutomaticRestore {
                placeholder_existed,
                ..
            } => Some((
                None,
                startup::RestoreOrigin::Automatic,
                *placeholder_existed,
            )),
            _ => None,
        }
        .map(|(source, origin, placeholder_existed)| {
            let source_session_id = restore_source.clone().expect("restore source selector");
            RestoreLaunchFeedback {
                source,
                source_session_id: source_session_id.clone(),
                origin,
                placeholder_existed,
                placeholders: {
                    let generations = self
                        .window_lifecycle_generations
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    self.window_lookup
                        .iter()
                        .filter_map(|(id, address)| {
                            if self.project_key_for_window(id) != Some(&context.project_key) {
                                return None;
                            }
                            let row = self
                                .tab(&address.tab_id)?
                                .workspace
                                .window(&address.raw_id)?;
                            (row.session_id.as_deref() == Some(source_session_id.as_str()))
                                .then(|| {
                                    generations
                                        .get(id)
                                        .copied()
                                        .map(|generation| (id.clone(), generation))
                                })
                                .flatten()
                        })
                        .collect()
                },
            }
        });
        let command = match request {
            RemoteOwnerLaunchRequest::Agent { config, metadata } => {
                Some(gwt::project_runtime::events::OwnerCommand::LaunchAgent {
                    id: owner_pane_id.clone(),
                    operation_id: operation_id.clone(),
                    tab_id: context.project_key.to_string(),
                    config,
                    metadata,
                    cols: 120,
                    rows: 32,
                })
            }
            RemoteOwnerLaunchRequest::ConfiguredShell {
                config,
                terminal_window_only,
            } => Some(
                gwt::project_runtime::events::OwnerCommand::LaunchConfiguredShell {
                    terminal_window_only,
                    id: owner_pane_id.clone(),
                    operation_id: operation_id.clone(),
                    config,
                    cols: 120,
                    rows: 32,
                },
            ),
            RemoteOwnerLaunchRequest::RestoreSavedSession {
                expected_source,
                origin,
                ..
            } => Some(
                gwt::project_runtime::events::OwnerCommand::RestoreSavedSession {
                    id: owner_pane_id.clone(),
                    operation_id: operation_id.clone(),
                    source_session_id: expected_source.id.clone(),
                    expected_source,
                    origin,
                    cols: 120,
                    rows: 32,
                },
            ),
            RemoteOwnerLaunchRequest::ColdAutomaticRestore { .. } => None,
        };
        let replay_command = command
            .as_ref()
            .map(serde_json::to_value)
            .transpose()
            .map_err(|error| error.to_string())?;
        let cancel_ack: RemoteLaunchCancelAck =
            Arc::new(tokio::sync::Mutex::new(match &replay_command {
                Some(request) => RemoteLaunchCancellation::captured(request.clone()),
                None => RemoteLaunchCancellation {
                    request: RemoteLaunchRequestProof::PreparingCold,
                    acknowledgement: None,
                },
            }));
        self.window_launches
            .retain(|id, _| self.window_lookup.contains_key(id));
        self.window_launches.insert(
            window_id.clone(),
            gwt::launch_stage::WindowLaunchView::new(window_id.clone()),
        );
        self.pending_launch_completions.insert(
            window_id.clone(),
            launch::PendingLaunchCompletion {
                generation,
                context: Some(context.clone()),
                current: current.clone(),
                launch_in_flight: true,
                operation_id: operation_id.clone(),
                owner_pane_id: owner_pane_id.clone(),
                client_cell: client_cell.clone(),
                cancel_ack: cancel_ack.clone(),
                pm_restart_resume,
                manual_request,
                manual_wizard: None,
            },
        );
        let context = context.clone();
        let supervisor = Arc::clone(&self.daemon_supervisor);
        let sessions_dir = self.sessions_dir.clone();
        let session_cache = self.launch_wizard_cache.clone();
        let proxy = self.proxy.clone();
        let failed_window = window_id.clone();
        let first_message = restore_source
            .is_some()
            .then(|| self.launch_first_message.borrow_mut().take())
            .flatten();
        if let Err(error) = self.blocking_tasks.try_spawn(move || {
            let _ = session_cache.sessions();
            let mut restore_refusal = None;
            let mut launch_sent = false;
            let result = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|error| error.to_string()).and_then(|executor| executor.block_on(async {
                let mut _gui_presence = None;
                let attempt = async {
                if command.is_none() && !current.load(std::sync::atomic::Ordering::Acquire) {
                    return Err("launch cancelled".into());
                }
                let connected = gwt::project_runtime::client::ProjectRuntimeClient::connect_for_gui(context.project_root.clone(), supervisor).await;
                *client_cell.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(connected.as_ref().map(|(client, _)| client.clone()).map_err(Clone::clone));
                let (client, presence) = connected?;
                _gui_presence = Some(presence);
                if !current.load(std::sync::atomic::Ordering::Acquire) {
                    return Err("launch cancelled".into());
                }
                let (command, replay_command) = match command {
                    Some(command) => (command, replay_command.ok_or("original launch request proof is unavailable")?),
                    None => {
                        // Cold automatic discovery carries only a routing selector.
                        // Health completed owner startup/name migration; this is the
                        // first authoritative source snapshot, not a refresh of one.
                        let source_session_id = restore_source.as_deref().ok_or("restore source selector is unavailable")?;
                        let source = gwt_agent::Session::load(&sessions_dir.join(format!("{source_session_id}.toml")))
                            .map_err(|error| error.to_string())?;
                        if source.id != source_session_id {
                            return Err("restore source identity changed before initial capture".into());
                        }
                        let expected_source = Box::new(source);
                        restore_feedback.as_mut().ok_or("restore feedback is unavailable")?.source = Some(expected_source.clone());
                        let command = gwt::project_runtime::events::OwnerCommand::RestoreSavedSession {
                            id: owner_pane_id.clone(),
                            operation_id: operation_id.clone(),
                            source_session_id: source_session_id.to_string(),
                            expected_source,
                            origin: gwt_agent::SessionLaunchOrigin::AutomaticRestore,
                            cols: 120,
                            rows: 32,
                        };
                        let replay = serde_json::to_value(&command).map_err(|error| error.to_string())?;
                        let mut cancellation = cancel_ack.lock().await;
                        if !current.load(std::sync::atomic::Ordering::Acquire) {
                            return Err("launch cancelled".into());
                        }
                        if !matches!(cancellation.request, RemoteLaunchRequestProof::PreparingCold) {
                            return Err("initial restore request capture is no longer available".into());
                        }
                        cancellation.request = RemoteLaunchRequestProof::Captured(replay.clone());
                        (command, replay)
                    }
                };
                if !current.load(std::sync::atomic::Ordering::Acquire) {
                    return Err("launch cancelled".into());
                }
                launch_sent = true;
                let receipt = client.command(command.with_first_message(first_message)).await?;
                if let Some(value) = receipt.get("retained_manual_failure") {
                    let failure: gwt::project_runtime::events::OwnerRetainedManualLaunchFailure =
                        serde_json::from_value(value.clone()).map_err(|error| error.to_string())?;
                    let identity = client.identity().ok_or("authenticated owner identity is unavailable")?;
                    if !expects_manual_failure || failure.id != owner_pane_id || failure.operation_id != operation_id
                        || failure.incarnation == 0 || failure.host_pid != identity.pid
                        || failure.host_instance_id != identity.host_instance_id {
                        return Err("retained manual failure identity changed".into());
                    }
                    return Ok(RemoteOwnerLaunchOutcome::RetainedManualFailure(failure));
                }
                if let Some(refusal) = receipt.get("restore_refusal") {
                    let refusal: RemoteRestoreRefusal = serde_json::from_value(refusal.clone()).map_err(|error| error.to_string())?;
                    if restore_source.as_deref() != Some(refusal.source_session_id.as_str()) {
                        return Err("owner restore refusal source identity changed".into());
                    }
                    let message = refusal.message.clone();
                    restore_refusal = Some(refusal);
                    let identity = client.identity().cloned().ok_or("authenticated owner identity is unavailable")?;
                    let inventory = client.command(gwt::project_runtime::events::OwnerCommand::ListPanes).await?;
                    let rows: gwt::PersistedWindowRegistry = serde_json::from_value(
                        inventory.get("canonical_rows").ok_or("owner canonical rows are unavailable")?.clone()
                    ).map_err(|error| error.to_string())?;
                    if client.identity() != Some(&identity) {
                        return Err("owner changed before restore refusal readback".into());
                    }
                    restore_refusal.as_mut().expect("captured refusal").canonical_rows = Some((identity, rows));
                    return Err(message);
                }
                let identity = client.identity().ok_or("authenticated owner identity is unavailable")?;
                let incarnation = receipt["incarnation"].as_u64().filter(|value| *value > 0).ok_or("owner launch returned no exact incarnation")?;
                if receipt["id"].as_str() != Some(owner_pane_id.as_str()) || receipt["host_pid"].as_u64() != Some(u64::from(identity.pid)) || receipt["host_instance_id"].as_str() != Some(identity.host_instance_id.as_str()) {
                    return Err("owner launch identity changed".into());
                }
                if let Some(value) = receipt.get("monitor_failure_closed") {
                    if value.get("withdrawn").and_then(serde_json::Value::as_bool) == Some(true) {
                        return Ok(RemoteOwnerLaunchOutcome::Withdrawn);
                    }
                    let detail = value.get("detail").and_then(serde_json::Value::as_str)
                        .ok_or("owner Monitor failure receipt has no detail")?.to_string();
                    return Ok(RemoteOwnerLaunchOutcome::MonitorFailureClosed { detail });
                }
                if let Some(value) = receipt.get("compensated_launch_failure") {
                    let failure: gwt::project_runtime::events::OwnerCompensatedLaunchFailure = serde_json::from_value(value.clone()).map_err(|error| error.to_string())?;
                    if gwt_core::paths::project_scope_hash(&failure.removed_genesis_session.worktree_path).as_str() != context.project_key.as_str() {
                        return Err("owner compensation belongs to another project".into());
                    }
                    return Ok(RemoteOwnerLaunchOutcome::CompensatedFailure(failure));
                }
                if let Some(value) = receipt.get("launch_failure") {
                    let failure: gwt::project_runtime::events::OwnerLaunchFailure = serde_json::from_value(value.clone()).map_err(|error| error.to_string())?;
                    if failure.id != owner_pane_id || failure.incarnation != incarnation
                        || failure.host_pid != identity.pid || failure.host_instance_id != identity.host_instance_id
                        || receipt["session_id"].as_str() != Some(failure.session_id.as_str()) {
                        return Err("owner launch failure identity changed".into());
                    }
                    let session = read_owner_failure_session(&failure, &sessions_dir);
                    return Ok(RemoteOwnerLaunchOutcome::Failed { failure, session });
                }
                if receipt["closed"] == true && receipt["diagnostic_exit"] == true {
                    return read_owner_diagnostic_outcome(&receipt, incarnation, &sessions_dir);
                }
                if receipt["closed"] == true && receipt["natural_exit"] == true {
                    return Ok(RemoteOwnerLaunchOutcome::NaturallyClosed {
                        incarnation, session_id: receipt["session_id"].as_str().map(str::to_string),
                    });
                }
                if !current.load(std::sync::atomic::Ordering::Acquire) {
                    cancel_remote_owner_launch(&owner_pane_id, &operation_id, &client_cell, &cancel_ack).await?;
                    return Err("launch cancelled".into());
                }
                let value = match client.command(gwt::project_runtime::events::OwnerCommand::Snapshot { id: owner_pane_id.clone(), incarnation }).await {
                    Ok(value) => value,
                    Err(snapshot_error) => {
                        let replay = client.command(serde_json::from_value(replay_command).map_err(|error| error.to_string())?).await?;
                        if replay["closed"] == true && replay["diagnostic_exit"] == true
                            && replay["id"].as_str() == Some(owner_pane_id.as_str())
                            && replay["incarnation"].as_u64() == Some(incarnation)
                            && replay["host_pid"].as_u64() == Some(u64::from(identity.pid))
                            && replay["host_instance_id"].as_str() == Some(identity.host_instance_id.as_str()) {
                            return read_owner_diagnostic_outcome(&replay, incarnation, &sessions_dir);
                        }
                        if replay["closed"] == true && replay["natural_exit"] == true
                            && replay["id"].as_str() == Some(owner_pane_id.as_str())
                            && replay["incarnation"].as_u64() == Some(incarnation)
                            && replay["host_pid"].as_u64() == Some(u64::from(identity.pid))
                            && replay["host_instance_id"].as_str() == Some(identity.host_instance_id.as_str()) {
                            return Ok(RemoteOwnerLaunchOutcome::NaturallyClosed {
                                incarnation, session_id: replay["session_id"].as_str().map(str::to_string),
                            });
                        }
                        return Err(snapshot_error);
                    }
                };
                let mut snapshot: RemoteRuntimeSnapshot = serde_json::from_value(value).map_err(|error| error.to_string())?;
                if snapshot.id != owner_pane_id || snapshot.incarnation != incarnation || snapshot.session_id.as_deref() != receipt["session_id"].as_str() { return Err("owner launch snapshot identity changed".into()); }
                snapshot.pm_registration = gwt::pm_registry::load_pm_prefs(
                    &gwt::pm_registry::pm_prefs_path_for_repo_path(&context.project_root),
                ).ok().and_then(|prefs| prefs.registration).filter(|registration| {
                    snapshot.session_id.as_deref() == Some(registration.session_id.as_str())
                }).map(Box::new);
                let session = read_owner_session(&snapshot, &sessions_dir);
                Ok(RemoteOwnerLaunchOutcome::Runtime(Box::new(snapshot), session))
                }.await;
                if !launch_sent {
                    cancel_ack.lock().await.confirm_unsent_by_worker();
                }
                if attempt.is_err() || !current.load(std::sync::atomic::Ordering::Acquire) {
                    if let Err(cleanup) = cancel_remote_owner_launch(&owner_pane_id, &operation_id, &client_cell, &cancel_ack).await {
                        return Err(format!("{}; exact owner cleanup remains pending: {cleanup}", attempt.as_ref().err().map(String::as_str).unwrap_or("launch cancelled")));
                    }
                    if !current.load(std::sync::atomic::Ordering::Acquire) { return Err("launch cancelled".to_string()); }
                }
                attempt
            }));
            if !launch_sent {
                // Runtime construction can fail before the async worker runs.
                // This worker still knows that it never sent a Launch request.
                cancel_ack.blocking_lock().confirm_unsent_by_worker();
            }
            proxy.send(UserEvent::RemoteOwnerLaunchComplete(Box::new(RemoteOwnerLaunchComplete { context, window_id, generation, owner_pane_id, operation_id, client_cell, cancel_ack, restore_refusal, restore_feedback, result })));
        }) {
            self.pending_launch_completions.remove(&failed_window);
            return Err(error.to_string());
        }
        Ok(Vec::new())
    }

    pub(crate) fn handle_remote_owner_launch_complete(
        &mut self,
        completion: RemoteOwnerLaunchComplete,
    ) -> Vec<OutboundEvent> {
        let retry = self.scheduler_cleanup_retries.remove(&completion.window_id);
        let stale = gwt::project_runtime::installation::SCHEDULER_SPAWN_ADMISSION_STALE;
        if let Some(issue_number) = retry.map(|retry| retry.issue_number).or_else(|| {
            self.pending_launch_feedback_contexts
                .get(&completion.window_id)
                .and_then(|feedback| feedback.scheduler_launch_binding_issue_number())
        }) {
            if completion.result.as_ref().is_err_and(|error| {
                error.strip_prefix(stale).is_some_and(|detail| {
                    detail.starts_with("; exact owner cleanup remains pending:")
                })
            }) {
                // Do not publish a normal failure or discard the exact operation
                // while its cleanup may still own the Issue's window.
                self.scheduler_cleanup_retries.insert(
                    completion.window_id.clone(),
                    SchedulerCleanupRetry {
                        issue_number,
                        next_retry: Some(std::time::Instant::now() + monitor_stale_retry_delay()),
                        completion,
                    },
                );
                return Vec::new();
            }
        }
        let RemoteOwnerLaunchComplete {
            context,
            window_id,
            generation,
            owner_pane_id,
            operation_id,
            client_cell,
            cancel_ack,
            restore_refusal,
            restore_feedback,
            result,
        } = completion;
        // A delayed reply can outlive its canvas window. The owner's exact
        // completed compensation may still retire only that cached identity.
        if let Ok(RemoteOwnerLaunchOutcome::CompensatedFailure(failure)) = &result {
            self.launch_wizard_cache
                .forget_prepared_genesis_session(&failure.removed_genesis_session);
        }
        let current = self.project_context_is_current(&context)
            && self
                .window_lifecycle_generations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&window_id)
                .copied()
                == Some(generation)
            && self
                .pending_launch_completions
                .get(&window_id)
                .is_some_and(|pending| {
                    pending.generation == generation
                        && pending.operation_id == operation_id
                        && pending.owner_pane_id == owner_pane_id
                        && pending.current.load(std::sync::atomic::Ordering::Acquire)
                });
        if !current {
            let _ = self.blocking_tasks.try_spawn(move || {
                if let Ok(executor) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    let _ = executor.block_on(cancel_remote_owner_launch(
                        &owner_pane_id,
                        &operation_id,
                        &client_cell,
                        &cancel_ack,
                    ));
                }
            });
            return Vec::new();
        }
        let mut pending = self
            .pending_launch_completions
            .remove(&window_id)
            .expect("current exact owner completion");
        pending.launch_in_flight = false;
        let pending_pm_restart_resume = pending.pm_restart_resume;
        self.pending_auto_resume_sources.remove(&window_id);
        self.inflight_launches.retain(|_, (id, _)| id != &window_id);
        let mut wizard_events = Vec::new();
        if let Some(session) = pending.manual_wizard.clone() {
            let owns_visible_slot = self
                .launch_wizard_for(&context)
                .is_some_and(|visible| visible.wizard_id == session.wizard_id);
            let error = match &result {
                Ok(RemoteOwnerLaunchOutcome::RetainedManualFailure(failure)) => {
                    Some(failure.detail.clone())
                }
                Err(error) => Some(error.clone()),
                Ok(RemoteOwnerLaunchOutcome::Failed { failure, .. }) => {
                    Some(failure.detail.clone())
                }
                Ok(RemoteOwnerLaunchOutcome::CompensatedFailure(failure)) => {
                    Some(failure.error.clone())
                }
                _ => None,
            };
            if owns_visible_slot {
                self.take_launch_wizard(&context);
            }
            let requested_agent = match pending.manual_request.as_ref() {
                Some(RemoteOwnerLaunchRequest::Agent { config, .. }) => {
                    config.agent_id.command().to_string()
                }
                _ => String::new(),
            };
            wizard_events = self.finish_launch_wizard_agent_spawn(
                session,
                owns_visible_slot,
                &requested_agent,
                error.map_or_else(|| Ok(Vec::new()), Err),
            );
            if matches!(
                &result,
                Ok(RemoteOwnerLaunchOutcome::RetainedManualFailure(_))
            ) && owns_visible_slot
            {
                self.pending_launch_completions
                    .insert(window_id.clone(), pending);
            }
        }
        // Issue #7542: a failed PM launch leaves the project without a PM.
        // Say so as a PM failure instead of leaving it among Agent errors.
        let pm_launch = self.project_state(&context).is_some_and(|state| {
            state.pending_pm_launches.get(&window_id) == Some(&context.project_root)
        });
        let pm_failure = match &result {
            _ if !pm_launch => None,
            Ok(RemoteOwnerLaunchOutcome::RetainedManualFailure(failure)) => Some(&failure.detail),
            Ok(RemoteOwnerLaunchOutcome::MonitorFailureClosed { detail }) => Some(detail),
            Ok(RemoteOwnerLaunchOutcome::CompensatedFailure(failure)) => Some(&failure.error),
            Ok(RemoteOwnerLaunchOutcome::Failed { failure, .. }) => Some(&failure.detail),
            Err(error) => Some(error),
            _ => None,
        };
        let mut pm_restart_retry = None;
        let mut pm_restore_retry = None;
        // The start of gwt brought the PM back, which no ensure marked as its own.
        let mut restored_pm = false;
        // Without its tool, or an answer it waits for, the PM never ran: its pane holds nothing to keep,
        // and one more would stay after every start of gwt
        // (clean-environment-bootstrap AC-004).
        let pm_that_never_ran = (pm_failure.is_some_and(|detail| Self::a_step_comes_first(detail))
            && restore_feedback.is_none())
            .then(|| window_id.clone());
        if let Some(detail) = pm_failure {
            let for_now = pm::pm_refusal_is_for_now(detail);
            let moves_the_conversation = self
                .conversation_that_goes_on(&context.project_root)
                .is_some();
            if !for_now {
                self.give_up_the_left_conversation(&context.project_root);
            }
            // An RPC error can leave the exact launch in cleanup. Only the
            // worker's ACK (including proof it never sent the request) permits
            // reuse. Completed owner failure receipts need no cancellation.
            // A move to another account opens a copy instead of resuming.
            if (pending_pm_restart_resume || moves_the_conversation)
                && result.is_err()
                && !pm::pm_refusal_started_nothing(detail)
                && !cancel_ack
                    .try_lock()
                    .is_ok_and(|ack| matches!(ack.acknowledgement, Some(Ok(()))))
            {
                self.report_pm_launch_failure(&context, &window_id, detail);
            } else if pending_pm_restart_resume && !for_now {
                if let Some(state) = self.project_state_mut(&context) {
                    state.pending_pm_launches.remove(&window_id);
                }
                pm_restart_retry = Some(Self::user_facing_launch_error_detail(detail));
            } else if let Some(trigger) = self.pm_ensure_after_restore_refusal(
                &context,
                &window_id,
                detail,
                restore_refusal.as_ref(),
                restore_feedback.as_ref(),
            ) {
                pm_restore_retry = Some(trigger);
            } else {
                self.record_pm_launch_failure(&context, &window_id, detail);
            }
        }
        // A review says that it started only once it did: a computer without
        // room refuses its window, and it is tried again later.
        let started_review = matches!(result, Ok(RemoteOwnerLaunchOutcome::Runtime(..)))
            .then(|| self.pending_launch_feedback_contexts.get(&window_id))
            .flatten()
            .and_then(|feedback| feedback.pending_review_dispatch.as_ref())
            .map(|dispatch| dispatch.issue_number);
        let owner_events = (|| {
            match result {
                Ok(RemoteOwnerLaunchOutcome::RetainedManualFailure(failure)) => self
                    .apply_owner_terminal_launch_projection(
                        &context,
                        &window_id,
                        None,
                        None,
                        WindowProcessStatus::Error,
                        Some(failure.detail),
                    ),
                Ok(RemoteOwnerLaunchOutcome::Withdrawn) => {
                    if let Some(delivery_id) = self
                        .pending_launch_feedback_contexts
                        .remove(&window_id)
                        .and_then(|feedback| feedback.scheduler_delivery_id)
                    {
                        self.scheduler_launch_deliveries.remove(&delivery_id);
                    }
                    self.apply_owner_window_removed_projection(&context, &window_id)
                }
                Ok(RemoteOwnerLaunchOutcome::MonitorFailureClosed { detail }) => {
                    let deferred_review = self
                        .pending_launch_feedback_contexts
                        .get(&window_id)
                        .and_then(|feedback| feedback.pending_review_dispatch.as_deref())
                        .filter(|_| {
                            gwt::project_runtime::installation::review_start_waits(&detail)
                        });
                    let mut events = if let Some(dispatch) = deferred_review {
                        self.defer_scheduler_review_dispatch_events(
                            &context,
                            dispatch,
                            Some(&detail),
                        )
                    } else {
                        self.owner_launch_failure_feedback_events(&context, &window_id, &detail)
                    };
                    events.extend(self.apply_owner_window_removed_projection(&context, &window_id));
                    events
                }
                Ok(RemoteOwnerLaunchOutcome::CompensatedFailure(failure)) => self
                    .apply_owner_terminal_launch_projection(
                        &context,
                        &window_id,
                        Some(failure.removed_genesis_session.session_id),
                        None,
                        WindowProcessStatus::Error,
                        Some(failure.error),
                    ),
                Ok(RemoteOwnerLaunchOutcome::Failed { failure, session }) => {
                    self.record_restore_window_outcome(
                        &window_id,
                        Err(startup::RestoreRefusal::LaunchNotStarted),
                    );
                    self.restore_launch_windows.remove(&window_id);
                    let mut events = self.apply_owner_terminal_launch_projection(
                        &context,
                        &window_id,
                        Some(failure.session_id),
                        session,
                        WindowProcessStatus::Error,
                        Some(failure.detail),
                    );
                    for event in &mut events {
                        if let BackendEvent::TerminalStatus {
                            id,
                            error_code,
                            retryable,
                            ..
                        } = &mut event.event
                        {
                            if id == &window_id {
                                *error_code = Some(failure.error_code.clone());
                                *retryable = Some(failure.retryable);
                            }
                        }
                    }
                    events
                }
                Ok(RemoteOwnerLaunchOutcome::DiagnosticClosed {
                    incarnation,
                    status,
                    detail,
                    session_id,
                    session,
                }) => {
                    tracing::debug!(%owner_pane_id, incarnation, "owner finalized diagnostic exit before GUI install");
                    self.record_restore_window_outcome(
                        &window_id,
                        Err(startup::RestoreRefusal::LaunchNotStarted),
                    );
                    self.restore_launch_windows.remove(&window_id);
                    self.apply_owner_terminal_launch_projection(
                        &context, &window_id, session_id, session, status, detail,
                    )
                }
                Ok(RemoteOwnerLaunchOutcome::NaturallyClosed {
                    incarnation,
                    session_id,
                }) => {
                    tracing::debug!(%owner_pane_id, incarnation, ?session_id, "owner already finalized natural exit before GUI install");
                    self.apply_owner_window_removed_projection(&context, &window_id)
                }
                Ok(RemoteOwnerLaunchOutcome::Runtime(snapshot, session)) => {
                    let client = client_cell
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .as_ref()
                        .and_then(|value| value.as_ref().ok())
                        .cloned();
                    let delivery_id = self
                        .pending_launch_feedback_contexts
                        .get(&window_id)
                        .and_then(|feedback| feedback.scheduler_delivery_id.as_ref());
                    match (
                        client.as_ref().and_then(|client| client.identity()),
                        delivery_id.and_then(|id| self.scheduler_launch_deliveries.get_mut(id)),
                    ) {
                        (
                            Some(identity),
                            Some(SchedulerLaunchDeliveryState::Materializing {
                                window_id: pending,
                                accepted_owner,
                                ..
                            }),
                        ) if pending == &window_id => {
                            // Inventory may already have installed this runtime. Keep the
                            // native operation's owner before consuming its GUI feedback.
                            *accepted_owner = Some(identity.clone());
                        }
                        _ => {}
                    }
                    self.pending_launch_feedback_contexts.remove(&window_id);
                    let Some(client) = client else {
                        return self.status_events(
                            window_id,
                            WindowProcessStatus::Error,
                            Some("owner connection is unavailable".into()),
                        );
                    };
                    let accepted = self
                        .project_state(&context)
                        .and_then(|state| state.project_owner_identity.as_ref());
                    if client.identity().is_none_or(|identity| {
                        accepted.is_some_and(|accepted| accepted != identity)
                    }) {
                        return self.owner_replaced_during_launch_events(
                            &context,
                            &window_id,
                            snapshot.session_id.clone(),
                            session,
                        );
                    }
                    let latest_pm_launch = self.project_state_mut(&context).is_some_and(|state| {
                        state.pending_pm_launches.remove(&window_id);
                        !state
                            .pending_pm_launches
                            .values()
                            .any(|root| root == &context.project_root)
                    });
                    // Cold restore may finish outside ensure's marking interval.
                    // Trust its registration only while it is still durable;
                    // a newer PM may have completed since this snapshot was read.
                    let pm_cache_changed = match snapshot.pm_registration.as_ref() {
                        Some(registration)
                            if latest_pm_launch
                                && snapshot.session_id.as_deref()
                                    == Some(registration.session_id.as_str())
                                && gwt::pm_registry::load_pm_prefs(
                                    &gwt::pm_registry::pm_prefs_path_for_repo_path(
                                        &context.project_root,
                                    ),
                                )
                                .ok()
                                .and_then(|prefs| prefs.registration)
                                .is_some_and(|current| {
                                    current.session_id == registration.session_id
                                }) =>
                        {
                            let changed = self.pm_session_for_root(&context.project_root)
                                != Some(&registration.session_id);
                            self.sync_pm_session_cache(&context.project_root, Some(registration));
                            restored_pm = true;
                            changed
                        }
                        _ => false,
                    };
                    if self.runtimes.get(&window_id).is_some_and(|runtime| {
                        runtime.owner_pane_id == snapshot.id
                            && runtime.incarnation == snapshot.incarnation
                            && client.identity() == Some(&runtime.owner_identity)
                    }) {
                        // Inventory may have installed this same owner before the HTTP launch reply.
                        // A fresh post-install snapshot repairs it without replaying older status/data.
                        let mut events = Vec::new();
                        let refreshed_pm_cache = snapshot.agent_id.is_some()
                            && snapshot.session_id.is_some()
                            && snapshot
                                .agent_name
                                .as_deref()
                                .is_some_and(|name| !name.trim().is_empty())
                            && self.window_lookup.contains_key(&window_id)
                            && client.identity().is_some_and(|identity| {
                                self.refresh_pm_session_cache_for_current_owner(
                                    &context, &window_id, identity,
                                )
                            });
                        if pm_cache_changed || refreshed_pm_cache {
                            self.invalidate_project_snapshots(&context.project_root);
                            self.invalidate_workspace_projection_patch(&context.tab_id);
                            events.push(self.workspace_state_broadcast(&context));
                            events.extend(
                                self.active_work_projection_broadcast_for_tab(&context.tab_id),
                            );
                        }
                        events.extend(self.request_owner_snapshot(&window_id, None));
                        return events;
                    }
                    self.record_restore_window_outcome(&window_id, Ok(()));
                    self.restore_launch_windows.remove(&window_id);
                    self.install_remote_owner_projection(
                        &context, &window_id, client, *snapshot, session,
                    )
                }
                Err(error) => {
                    // A refusal receipt is complete only after its readback and
                    // exact cleanup succeed. A later RPC failure remains actionable.
                    let pure_owner_refusal = restore_refusal.as_ref().is_some_and(|refusal| {
                        !matches!(
                            refusal.code.as_str(),
                            "restore_launch_failed"
                                | "source_unreadable"
                                | "session_unreadable"
                                | "monitor_unreadable"
                                | "execution_unreadable"
                                | "work_authority_unreadable"
                        ) && refusal.canonical_rows.is_some()
                            && refusal.message == error
                    });
                    let genuine_restore_failure = !pure_owner_refusal;
                    // A PM that starts over says so itself, with this reason.
                    let mut notification = if genuine_restore_failure
                        && pm_restore_retry.is_none()
                        && !(pm_launch && self.pm_place_is_still_taken(&context, &error))
                    {
                        let detail = Self::restore_failure_detail(
                            &error,
                            restore_refusal
                                .as_ref()
                                .map(|refusal| refusal.code.as_str()),
                        );
                        restore_feedback
                            .as_ref()
                            .and_then(|feedback| {
                                feedback.source.as_ref().map(|source| (feedback, source))
                            })
                            .map(|(feedback, source)| {
                                self.restore_launch_failure_notification_events(
                                    &context.tab_id,
                                    source,
                                    feedback.origin,
                                    feedback.placeholder_existed,
                                    detail,
                                )
                            })
                            .unwrap_or_default()
                    } else {
                        Vec::new()
                    };
                    let refusal_reason = restore_refusal
                        .as_ref()
                        .map(|refusal| startup::RestoreRefusal::from_owner_code(&refusal.code))
                        .unwrap_or(startup::RestoreRefusal::LaunchNotStarted);
                    if restore_feedback.is_some() {
                        // `launch_not_started` alone cannot tell a census wait
                        // from an owner refusal after the fact (Issue #7592).
                        tracing::info!(
                            target: "gwt.restore.admission",
                            window_id = %window_id,
                            code = restore_refusal
                                .as_ref()
                                .map_or("launch_error", |refusal| refusal.code.as_str()),
                            detail = %error,
                            "session restore launch failed"
                        );
                    }
                    notification.extend(
                        self.record_restore_window_outcome(&window_id, Err(refusal_reason)),
                    );
                    self.restore_launch_windows.remove(&window_id);
                    // A policy refusal is not a failed process launch. Retain its
                    // diagnostic window without manufacturing an Error transition.
                    // Only an authenticated, fully read-back owner refusal qualifies;
                    // I/O failures while reading that receipt still take the error path.
                    let expected_automatic_refusal =
                        restore_feedback.as_ref().is_some_and(|feedback| {
                            feedback.origin == startup::RestoreOrigin::Automatic
                        }) && pure_owner_refusal
                            && restore_refusal.as_ref().is_some_and(|refusal| {
                                gwt::project_runtime::installation::is_expected_restore_exclusion(
                                    &refusal.code,
                                )
                            });
                    if expected_automatic_refusal {
                        let refusal = restore_refusal.as_ref().expect("owner refusal");
                        notification.push(OutboundEvent::project(
                            context.project_key.clone(),
                            BackendEvent::SchedulerToast {
                                host_notice: false,
                                notification_transition: None,
                                notification_transition_id: None,
                                level: "info".into(),
                                message: gwt::project_runtime::installation::not_started_again(
                                    &refusal.code,
                                )
                                .into(),
                                issue_number: restore_feedback
                                    .as_ref()
                                    .and_then(|feedback| feedback.source.as_ref())
                                    .and_then(|source| source.linked_issue_number),
                            },
                        ));
                    }
                    if restore_feedback.as_ref().is_some_and(|feedback| {
                        self.window_lookup
                            .get(&window_id)
                            .and_then(|address| {
                                self.tab(&address.tab_id)?.workspace.window(&address.raw_id)
                            })
                            .is_none_or(|row| {
                                row.session_id.as_deref()
                                    != Some(feedback.source_session_id.as_str())
                            })
                    }) {
                        return notification;
                    }
                    if let (Some(refusal), Some(feedback)) = (
                        restore_refusal
                            .as_ref()
                            .filter(|refusal| refusal.remove_placeholder),
                        restore_feedback.as_ref(),
                    ) {
                        if let Some((identity, rows)) = &refusal.canonical_rows {
                            let client_identity = client_cell
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .as_ref()
                                .and_then(|client| client.as_ref().ok())
                                .and_then(|client| client.identity().cloned());
                            if client_identity.as_ref() != Some(identity)
                                || self
                                    .project_state(&context)
                                    .and_then(|state| state.project_owner_identity.as_ref())
                                    .is_some_and(|accepted| accepted != identity)
                                || feedback.source_session_id != refusal.source_session_id
                            {
                                return notification;
                            }
                            tracing::info!(source_session_id = %refusal.source_session_id,
                                code = %refusal.code, retryable = refusal.retryable,
                                "owner refused saved Session restore");
                            for (alias, generation) in &feedback.placeholders {
                                if self.project_key_for_window(alias) != Some(&context.project_key)
                                    || self
                                        .window_lifecycle_generations
                                        .lock()
                                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                                        .get(alias)
                                        .copied()
                                        != Some(*generation)
                                    || self.pending_launch_completions.contains_key(alias)
                                {
                                    continue;
                                }
                                let Some(address) = self.window_lookup.get(alias).cloned() else {
                                    continue;
                                };
                                let exact_source = self
                                    .tab(&address.tab_id)
                                    .and_then(|tab| tab.workspace.window(&address.raw_id))
                                    .is_some_and(|row| {
                                        row.session_id.as_deref()
                                            == Some(feedback.source_session_id.as_str())
                                    });
                                if !exact_source
                                    || rows.windows.iter().any(|row| row.id == address.raw_id)
                                {
                                    continue;
                                }
                                notification.extend(
                                    self.apply_owner_window_removed_projection(&context, alias),
                                );
                            }
                            return notification;
                        }
                    }
                    let retained_diagnostic = restore_feedback.as_ref().is_some_and(|feedback| {
                        feedback.placeholder_existed
                            && (self
                                .window_details
                                .get(&window_id)
                                .is_some_and(|detail| !detail.trim().is_empty())
                                || self
                                    .launch_error_terminal_details
                                    .get(&window_id)
                                    .is_some_and(|detail| !detail.trim().is_empty())
                                || self.runtimes.get(&window_id).is_some_and(|runtime| {
                                    !runtime.screen.is_empty() || !runtime.screen_ansi.is_empty()
                                })
                                || self
                                    .window_lookup
                                    .get(&window_id)
                                    .and_then(|address| {
                                        self.tab(&address.tab_id)?.workspace.window(&address.raw_id)
                                    })
                                    .is_some_and(|row| {
                                        matches!(
                                            row.status,
                                            WindowProcessStatus::Error
                                                | WindowProcessStatus::Waiting
                                        ) || row
                                            .dynamic_title_detail
                                            .as_ref()
                                            .is_some_and(|detail| !detail.trim().is_empty())
                                    }))
                    });
                    if expected_automatic_refusal
                        || (retained_diagnostic && !genuine_restore_failure)
                    {
                        return notification;
                    }
                    let session_id = self
                        .window_lookup
                        .get(&window_id)
                        .and_then(|address| {
                            self.tab(&address.tab_id)
                                .and_then(|tab| tab.workspace.window(&address.raw_id))
                        })
                        .and_then(|window| window.session_id.clone());
                    let (status, detail) = if pure_owner_refusal
                        && refusal_reason == startup::RestoreRefusal::NoResumeSession
                    {
                        (
                            WindowProcessStatus::Stopped,
                            Self::EXACT_SESSION_RESTORE_UNAVAILABLE_DETAIL.to_string(),
                        )
                    } else {
                        (WindowProcessStatus::Error, error)
                    };
                    notification.extend(self.apply_owner_terminal_launch_projection(
                        &context,
                        &window_id,
                        session_id,
                        None,
                        status,
                        Some(detail),
                    ));
                    notification
                }
            }
        })();
        wizard_events.extend(owner_events);
        if let Some(issue_number) = started_review {
            wizard_events.push(OutboundEvent::project(
                context.project_key.clone(),
                BackendEvent::SchedulerToast {
                    host_notice: false,
                    notification_transition: None,
                    notification_transition_id: None,
                    level: "info".to_string(),
                    message: gwt::notices::REVIEW_LAUNCHED.to_string(),
                    issue_number: Some(issue_number),
                },
            ));
        }
        if let Some(reason) = pm_restart_retry {
            wizard_events.extend(self.ensure_pm_agent_for_tab(
                &context.tab_id,
                pm::PmEnsureTrigger::RestartFallback(reason),
            ));
        } else if let Some(trigger) = pm_restore_retry {
            wizard_events.extend(self.ensure_pm_agent_for_tab(&context.tab_id, trigger));
        } else if pm_launch || restored_pm {
            if let Some(window_id) = pm_that_never_ran {
                wizard_events.extend(self.close_window_events(&window_id));
            }
            // Publish the final state after pane installation as well as on
            // failure. A pending status reply must not outlive this launch.
            wizard_events.extend(self.pm_status_broadcast_events(&context));
        }
        wizard_events
    }

    fn retry_scheduler_launch_cleanups(&mut self, now: std::time::Instant) {
        for retry in self.scheduler_cleanup_retries.values_mut() {
            if retry.next_retry.is_none_or(|next| now < next) {
                continue;
            }
            let mut completion = retry.completion.clone();
            let proxy = self.proxy.clone();
            if self
                .blocking_tasks
                .try_spawn(move || {
                    let result = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .map_err(|error| error.to_string())
                        .and_then(|executor| {
                            executor.block_on(cancel_remote_owner_launch(
                                &completion.owner_pane_id,
                                &completion.operation_id,
                                &completion.client_cell,
                                &completion.cancel_ack,
                            ))
                        });
                    let stale = gwt::project_runtime::installation::SCHEDULER_SPAWN_ADMISSION_STALE;
                    completion.result = result
                        .map(|()| RemoteOwnerLaunchOutcome::MonitorFailureClosed {
                            detail: stale.into(),
                        })
                        .map_err(|error| {
                            format!("{stale}; exact owner cleanup remains pending: {error}")
                        });
                    proxy.send(UserEvent::RemoteOwnerLaunchComplete(Box::new(completion)));
                })
                .is_ok()
            {
                retry.next_retry = None;
            }
        }
    }

    /// The pending immutable feedback is consumed once, whether the owner
    /// event or its RPC completion reaches the GUI first.
    fn owner_launch_failure_feedback_events(
        &mut self,
        context: &ProjectContext,
        window_id: &str,
        detail: &str,
    ) -> Vec<OutboundEvent> {
        let Some(feedback) = self.pending_launch_feedback_contexts.remove(window_id) else {
            return Vec::new();
        };
        let issue = feedback.scheduler_launch_binding_issue_number();
        let mut events = vec![OutboundEvent::reply(
            feedback.client_id,
            BackendEvent::LaunchWizardOpenError {
                title: feedback.title,
                message: detail.into(),
            },
        )];
        if let Some(issue_number) = issue {
            let message = if gwt::scheduler::is_git_https_auth_error(detail) {
                gwt::scheduler::git_https_auth_setup_message(detail)
            } else {
                detail.into()
            };
            if let Some(delivery_id) = feedback.scheduler_delivery_id.as_ref() {
                if matches!(
                    self.scheduler_launch_deliveries.get(delivery_id),
                    Some(SchedulerLaunchDeliveryState::Materializing { window_id: pending, .. })
                        if pending == window_id
                ) {
                    // Keep the original failure out of placeholder recovery while
                    // the physical owner retains its delivery/cleanup authority.
                    let fresh_execution = self.failed_fresh_execution_monitor_candidate(
                        Some(&context.project_root),
                        issue_number,
                        delivery_id,
                    );
                    self.scheduler_launch_deliveries.insert(
                        delivery_id.clone(),
                        SchedulerLaunchDeliveryState::LaunchFailed {
                            message: message.clone(),
                            session_mode: feedback
                                .scheduler_session_mode
                                .unwrap_or(gwt_agent::SessionMode::Normal),
                            retryable: true,
                            fresh_execution,
                        },
                    );
                }
            }
            events.push(OutboundEvent::project(
                context.project_key.clone(),
                BackendEvent::SchedulerLaunchFailed {
                    issue_number,
                    message: message.clone(),
                },
            ));
            events.push(OutboundEvent::project(
                context.project_key.clone(),
                BackendEvent::SchedulerToast {
                    host_notice: false,
                    level: "error".into(),
                    message,
                    issue_number: Some(issue_number),
                    notification_transition: None,
                    notification_transition_id: None,
                },
            ));
        }
        events
    }

    fn apply_owner_terminal_launch_projection(
        &mut self,
        context: &ProjectContext,
        window_id: &str,
        session_id: Option<String>,
        session: Option<gwt_agent::Session>,
        status: WindowProcessStatus,
        detail: Option<String>,
    ) -> Vec<OutboundEvent> {
        let user_detail = detail
            .as_ref()
            .map(|detail| Self::user_facing_launch_error_detail(detail));
        let mut events = if status == WindowProcessStatus::Error {
            self.owner_launch_failure_feedback_events(
                context,
                window_id,
                user_detail.as_deref().unwrap_or_default(),
            )
        } else {
            self.pending_launch_feedback_contexts.remove(window_id);
            Vec::new()
        };
        let Some(address) = self.window_lookup.get(window_id).cloned() else {
            return events;
        };
        events.extend(self.discard_pending_remote_input(
            window_id,
            "Queued input was discarded because the pane runtime changed. Retype it.",
        ));
        events.extend(self.discard_recovering_remote_commands(window_id));
        self.runtimes.remove(window_id);
        self.active_agent_sessions.remove(window_id);
        if let Some(tab) = self.tab_mut(&address.tab_id) {
            tab.workspace
                .set_session_id(&address.raw_id, session_id.clone());
            if let Some(session) = session.as_ref() {
                tab.workspace
                    .set_agent_id(&address.raw_id, session.agent_id.command().to_string());
                tab.workspace
                    .set_agent_name(&address.raw_id, session.agent_name.clone());
                tab.workspace
                    .set_linked_issue_number(&address.raw_id, session.linked_issue_number);
            }
        }
        if let Some(session_id) = session_id {
            self.launch_wizard_cache
                .record_prepared_session(&session_id, session);
        }
        if let Some(detail) = user_detail.as_ref() {
            self.launch_error_terminal_details
                .insert(window_id.into(), detail.clone());
        }
        events.extend(self.apply_owner_status_projection(window_id, status, user_detail.clone()));
        if let Some(detail) = user_detail {
            if let Some(event) = self.launch_error_terminal_output_event(window_id.into(), &detail)
            {
                events.push(event);
            }
        }
        events.push(self.workspace_state_broadcast(context));
        events
    }

    fn install_remote_owner_projection(
        &mut self,
        context: &ProjectContext,
        window_id: &str,
        client: gwt::project_runtime::client::ProjectRuntimeClient,
        snapshot: RemoteRuntimeSnapshot,
        session: Option<gwt_agent::Session>,
    ) -> Vec<OutboundEvent> {
        self.apply_remote_owner_projection(context, window_id, client, snapshot, session, false)
    }

    fn apply_remote_owner_projection(
        &mut self,
        context: &ProjectContext,
        window_id: &str,
        client: gwt::project_runtime::client::ProjectRuntimeClient,
        snapshot: RemoteRuntimeSnapshot,
        session: Option<gwt_agent::Session>,
        keep_terminal: bool,
    ) -> Vec<OutboundEvent> {
        let Some(identity) = client.identity().cloned() else {
            return Vec::new();
        };
        if !self.project_context_is_current(context)
            || self.project_key_for_window(window_id) != Some(&context.project_key)
        {
            return Vec::new();
        }
        if self
            .project_state(context)
            .and_then(|state| state.project_owner_identity.as_ref())
            .is_some_and(|accepted| accepted != &identity)
        {
            return Vec::new();
        }
        if snapshot.agent_id.is_some()
            && (snapshot.session_id.is_none()
                || snapshot
                    .agent_name
                    .as_deref()
                    .is_none_or(|name| name.trim().is_empty()))
        {
            return self.status_events(
                window_id.to_string(),
                WindowProcessStatus::Error,
                Some("owner agent identity metadata is incomplete".into()),
            );
        }
        let had_unsent_input = self.pane_has_unsent_user_input(window_id);
        let activity_changed = snapshot.agent_id.is_some()
            && (self
                .active_agent_sessions
                .get(window_id)
                .map(|session| session.session_id.as_str())
                != snapshot.session_id.as_deref()
                || self.runtimes.get(window_id).is_none_or(|previous| {
                    previous.owner_identity != identity
                        || previous.incarnation != snapshot.incarnation
                        || previous.child_pid != snapshot.child_pid
                        || previous.exit_confirmed != snapshot.exit_confirmed
                }));
        let Some(address) = self.window_lookup.get(window_id).cloned() else {
            return Vec::new();
        };
        let pm_cache_changed = snapshot.agent_id.is_some()
            && self.refresh_pm_session_cache_for_current_owner(context, window_id, &identity);
        let activity_changed = activity_changed || pm_cache_changed;
        if let Some(tab) = self.tab_mut(&address.tab_id) {
            tab.workspace
                .set_session_id(&address.raw_id, snapshot.session_id.clone());
            tab.workspace
                .set_agent_name(&address.raw_id, snapshot.agent_name.clone());
            if let Some(purpose) = &snapshot.purpose_title {
                tab.workspace
                    .set_purpose_title(&address.raw_id, Some(purpose.clone()));
            }
            if let Some(agent_id) = &snapshot.agent_id {
                tab.workspace
                    .set_agent_id(&address.raw_id, agent_id.clone());
            }
        }
        if let (Some(session_id), Some(agent_id), Some(worktree_path)) = (
            &snapshot.session_id,
            &snapshot.agent_id,
            &snapshot.worktree_path,
        ) {
            self.active_agent_sessions.insert(
                window_id.to_string(),
                ActiveAgentSession {
                    window_id: window_id.to_string(),
                    session_id: session_id.clone(),
                    agent_id: agent_id.clone(),
                    branch_name: snapshot.branch.clone().unwrap_or_default(),
                    display_name: snapshot
                        .display_name
                        .clone()
                        .unwrap_or_else(|| agent_id.clone()),
                    worktree_path: worktree_path.clone(),
                    agent_project_root: context.project_root.to_string_lossy().into_owned(),
                    runtime_target: snapshot
                        .runtime_target
                        .or_else(|| session.as_ref().map(|session| session.runtime_target))
                        .unwrap_or(gwt_agent::LaunchRuntimeTarget::Host),
                    tab_id: context.tab_id.clone(),
                },
            );
        }
        if let Some(session_id) = snapshot.session_id.as_ref() {
            self.launch_wizard_cache
                .record_prepared_session(session_id, session);
        }
        let status_revision = self
            .runtimes
            .get(window_id)
            .map(|runtime| runtime.status_revision)
            .unwrap_or_default();
        let connection_id = self
            .project_state(context)
            .map(|state| state.project_owner_connection_id);
        let discard_input = self.runtimes.get(window_id).is_some_and(|runtime| {
            runtime.input_delivery_pending()
                && (runtime.owner_pane_id != snapshot.id
                    || runtime.incarnation != snapshot.incarnation
                    || runtime.owner_identity != identity
                    || runtime
                        .input_in_flight
                        .is_some_and(|(connection, _)| Some(connection) != connection_id))
        });
        let discarded_input = if discard_input {
            self.discard_pending_remote_input(
                window_id,
                "Queued input was discarded because the pane owner changed. Retype it.",
            )
        } else {
            Vec::new()
        };
        let composer_hint = self
            .runtimes
            .get_mut(window_id)
            .filter(|runtime| {
                runtime.owner_pane_id == snapshot.id
                    && runtime.incarnation == snapshot.incarnation
                    && runtime.owner_identity == identity
            })
            .map(|runtime| {
                let preserve_input = runtime
                    .input_in_flight
                    .is_none_or(|(connection, _)| Some(connection) == connection_id);
                (
                    runtime.has_unsent_user_input.clone(),
                    runtime.input_observation,
                    runtime.last_human_input_at,
                    if preserve_input {
                        (
                            runtime.input_in_flight.take(),
                            runtime.input_in_flight_reply.take(),
                        )
                    } else {
                        (None, None)
                    },
                    if preserve_input {
                        std::mem::take(&mut runtime.pending_input_commands)
                    } else {
                        Default::default()
                    },
                )
            });
        // These commands have never left the GUI. Keep them across owner
        // replacement; the retry path checks the exact pane incarnation.
        let pending_owner_commands = self
            .runtimes
            .get_mut(window_id)
            .map(|runtime| std::mem::take(&mut runtime.pending_owner_commands))
            .unwrap_or_default();
        let terminal_delivery = keep_terminal.then(|| {
            let previous = self
                .runtimes
                .get_mut(window_id)
                .expect("matched inventory pane");
            (
                previous.pending_snapshot.take(),
                previous.has_final_snapshot,
            )
        });
        let mut runtime = WindowRuntime::remote(
            snapshot.id.clone(),
            snapshot.incarnation,
            snapshot.started_at_ms,
            client,
            identity,
        );
        runtime.pending_owner_commands = pending_owner_commands;
        if let Some((hint, observation, last_human_input_at, input_in_flight, pending)) =
            composer_hint
        {
            runtime.has_unsent_user_input = hint;
            runtime.input_observation = observation;
            runtime.last_human_input_at = last_human_input_at;
            (runtime.input_in_flight, runtime.input_in_flight_reply) = input_in_flight;
            runtime.pending_input_commands = pending;
        }
        runtime.status_revision = status_revision;
        runtime.child_pid = snapshot.child_pid;
        runtime.screen = snapshot.screen;
        runtime.screen_ansi = snapshot.screen_ansi;
        runtime.screen_seq = snapshot.screen_seq;
        runtime.has_unsent_user_input.store(
            snapshot.has_unsent_user_input || runtime.input_delivery_pending(),
            std::sync::atomic::Ordering::Release,
        );
        runtime.output_seq = snapshot.screen_seq;
        runtime.observe_input(snapshot.input_observation);
        runtime.raw_status = snapshot.raw_status;
        runtime.status = snapshot.status;
        runtime.detail = snapshot
            .detail
            .clone()
            .or_else(|| snapshot.closing.then(|| "Shutdown is in progress".into()));
        runtime.exit_confirmed = snapshot.exit_confirmed;
        runtime.exit_code = snapshot.exit_code;
        if let Some((pending_snapshot, has_final_snapshot)) = terminal_delivery {
            runtime.pending_snapshot = pending_snapshot;
            runtime.has_final_snapshot = has_final_snapshot;
        }
        let terminal = (!keep_terminal).then(|| BackendEvent::TerminalSnapshot {
            id: window_id.to_string(),
            data_base64: base64::engine::general_purpose::STANDARD.encode(&runtime.screen_ansi),
        });
        let detail = runtime.detail.clone();
        self.runtimes.insert(window_id.to_string(), runtime);
        let status_events = self.apply_owner_status_projection(window_id, snapshot.status, detail);
        if had_unsent_input && !self.pane_has_unsent_user_input(window_id) {
            self.flush_pending_pm_wake(window_id);
        }
        self.invalidate_project_snapshots(&context.project_root);
        let mut events = vec![self.workspace_state_broadcast(context)];
        if let Some(terminal) = terminal {
            events.push(
                OutboundEvent::project(context.project_key.clone(), terminal)
                    .with_terminal_stream_seq(Some(snapshot.screen_seq)),
            );
        }
        events.extend(status_events);
        events.extend(discarded_input);
        if !keep_terminal {
            events.extend(self.request_owner_snapshot(window_id, None));
        }
        if activity_changed {
            self.invalidate_workspace_projection_patch(&context.tab_id);
            events.extend(self.active_work_projection_broadcast_for_tab(&context.tab_id));
        }
        events.extend(self.retry_remote_runtime_commands(window_id, Instant::now()));
        events
    }

    fn queue_owner_inventory(
        &self,
        context: &ProjectContext,
        connection_id: Option<u64>,
        focus_owner_pane: Option<String>,
        continue_request: Option<(String, String, String)>,
    ) -> Vec<OutboundEvent> {
        // Issue #8121: coalesce plain inventory requests per project.
        // Focus and continue requests carry caller-visible work and always
        // run; plain refresh requests collapse into at most one re-run, so
        // an Invalidated storm cannot fan out into one runtime, connection,
        // and full pane listing per event.
        let coalesce = focus_owner_pane.is_none() && continue_request.is_none();
        if coalesce {
            if let Some(state) = self.project_state(context) {
                if state.owner_inventory_inflight.get() {
                    state.owner_inventory_rerun.set(true);
                    return Vec::new();
                }
                state.owner_inventory_inflight.set(true);
            }
        }
        let status_revisions = self
            .runtimes
            .values()
            .map(|runtime| {
                (
                    runtime.owner_pane_id.clone(),
                    runtime.incarnation,
                    runtime.status_revision,
                    runtime.owner_identity.clone(),
                )
            })
            .collect::<Vec<_>>();
        let context = context.clone();
        let supervisor = Arc::clone(&self.daemon_supervisor);
        let sessions_dir = self.sessions_dir.clone();
        let session_cache = self.launch_wizard_cache.clone();
        let proxy = self.proxy.clone();
        let failure_context = context.clone();
        let failure_request = continue_request.clone();
        let first_message = continue_request
            .is_some()
            .then(|| self.launch_first_message.borrow_mut().take())
            .flatten();
        if let Err(error) = self.blocking_tasks.try_spawn(move || {
            let _ = session_cache.sessions();
            let mut captured_client = None;
            let result = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|error| error.to_string())
                .and_then(|executor| {
                    executor.block_on(async {
                        let (client, _gui_presence) =
                            gwt::project_runtime::client::ProjectRuntimeClient::connect_for_gui(
                                context.project_root.clone(),
                                supervisor,
                            )
                            .await?;
                        captured_client = Some(client.clone());
                        if let Some((client_id, operation_id, work_id)) = &continue_request {
                            client
                                .command(
                                    gwt::project_runtime::events::OwnerCommand::ContinueWork {
                                        client_id: client_id.clone(),
                                        operation_id: operation_id.clone(),
                                        work_id: work_id.clone(),
                                    }
                                    .with_first_message(first_message),
                                )
                                .await?;
                        }
                        // Issue #8121: each pane carries its screen; read the
                        // reply straight into the panes instead of copying
                        // every pane out of a generic value.
                        #[derive(serde::Deserialize)]
                        struct OwnerPaneInventory {
                            #[serde(default)]
                            panes: Option<Vec<RemoteRuntimeSnapshot>>,
                            #[serde(default)]
                            ended: Vec<gwt::project_runtime::events::OwnerEndedPane>,
                        }
                        let inventory: OwnerPaneInventory = client
                            .command_as(gwt::project_runtime::events::OwnerCommand::ListPanes)
                            .await?;
                        let panes = inventory
                            .panes
                            .ok_or("owner pane inventory is unavailable")?
                            .into_iter()
                            .map(|snapshot| {
                                let session = read_owner_session(&snapshot, &sessions_dir);
                                (snapshot, session)
                            })
                            .collect::<Vec<_>>();
                        Ok((panes, inventory.ended))
                    })
                });
            let (result, ended) = match result {
                Ok((panes, ended)) => (Ok(panes), ended),
                Err(error) => (Err(error), Vec::new()),
            };
            let pm_prefs = result
                .as_ref()
                .is_ok_and(|panes| panes.iter().any(|(snapshot, _)| snapshot.agent_id.is_some()))
                .then(|| {
                    gwt::pm_registry::load_pm_prefs(
                        &gwt::pm_registry::pm_prefs_path_for_repo_path(&context.project_root),
                    )
                    .map(Arc::new)
                    .map_err(|error| {
                        tracing::warn!(project = %context.project_root.display(), %error, "failed to read PM registration for owner inventory");
                    })
                    .ok()
                })
                .flatten();
            proxy.send(UserEvent::RemoteOwnerInventoryComplete(Box::new(
                RemoteOwnerInventoryComplete {
                    context,
                    connection_id,
                    client: captured_client,
                    focus_owner_pane,
                    status_revisions,
                    continue_request,
                    result,
                    ended,
                    pm_prefs,
                },
            )));
        }) {
            if coalesce {
                // No completion will arrive for a job that never spawned;
                // release the gate so later requests are not coalesced
                // into a re-run that never fires.
                if let Some(state) = self.project_state(&failure_context) {
                    state.owner_inventory_inflight.set(false);
                    state.owner_inventory_rerun.set(false);
                }
            }
            if let Some((client_id, operation_id, work_id)) = failure_request {
                return vec![OutboundEvent::reply(
                    client_id,
                    BackendEvent::ContinueWorkOutcome {
                        operation_id,
                        work_id,
                        outcome: gwt::ContinueWorkOutcomeKind::Failed,
                        message: Some(error.to_string()),
                        error_code: Some("project_owner_unavailable".into()),
                        retryable: true,
                    },
                )];
            }
            tracing::warn!(%error, project_key = %failure_context.project_key, "could not enqueue owner inventory");
        }
        Vec::new()
    }

    pub(crate) fn queue_project_owner_continue(
        &mut self,
        context: &ProjectContext,
        client_id: &str,
        operation_id: String,
        work_id: String,
    ) -> Vec<OutboundEvent> {
        if !self.project_context_is_current(context) {
            return Vec::new();
        }
        self.queue_owner_inventory(
            context,
            None,
            None,
            Some((client_id.to_string(), operation_id, work_id)),
        )
    }

    fn owner_inventory_matches(
        &self,
        window_id: &str,
        snapshot: &RemoteRuntimeSnapshot,
        session: Option<&gwt_agent::Session>,
    ) -> bool {
        let Some(runtime) = self.runtimes.get(window_id) else {
            return false;
        };
        let window = self
            .window_lookup
            .get(window_id)
            .and_then(|address| self.tab(&address.tab_id)?.workspace.window(&address.raw_id));
        let input = |observation: gwt::project_runtime::events::OwnerInputObservation| {
            (observation.revision, observation.has_unsent_user_input)
        };
        // Elapsed time in an input observation grows on every read; its
        // revision identifies the input activity affecting the projection.
        runtime.started_at_ms == snapshot.started_at_ms
            && runtime.child_pid == snapshot.child_pid
            && runtime.raw_status == snapshot.raw_status
            && runtime.status == snapshot.status
            && runtime.detail.as_deref()
                == snapshot
                    .detail
                    .as_deref()
                    .or_else(|| snapshot.closing.then_some("Shutdown is in progress"))
            && runtime.exit_confirmed == snapshot.exit_confirmed
            && runtime.exit_code == snapshot.exit_code
            && runtime.input_observation.map(input) == snapshot.input_observation.map(input)
            && runtime
                .has_unsent_user_input
                .load(std::sync::atomic::Ordering::Acquire)
                == (snapshot.has_unsent_user_input || runtime.input_delivery_pending())
            && window.is_some_and(|window| {
                window.session_id == snapshot.session_id
                    && window.agent_name == snapshot.agent_name
                    && snapshot
                        .agent_id
                        .as_ref()
                        .is_none_or(|id| window.agent_id.as_ref() == Some(id))
                    && snapshot
                        .purpose_title
                        .as_ref()
                        .is_none_or(|title| window.purpose_title.as_ref() == Some(title))
            })
            && match (
                &snapshot.session_id,
                &snapshot.agent_id,
                &snapshot.worktree_path,
            ) {
                (Some(session_id), Some(agent_id), Some(worktree)) => self
                    .active_agent_sessions
                    .get(window_id)
                    .is_some_and(|active| {
                        &active.session_id == session_id
                            && &active.agent_id == agent_id
                            && &active.worktree_path == worktree
                            && active.branch_name == snapshot.branch.as_deref().unwrap_or_default()
                            && active.display_name
                                == snapshot.display_name.as_ref().unwrap_or(agent_id).as_str()
                            && active.runtime_target
                                == snapshot
                                    .runtime_target
                                    .or_else(|| session.map(|session| session.runtime_target))
                                    .unwrap_or(gwt_agent::LaunchRuntimeTarget::Host)
                    }),
                _ => true,
            }
    }

    /// Issue #8121: mark the project's owner inventory as finished and, if
    /// a plain request was coalesced while it ran, re-run exactly one
    /// inventory. Called on every terminal path of the completion handler
    /// except the GuiSlice re-send, which continues the same inventory.
    fn finish_owner_inventory(
        &mut self,
        context: &ProjectContext,
        connection_id: Option<u64>,
    ) -> Vec<OutboundEvent> {
        let (rerun, current_connection_id) = match self.project_state_mut(context) {
            Some(state) => {
                state.owner_inventory_inflight.set(false);
                (
                    state.owner_inventory_rerun.replace(false),
                    state.project_owner_connection_id,
                )
            }
            None => (false, 0),
        };
        if rerun {
            // The coalesced request may have named a newer owner connection
            // than the run that just finished (e.g. health recovery arrived
            // while an inventory for the stale connection was in flight).
            // Re-run against the connection the project currently accepts;
            // reusing the finished run's connection id would make the
            // re-run's completion fail the currency check and be discarded,
            // losing the refresh entirely.
            let rerun_connection = Some(current_connection_id)
                .filter(|id| *id > 0)
                .or(connection_id);
            self.queue_owner_inventory(context, rerun_connection, None, None)
        } else {
            Vec::new()
        }
    }

    pub(crate) fn handle_remote_owner_inventory_complete(
        &mut self,
        completion: RemoteOwnerInventoryComplete,
    ) -> Vec<OutboundEvent> {
        let RemoteOwnerInventoryComplete {
            context,
            connection_id,
            client,
            focus_owner_pane,
            status_revisions,
            continue_request,
            result,
            ended,
            pm_prefs,
        } = completion;
        if !self.project_context_is_current(&context) {
            return self.finish_owner_inventory(&context, connection_id);
        }
        let mut panes = match result {
            Ok(panes) => panes,
            Err(error) => {
                let mut events: Vec<OutboundEvent> = continue_request
                    .map(|(client_id, operation_id, work_id)| {
                        OutboundEvent::reply(
                            client_id,
                            BackendEvent::ContinueWorkOutcome {
                                operation_id,
                                work_id,
                                outcome: gwt::ContinueWorkOutcomeKind::Failed,
                                message: Some(error),
                                error_code: Some("project_owner_unavailable".into()),
                                retryable: true,
                            },
                        )
                    })
                    .into_iter()
                    .collect();
                events.extend(self.finish_owner_inventory(&context, connection_id));
                return events;
            }
        };
        let Some(client) = client else {
            return self.finish_owner_inventory(&context, connection_id);
        };
        let Some(identity) = client.identity().cloned() else {
            return self.finish_owner_inventory(&context, connection_id);
        };
        if let Some(connection_id) = connection_id {
            if !self.project_owner_event_is_current(&context, connection_id, &identity) {
                return self.finish_owner_inventory(&context, Some(connection_id));
            }
        } else if self
            .project_state(&context)
            .and_then(|state| state.project_owner_identity.as_ref())
            .is_some_and(|accepted| accepted != &identity)
        {
            return self.finish_owner_inventory(&context, connection_id);
        }
        let mut events = Vec::new();
        let mut budget = GuiSliceBudget::production();
        panes.reverse();
        while let Some((mut snapshot, session)) = panes.pop() {
            if !budget.allow_another() {
                panes.push((snapshot, session));
                panes.reverse();
                self.proxy
                    .send(UserEvent::RemoteOwnerInventoryComplete(Box::new(
                        RemoteOwnerInventoryComplete {
                            context,
                            connection_id,
                            client: Some(client),
                            focus_owner_pane,
                            status_revisions,
                            continue_request,
                            result: Ok(panes),
                            ended,
                            pm_prefs,
                        },
                    )));
                return events;
            }
            budget.record();
            let captured = status_revisions.iter().any(|(id, incarnation, _, owner)| {
                id == &snapshot.id && *incarnation == snapshot.incarnation && owner == &identity
            });
            let is_closed = self
                .runtimes
                .values()
                .find(|runtime| {
                    runtime.owner_pane_id == snapshot.id
                        && runtime.incarnation == snapshot.incarnation
                        && runtime.owner_identity == identity
                })
                .map(|runtime| runtime.closed);
            if is_closed.unwrap_or(captured) {
                // This exact owner projection was removed, or its pane ended,
                // after the inventory request began.
                continue;
            }
            if snapshot.agent_id.is_some()
                && (snapshot.session_id.is_none()
                    || snapshot
                        .agent_name
                        .as_deref()
                        .is_none_or(|name| name.trim().is_empty()))
            {
                continue;
            }
            let owner_id = snapshot.id.clone();
            let window_id = self
                .runtimes
                .iter()
                .find(|(id, runtime)| {
                    runtime.owner_pane_id == owner_id
                        && self.project_key_for_window(id) == Some(&context.project_key)
                })
                .map(|(id, _)| id.clone());
            let window_id = window_id
                .or_else(|| {
                    self.pending_launch_completions
                        .iter()
                        .find(|(_, pending)| {
                            pending.owner_pane_id == owner_id
                                && pending.context.as_ref() == Some(&context)
                                && pending.current.load(std::sync::atomic::Ordering::Acquire)
                        })
                        .map(|(id, _)| id.clone())
                })
                .or_else(|| {
                    let session_id = snapshot.session_id.as_ref()?;
                    self.tab(&context.tab_id)?
                        .workspace
                        .persisted()
                        .windows
                        .iter()
                        .find(|window| window.session_id.as_ref() == Some(session_id))
                        .map(|window| combined_window_id(&context.tab_id, &window.id))
                });
            let window_id = match window_id {
                Some(id) => id,
                None => {
                    let preset = if snapshot.agent_id.is_some() {
                        WindowPreset::Agent
                    } else {
                        WindowPreset::Shell
                    };
                    let Some(tab) = self.tab_mut(&context.tab_id) else {
                        continue;
                    };
                    let window = match snapshot.display_name.as_ref() {
                        Some(title) => {
                            tab.workspace
                                .add_window_with_title(preset, title.clone(), true)
                        }
                        None => tab.workspace.add_window(preset),
                    };
                    self.register_window(&context.tab_id, &window.id);
                    combined_window_id(&context.tab_id, &window.id)
                }
            };
            if let Some(runtime) = self.runtimes.get(&window_id).filter(|runtime| {
                runtime.owner_identity == identity && runtime.incarnation == snapshot.incarnation
            }) {
                if snapshot.screen_seq < runtime.screen_seq.max(runtime.output_seq) {
                    continue;
                }
                let captured = status_revisions
                    .iter()
                    .find(|(id, incarnation, _, owner)| {
                        id == &owner_id
                            && *incarnation == snapshot.incarnation
                            && owner == &identity
                    })
                    .map(|(_, _, revision, _)| *revision);
                if captured != Some(runtime.status_revision) {
                    snapshot.raw_status = runtime.raw_status;
                    snapshot.status = runtime.status;
                    snapshot.detail = runtime.detail.clone();
                    snapshot.exit_confirmed = runtime.exit_confirmed;
                    snapshot.exit_code = runtime.exit_code;
                }
            }
            let activity = pm_prefs.as_ref().and_then(|prefs| {
                gwt::pm_activity::for_window(
                    prefs,
                    snapshot.session_id.as_deref(),
                    Some(snapshot.started_at_ms),
                    gwt::pm_activity::pm_wake_stalled(&context.project_root),
                )
            });
            let connection_id = self
                .project_state(&context)
                .map(|state| state.project_owner_connection_id);
            let projection = connection_id.map(|connection_id| (connection_id, activity));
            let pm_matches = snapshot.agent_id.is_none()
                || pm_prefs.as_ref().is_some_and(|prefs| {
                    self.pm_session_for_root(&context.project_root)
                        .map(String::as_str)
                        == prefs
                            .registration
                            .as_ref()
                            .map(|registration| registration.session_id.as_str())
                });
            let keep_terminal = self.runtimes.get(&window_id).is_some_and(|runtime| {
                runtime.owner_pane_id == owner_id
                    && runtime.owner_identity == identity
                    && runtime.incarnation == snapshot.incarnation
                    && connection_id.is_some()
                    && runtime.inventory_projection.map(|(id, _)| id) == connection_id
                    && runtime.screen_seq == snapshot.screen_seq
                    && runtime.output_seq == snapshot.screen_seq
                    && runtime.screen == snapshot.screen
                    && runtime.screen_ansi == snapshot.screen_ansi
            });
            let unchanged = keep_terminal
                && pm_matches
                && self
                    .runtimes
                    .get(&window_id)
                    .and_then(|runtime| runtime.inventory_projection)
                    == projection
                && self.owner_inventory_matches(&window_id, &snapshot, session.as_ref());
            if unchanged {
                if let Some(session_id) = snapshot.session_id.as_ref() {
                    self.launch_wizard_cache
                        .record_prepared_session(session_id, session);
                }
                events.extend(self.retry_remote_runtime_commands(&window_id, Instant::now()));
            } else {
                events.extend(self.apply_remote_owner_projection(
                    &context,
                    &window_id,
                    client.clone(),
                    snapshot,
                    session,
                    keep_terminal,
                ));
                if let Some(runtime) = self.runtimes.get_mut(&window_id) {
                    runtime.inventory_projection = projection;
                }
            }
            if focus_owner_pane.as_deref() == Some(owner_id.as_str()) {
                events.extend(self.focus_window_events(&window_id));
            }
        }
        events.extend(self.take_up_missed_ends(&context, &identity, ended));
        events.extend(self.running_seats_are_known(&context));
        events.extend(self.finish_owner_inventory(&context, connection_id));
        events
    }

    /// A pane that ends right after a start, before gwt is connected to its
    /// owner, says so to nobody. The owner keeps what it said, so the window
    /// does not look alive for good and a lost Project Manager is replaced.
    fn take_up_missed_ends(
        &mut self,
        context: &ProjectContext,
        identity: &gwt::daemon_subscriber::ProjectOwnerIdentity,
        ended: Vec<gwt::project_runtime::events::OwnerEndedPane>,
    ) -> Vec<OutboundEvent> {
        let mut events = Vec::new();
        for pane in ended {
            let is_missed = self
                .window_id_for_owner_pane(context, identity, &pane.id, pane.incarnation)
                .is_some_and(|window| !self.runtimes[&window].closed);
            let Some(connection) = self
                .project_state(context)
                .map(|state| state.project_owner_connection_id)
                .filter(|_| is_missed)
            else {
                continue;
            };
            tracing::info!(project_key = %context.project_key, pane_id = %pane.id,
                incarnation = pane.incarnation, "a pane ended while gwt was not connected to its owner");
            for event in pane.events {
                events
                    .extend(self.handle_project_owner_event(context, connection, identity, event));
            }
        }
        events
    }
}

impl AppRuntime {
    /// The project owner was replaced while a window was starting. No later
    /// answer names this launch, so settle the window here. It keeps the
    /// session id, which lets the inventory give the pane back when the new
    /// owner does hold it.
    fn owner_replaced_during_launch_events(
        &mut self,
        context: &ProjectContext,
        window_id: &str,
        session_id: Option<String>,
        session: Option<gwt_agent::Session>,
    ) -> Vec<OutboundEvent> {
        let accepted = self
            .project_state(context)
            .and_then(|state| state.project_owner_identity.as_ref());
        if self
            .runtimes
            .get(window_id)
            .is_some_and(|runtime| Some(&runtime.owner_identity) == accepted)
        {
            // The inventory of the new owner already holds this window.
            return Vec::new();
        }
        tracing::warn!(%window_id, "project owner changed during a launch");
        let mut events = self.apply_owner_terminal_launch_projection(
            context,
            window_id,
            session_id,
            session,
            WindowProcessStatus::Error,
            Some(OWNER_REPLACED_DURING_LAUNCH.into()),
        );
        events.extend(self.queue_owner_inventory(context, None, None, None));
        events
    }
}

const OWNER_REPLACED_DURING_LAUNCH: &str =
    "The project's background process was replaced while this window was starting. Start the window again.";

fn monitor_stale_retry_delay() -> Duration {
    Duration::from_secs(gwt::project_runtime::installation::MONITOR_STALE_RETRY_SECS)
}
