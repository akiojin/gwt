//! Daemon-side event hub used by Phase H1+ runtime ownership migration.
//!
//! [`BroadcastHub`] keeps a `tokio::sync::broadcast` channel per logical
//! event channel ("board", "runtime-status", ...). When a per-connection
//! handler observes a [`gwt_core::daemon::ClientFrame::Subscribe`], it asks
//! the hub for a receiver. Daemon-side code paths (Board projection writer,
//! runtime status aggregator, hook event router) call
//! [`BroadcastHub::publish`] to fan a single payload out to all subscribers.
//! Issues controls are commands rather than notifications, so they use
//! a separate single-worker queue. A bounded admission semaphore covers both
//! queued and in-flight commands; acceptance alone is not an ACK. Each caller
//! receives a completion receipt that resolves only after the worker commits
//! the corresponding durable transaction or rejects it explicitly.
//!
//! The notification registry remains one mutex around a `HashMap<String,
//! broadcast::Sender<DaemonFrame>>`; the single-consumer control queue is an
//! independent field. Phase H1 wired the Board projection writer through
//! `daemon_publisher::publish_event` to `BroadcastHub::publish("board", ...)`.
//! Phase H2-H4 layer `runtime-output` / `runtime-status` / `runtime-hook` /
//! `launch-complete` notifications onto that broadcast primitive without
//! changing the control queue's lossless contract.

use std::{
    collections::{HashMap, VecDeque},
    sync::{
        atomic::{AtomicU64, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use gwt_core::daemon::DaemonFrame;
use serde_json::Value;
use tokio::sync::{broadcast, mpsc, oneshot, watch, OwnedSemaphorePermit, Semaphore};

/// Default per-channel capacity. 64 is enough headroom for a burst of
/// Board projection events without forcing slow subscribers to drop
/// frames (subscribers that do fall behind get a `RecvError::Lagged`).
pub(super) const DEFAULT_CHANNEL_CAPACITY: usize = 64;

/// Issues controls are commands whose daemon ACK confirms the exact
/// control transaction was durably committed. Keep them off the lossy
/// broadcast rings.
const ISSUE_MONITOR_CONTROL_CAPACITY: usize = 64;

struct IssueMonitorControlQueue {
    sender: mpsc::Sender<IssueMonitorControlRequest>,
    receiver: Mutex<Option<mpsc::Receiver<IssueMonitorControlRequest>>>,
    state: watch::Sender<IssueMonitorControlState>,
    admission: Arc<Semaphore>,
}

impl IssueMonitorControlQueue {
    fn new() -> Self {
        let (sender, receiver) = mpsc::channel(ISSUE_MONITOR_CONTROL_CAPACITY);
        Self {
            sender,
            receiver: Mutex::new(Some(receiver)),
            state: watch::channel(IssueMonitorControlState::Starting).0,
            admission: Arc::new(Semaphore::new(ISSUE_MONITOR_CONTROL_CAPACITY)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IssueMonitorControlState {
    Starting,
    Ready,
    RecoveryBlocked,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IssueMonitorControlQueueError {
    RecoveryBlocked,
    Closed,
    Rejected,
    ConfigConflict,
    WaitNotLaunched,
    WaitCapExpired,
    ScanAlreadyInFlight,
    Busy,
}

impl IssueMonitorControlQueueError {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::RecoveryBlocked => {
                crate::runtime_daemon_events::ISSUE_MONITOR_CONTROL_RECOVERY_BLOCKED_ERROR
            }
            Self::Closed => crate::runtime_daemon_events::ISSUE_MONITOR_CONTROL_CLOSED_ERROR,
            Self::Rejected => crate::runtime_daemon_events::ISSUE_MONITOR_CONTROL_REJECTED_ERROR,
            Self::ConfigConflict => crate::issue_monitor::ISSUE_MONITOR_CONFIG_CONFLICT_ERROR,
            Self::WaitNotLaunched => {
                "Issues control rejected before commit: reason=not_launched; no durable launch owns this issue; inspect issue.monitor.status and declare the wait from the actual launch context"
            }
            Self::WaitCapExpired => crate::runtime_daemon_events::ISSUE_MONITOR_WAIT_CAP_EXPIRED_ERROR,
            Self::ScanAlreadyInFlight => crate::runtime_daemon_events::ISSUE_MONITOR_CONTROL_SCAN_ALREADY_IN_FLIGHT_ERROR,
            Self::Busy => crate::runtime_daemon_events::ISSUE_MONITOR_CONTROL_BUSY_ERROR,
        }
    }
}

pub(crate) struct IssueMonitorControlCompletion {
    sender: Option<oneshot::Sender<Result<(), IssueMonitorControlQueueError>>>,
    _admission: OwnedSemaphorePermit,
    receipt_id: Option<uuid::Uuid>,
    committed_receipts: Arc<Mutex<VecDeque<uuid::Uuid>>>,
}

impl IssueMonitorControlCompletion {
    pub(crate) fn record_durable_commit(&self) {
        if let Some(id) = self.receipt_id {
            let mut receipts = self
                .committed_receipts
                .lock()
                .expect("Issues receipts mutex poisoned");
            if receipts.len() == ISSUE_MONITOR_CONTROL_CAPACITY {
                receipts.pop_front();
            }
            receipts.push_back(id);
        }
    }

    pub(crate) fn commit(mut self) {
        if let Some(sender) = self.sender.take() {
            let _ = sender.send(Ok(()));
        }
    }

    pub(crate) fn reject(mut self, error: IssueMonitorControlQueueError) {
        if let Some(sender) = self.sender.take() {
            let _ = sender.send(Err(error));
        }
    }
}

pub(crate) struct IssueMonitorControlRequest {
    frame: DaemonFrame,
    completion: IssueMonitorControlCompletion,
    /// When the daemon took the control from its connection (Issue #7758).
    accepted_at: Instant,
}

/// Connection-bound proof that one GUI subscriber can materialize Issue
/// Monitor deliveries. Dropping the guard revokes presence even when ordinary
/// observers remain subscribed to the same broadcast channels.
pub(crate) struct IssueMonitorMaterializerLease {
    count: Arc<AtomicUsize>,
}

impl Drop for IssueMonitorMaterializerLease {
    fn drop(&mut self) {
        self.count.fetch_sub(1, Ordering::SeqCst);
    }
}

/// How long a dropped GUI window subscriber still counts as an open window.
/// The subscriber retries within 5s, so this covers that gap without treating
/// a closed window as open for the rest of the scan.
pub(crate) const GUI_WINDOW_RECONNECT_GRACE: Duration = Duration::from_secs(15);

/// Connection-bound proof that the GUI project window is attached. It does
/// not authorize Issues materialization.
pub(crate) struct GuiWindowLease {
    count: Arc<AtomicUsize>,
    detached_at: Arc<Mutex<Option<Instant>>>,
}

impl Drop for GuiWindowLease {
    fn drop(&mut self) {
        // Readers that observe zero windows must wait until the reconnect
        // grace timestamp is published before deciding the window is closed.
        let mut detached_at = self
            .detached_at
            .lock()
            .expect("GUI window detach mutex poisoned");
        let previous = self.count.fetch_sub(1, Ordering::SeqCst);
        if previous == 1 {
            *detached_at = Some(Instant::now());
        }
    }
}

impl IssueMonitorControlRequest {
    #[cfg(test)]
    pub(crate) fn frame(&self) -> &DaemonFrame {
        &self.frame
    }

    pub(crate) fn accepted_at(&self) -> Instant {
        self.accepted_at
    }

    pub(crate) fn into_parts(self) -> (DaemonFrame, IssueMonitorControlCompletion) {
        (self.frame, self.completion)
    }

    #[cfg(test)]
    pub(crate) fn commit(self) {
        self.completion.commit();
    }

    #[cfg(test)]
    fn reject_closed(self) {
        self.completion
            .reject(IssueMonitorControlQueueError::Closed);
    }
}

/// Runtime notification registry plus the dedicated Issues command
/// queue, shared by all per-connection tasks.
///
/// Cheap to clone via [`Arc`] — internal mutation is guarded by a
/// single short-lived [`Mutex`]. Channels are created on-demand the
/// first time `subscribe` or `publish` references them.
#[derive(Clone)]
pub struct BroadcastHub {
    channels: Arc<Mutex<HashMap<String, broadcast::Sender<DaemonFrame>>>>,
    issue_monitor_controls: Arc<IssueMonitorControlQueue>,
    issue_monitor_status: Arc<Mutex<Option<Value>>>,
    committed_issue_monitor_receipts: Arc<Mutex<VecDeque<uuid::Uuid>>>,
    issue_monitor_materializers: Arc<AtomicUsize>,
    gui_windows: Arc<AtomicUsize>,
    gui_window_detached_at: Arc<Mutex<Option<Instant>>>,
    /// Counts `subscribe` calls: a publisher that skips a repeat reads it to
    /// learn that a receiver arrived after the frame it would be repeating.
    subscriptions: Arc<AtomicU64>,
    issue_monitor_inbox_sent: Arc<Mutex<Option<IssueMonitorInboxSent>>>,
    issue_monitor_status_sent: Arc<Mutex<Option<IssueMonitorStatusSent>>>,
}

/// The last Issues inbox published and what has happened to it since.
struct IssueMonitorInboxSent {
    inbox: Value,
    subscriptions: u64,
    repeats_skipped: u32,
}

/// An unchanged Issues inbox is still republished after this many skipped
/// publications. The hub has no replay buffer, so this repeat is what a
/// receiver that lagged past the last inbox frame recovers from.
pub(crate) const ISSUE_MONITOR_INBOX_REPEATS_SKIPPED: u32 = 11;

/// The last Issues status published, without its host measurements.
struct IssueMonitorStatusSent {
    status: Value,
    subscriptions: u64,
    repeats_skipped: u32,
}

/// An unchanged Issues status is still republished after this many skipped
/// five-second ticks. It carries the renewed host measurements, whose own
/// lifetime is thirty seconds, and is what a lagged receiver recovers from.
pub(crate) const ISSUE_MONITOR_STATUS_REPEATS_SKIPPED: u32 = 2;

/// The status without the host measurements that change on every sample: what
/// they decide stays, so a changed limit or throttle is a changed status.
fn issue_monitor_status_decisions(status: &Value) -> Value {
    let mut status = status.clone();
    if let Some(capacity) = status.get_mut("agent_capacity") {
        *capacity = serde_json::json!([
            capacity.get("measurement_complete"),
            capacity.get("recommended_worker_limit"),
            capacity.get("limiting_constraint"),
        ]);
    }
    if let Some(budget) = status
        .get_mut("github_budget")
        .and_then(Value::as_object_mut)
    {
        for resource in budget.values_mut() {
            *resource = serde_json::json!([
                resource.get("throttled"),
                resource.get("backoff_until"),
                resource.get("consecutive_refusals"),
            ]);
        }
    }
    status
}

impl Default for BroadcastHub {
    fn default() -> Self {
        Self {
            channels: Arc::new(Mutex::new(HashMap::new())),
            issue_monitor_controls: Arc::new(IssueMonitorControlQueue::new()),
            issue_monitor_status: Arc::new(Mutex::new(None)),
            committed_issue_monitor_receipts: Arc::new(Mutex::new(VecDeque::new())),
            issue_monitor_materializers: Arc::new(AtomicUsize::new(0)),
            gui_windows: Arc::new(AtomicUsize::new(0)),
            gui_window_detached_at: Arc::new(Mutex::new(None)),
            subscriptions: Arc::new(AtomicU64::new(0)),
            issue_monitor_inbox_sent: Arc::new(Mutex::new(None)),
            issue_monitor_status_sent: Arc::new(Mutex::new(None)),
        }
    }
}

impl BroadcastHub {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Return a subscriber receiver for `channel`, creating the channel
    /// if it does not exist yet.
    pub(crate) fn subscribe(&self, channel: &str) -> broadcast::Receiver<DaemonFrame> {
        let mut guard = self.channels.lock().expect("BroadcastHub mutex poisoned");
        let sender = guard
            .entry(channel.to_string())
            .or_insert_with(|| broadcast::channel(DEFAULT_CHANNEL_CAPACITY).0);
        self.subscriptions.fetch_add(1, Ordering::SeqCst);
        sender.subscribe()
    }

    /// Whether this Issues inbox has to be published. The inbox carries every
    /// queued Issue with its body, and a monitor at rest produces the same one
    /// on every tick. It is due when it differs from the last one published,
    /// when a receiver subscribed since, and once every
    /// `ISSUE_MONITOR_INBOX_REPEATS_SKIPPED` skipped repeats.
    pub(crate) fn issue_monitor_inbox_is_due(&self, inbox: &Value) -> bool {
        let subscriptions = self.subscriptions.load(Ordering::SeqCst);
        let mut sent = self
            .issue_monitor_inbox_sent
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(sent) = sent.as_mut().filter(|sent| {
            sent.subscriptions == subscriptions
                && sent.repeats_skipped < ISSUE_MONITOR_INBOX_REPEATS_SKIPPED
                && sent.inbox == *inbox
        }) {
            sent.repeats_skipped += 1;
            return false;
        }
        *sent = Some(IssueMonitorInboxSent {
            inbox: inbox.clone(),
            subscriptions,
            repeats_skipped: 0,
        });
        true
    }

    /// Record an Issues status that is about to be published, and say whether
    /// a periodic repeat of it would tell a receiver anything. It is due when
    /// a decision in it changed, when a receiver subscribed since, and once
    /// every `ISSUE_MONITOR_STATUS_REPEATS_SKIPPED` skipped repeats. A status
    /// that is published whatever the answer passes `periodic` as false.
    pub(crate) fn issue_monitor_status_is_due(&self, status: &Value, periodic: bool) -> bool {
        let status = issue_monitor_status_decisions(status);
        let subscriptions = self.subscriptions.load(Ordering::SeqCst);
        let mut sent = self
            .issue_monitor_status_sent
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(sent) = sent.as_mut().filter(|sent| {
            periodic
                && sent.subscriptions == subscriptions
                && sent.repeats_skipped < ISSUE_MONITOR_STATUS_REPEATS_SKIPPED
                && sent.status == status
        }) {
            sent.repeats_skipped += 1;
            return false;
        }
        *sent = Some(IssueMonitorStatusSent {
            status,
            subscriptions,
            repeats_skipped: 0,
        });
        true
    }

    pub(crate) fn acquire_issue_monitor_materializer(&self) -> IssueMonitorMaterializerLease {
        self.issue_monitor_materializers
            .fetch_add(1, Ordering::SeqCst);
        IssueMonitorMaterializerLease {
            count: Arc::clone(&self.issue_monitor_materializers),
        }
    }

    pub(crate) fn issue_monitor_materializer_connected(&self) -> bool {
        self.issue_monitor_materializer_count() > 0
    }

    pub(crate) fn issue_monitor_materializer_count(&self) -> usize {
        self.issue_monitor_materializers.load(Ordering::SeqCst)
    }

    pub(crate) fn acquire_gui_window(&self) -> GuiWindowLease {
        self.gui_windows.fetch_add(1, Ordering::SeqCst);
        GuiWindowLease {
            count: Arc::clone(&self.gui_windows),
            detached_at: Arc::clone(&self.gui_window_detached_at),
        }
    }

    pub(crate) fn gui_window_count(&self) -> usize {
        self.gui_windows.load(Ordering::SeqCst)
    }

    /// The project window is open when a GUI subscriber is attached, or when
    /// the last one dropped inside [`GUI_WINDOW_RECONNECT_GRACE`].
    pub(crate) fn gui_window_open(&self) -> bool {
        self.gui_window_open_at(Instant::now())
    }

    pub(crate) fn gui_window_open_at(&self, now: Instant) -> bool {
        if self.gui_window_count() > 0 {
            return true;
        }
        self.gui_window_detached_at
            .lock()
            .expect("GUI window detach mutex poisoned")
            .is_some_and(|detached_at| {
                now.saturating_duration_since(detached_at) < GUI_WINDOW_RECONNECT_GRACE
            })
    }

    #[cfg(test)]
    pub(crate) fn set_gui_window_detached_at_for_test(&self, at: Instant) {
        *self
            .gui_window_detached_at
            .lock()
            .expect("GUI window detach mutex poisoned") = Some(at);
    }

    /// Claim the sole lossless Issues control receiver. Until the
    /// worker calls this, publishers fail closed instead of ACKing a command
    /// that no active worker has accepted.
    pub(crate) fn take_issue_monitor_control_receiver(
        &self,
    ) -> Option<mpsc::Receiver<IssueMonitorControlRequest>> {
        // Issue #7483: a startup that only ran out of budget keeps the
        // receiver, so its background retry can still open the lane. A
        // terminal block dropped the receiver and stays blocked.
        if !matches!(
            *self.issue_monitor_controls.state.borrow(),
            IssueMonitorControlState::Starting | IssueMonitorControlState::RecoveryBlocked
        ) {
            return None;
        }
        let receiver = self
            .issue_monitor_controls
            .receiver
            .lock()
            .expect("Issues control receiver mutex poisoned")
            .take()?;
        self.issue_monitor_controls
            .state
            .send_replace(IssueMonitorControlState::Ready);
        Some(receiver)
    }

    pub(crate) fn mark_issue_monitor_control_recovery_blocked(&self) {
        self.issue_monitor_controls
            .receiver
            .lock()
            .expect("Issues control receiver mutex poisoned")
            .take();
        self.issue_monitor_controls
            .state
            .send_replace(IssueMonitorControlState::RecoveryBlocked);
    }

    /// Refuse controls while authority recovery keeps retrying (Issue #7483).
    /// Unlike the terminal block this retains the receiver, so the worker can
    /// still claim it once a later attempt establishes authority.
    pub(crate) fn mark_issue_monitor_control_recovery_retrying(&self) {
        self.issue_monitor_controls
            .state
            .send_replace(IssueMonitorControlState::RecoveryBlocked);
    }

    /// Accept controls again after a running worker's own recovery. A terminal
    /// block and a closed lane stay as they are.
    pub(crate) fn resume_issue_monitor_controls(&self) {
        self.issue_monitor_controls.state.send_if_modified(|state| {
            let resumes = *state == IssueMonitorControlState::RecoveryBlocked;
            if resumes {
                *state = IssueMonitorControlState::Ready;
            }
            resumes
        });
    }

    /// Wait until the worker has claimed the control lane.
    #[cfg(all(test, unix))]
    pub(crate) async fn wait_for_issue_monitor_control_ready(&self) -> bool {
        let mut state = self.issue_monitor_controls.state.subscribe();
        loop {
            match *state.borrow_and_update() {
                IssueMonitorControlState::Ready => return true,
                IssueMonitorControlState::Closed => return false,
                IssueMonitorControlState::Starting | IssueMonitorControlState::RecoveryBlocked => {}
            }
            if state.changed().await.is_err() {
                return false;
            }
        }
    }

    pub(crate) fn close_issue_monitor_controls(&self) {
        self.issue_monitor_controls
            .state
            .send_replace(IssueMonitorControlState::Closed);
        *self
            .issue_monitor_status
            .lock()
            .expect("Issues status mutex poisoned") = None;
    }

    /// Replace the daemon-owned atomic projection consumed by agent status
    /// requests. The worker calls this from the same immutable monitor borrow
    /// used for frontend status/inbox publication.
    pub(crate) fn set_issue_monitor_status(&self, status: Value) {
        *self
            .issue_monitor_status
            .lock()
            .expect("Issues status mutex poisoned") = Some(status);
    }

    /// Read the latest projection from a ready or recovery-blocked worker.
    /// Diagnostics remain readable while the independent control lane stays
    /// fail-closed, so agents can identify the marker preventing recovery.
    pub(crate) fn issue_monitor_status(&self) -> Option<Value> {
        if !matches!(
            *self.issue_monitor_controls.state.borrow(),
            IssueMonitorControlState::Ready | IssueMonitorControlState::RecoveryBlocked
        ) {
            return None;
        }
        self.issue_monitor_status
            .lock()
            .expect("Issues status mutex poisoned")
            .clone()
    }

    /// Wait until worker startup resolves before serving an agent status
    /// request. The daemon socket can accept connections while the Issue
    /// Monitor worker is still loading its durable state; exposing `None` in
    /// that window makes a healthy live daemon look unavailable.
    pub(crate) async fn wait_for_issue_monitor_status(&self) -> Option<Value> {
        let mut state = self.issue_monitor_controls.state.subscribe();
        loop {
            match *state.borrow() {
                IssueMonitorControlState::Starting => {}
                IssueMonitorControlState::Ready | IssueMonitorControlState::RecoveryBlocked => {
                    return self.issue_monitor_status();
                }
                IssueMonitorControlState::Closed => return None,
            }
            if state.changed().await.is_err() {
                return None;
            }
        }
    }

    /// Admit one command and await its durable completion receipt. Successful
    /// return is the ACK boundary: the worker has committed the exact control
    /// transaction. Full admission rejects immediately instead of retaining an
    /// unbounded connection/task waiter outside the mpsc queue.
    pub(crate) async fn publish_issue_monitor_control(
        &self,
        frame: DaemonFrame,
    ) -> Result<(), IssueMonitorControlQueueError> {
        let receipt = self.enqueue_issue_monitor_control(frame).await?;
        receipt
            .await
            .unwrap_or(Err(IssueMonitorControlQueueError::Closed))
    }

    pub(crate) async fn enqueue_issue_monitor_control(
        &self,
        frame: DaemonFrame,
    ) -> Result<
        oneshot::Receiver<Result<(), IssueMonitorControlQueueError>>,
        IssueMonitorControlQueueError,
    > {
        let accepted_at = Instant::now();
        let mut state = self.issue_monitor_controls.state.subscribe();
        match *state.borrow() {
            IssueMonitorControlState::RecoveryBlocked => {
                return Err(IssueMonitorControlQueueError::RecoveryBlocked);
            }
            IssueMonitorControlState::Closed => {
                return Err(IssueMonitorControlQueueError::Closed);
            }
            IssueMonitorControlState::Starting | IssueMonitorControlState::Ready => {}
        }
        let admission = Arc::clone(&self.issue_monitor_controls.admission)
            .try_acquire_owned()
            .map_err(|_| IssueMonitorControlQueueError::Busy)?;
        loop {
            let current = *state.borrow_and_update();
            match current {
                IssueMonitorControlState::Starting => {
                    state
                        .changed()
                        .await
                        .map_err(|_| IssueMonitorControlQueueError::Closed)?;
                }
                IssueMonitorControlState::Ready => break,
                IssueMonitorControlState::RecoveryBlocked => {
                    return Err(IssueMonitorControlQueueError::RecoveryBlocked);
                }
                IssueMonitorControlState::Closed => {
                    return Err(IssueMonitorControlQueueError::Closed);
                }
            }
        }
        let receipt_id = match &frame {
            DaemonFrame::Event { payload, .. } => payload
                .get("ack_receipt_id")
                .and_then(Value::as_str)
                .and_then(|id| uuid::Uuid::try_parse(id).ok()),
            _ => None,
        };
        let (completion, receipt) = oneshot::channel();
        self.issue_monitor_controls
            .sender
            .send(IssueMonitorControlRequest {
                frame,
                completion: IssueMonitorControlCompletion {
                    sender: Some(completion),
                    _admission: admission,
                    receipt_id,
                    committed_receipts: Arc::clone(&self.committed_issue_monitor_receipts),
                },
                accepted_at,
            })
            .await
            .map_err(|_| IssueMonitorControlQueueError::Closed)?;
        Ok(receipt)
    }

    pub(crate) fn has_issue_monitor_control_receipt(&self, id: &str) -> bool {
        uuid::Uuid::try_parse(id).is_ok_and(|id| {
            self.committed_issue_monitor_receipts
                .lock()
                .expect("Issues receipts mutex poisoned")
                .contains(&id)
        })
    }

    /// Publish `frame` to every subscriber currently registered on
    /// `channel`. Returns the number of receivers the frame was queued
    /// for (zero is a successful no-op when nobody is listening).
    ///
    /// Called from `server::handle_connection` when a
    /// `ClientFrame::Publish` arrives, so the daemon fans the payload
    /// out to every subscribed connection on `channel`.
    ///
    /// Critically, the global `channels` mutex is released *before*
    /// `sender.send` runs. `tokio::sync::broadcast::Sender::send`
    /// clones the payload for every subscriber, so retaining the lock
    /// across that call would block unrelated subscribe / publish
    /// activity on other channels for the duration of a (potentially
    /// large) fan-out.
    pub(crate) fn publish(&self, channel: &str, frame: DaemonFrame) -> usize {
        let sender = {
            let guard = self.channels.lock().expect("BroadcastHub mutex poisoned");
            guard.get(channel).cloned()
        };
        match sender {
            Some(sender) => sender.send(frame).unwrap_or(0),
            None => 0,
        }
    }

    /// Number of distinct channels currently tracked. Used by the
    /// daemon's status snapshot frame and by tests.
    pub(crate) fn channel_count(&self) -> usize {
        self.channels
            .lock()
            .expect("BroadcastHub mutex poisoned")
            .len()
    }
}

#[cfg(test)]
mod tests {
    use std::{future::Future, task::Poll, time::Instant};

    use gwt_core::daemon::DaemonFrame;
    use serde_json::json;
    use tokio::sync::broadcast::error::TryRecvError;

    use super::{
        BroadcastHub, IssueMonitorControlQueueError, DEFAULT_CHANNEL_CAPACITY,
        GUI_WINDOW_RECONNECT_GRACE, ISSUE_MONITOR_CONTROL_CAPACITY,
        ISSUE_MONITOR_INBOX_REPEATS_SKIPPED, ISSUE_MONITOR_STATUS_REPEATS_SKIPPED,
    };

    #[test]
    fn an_unchanged_issue_monitor_inbox_is_due_only_for_new_receivers_and_the_bound() {
        let hub = BroadcastHub::new();
        let inbox = json!([{"issue": {"number": 1}}]);
        assert!(hub.issue_monitor_inbox_is_due(&inbox));
        assert!(!hub.issue_monitor_inbox_is_due(&inbox));

        assert!(hub.issue_monitor_inbox_is_due(&json!([{"issue": {"number": 2}}])));
        assert!(hub.issue_monitor_inbox_is_due(&inbox));

        let _late = hub.subscribe("issues");
        assert!(hub.issue_monitor_inbox_is_due(&inbox), "a late receiver");
        for _ in 0..ISSUE_MONITOR_INBOX_REPEATS_SKIPPED {
            assert!(!hub.issue_monitor_inbox_is_due(&inbox));
        }
        assert!(hub.issue_monitor_inbox_is_due(&inbox), "a lagged receiver");
        assert!(!hub.issue_monitor_inbox_is_due(&inbox));
    }

    #[test]
    fn a_periodic_issue_monitor_status_is_due_when_a_decision_changes() {
        let hub = BroadcastHub::new();
        let status = |observed_at: u64, limit: u64, calls: u64, throttled: bool| {
            json!({
                "state": "idle",
                "agent_capacity": {
                    "observed_at": observed_at,
                    "gui_cpu_millicores": observed_at,
                    "measurement_complete": true,
                    "recommended_worker_limit": limit,
                },
                "github_budget": {"core": {
                    "calls_last_minute": calls,
                    "throttled": throttled,
                }},
            })
        };
        assert!(hub.issue_monitor_status_is_due(&status(1, 3, 1, false), true));
        assert!(!hub.issue_monitor_status_is_due(&status(2, 3, 2, false), true));
        assert!(
            hub.issue_monitor_status_is_due(&status(2, 2, 2, false), true),
            "a changed limit"
        );
        assert!(
            hub.issue_monitor_status_is_due(&status(2, 2, 2, true), true),
            "a changed throttle"
        );
        let _late = hub.subscribe("issues");
        assert!(
            hub.issue_monitor_status_is_due(&status(3, 2, 2, true), true),
            "a late receiver"
        );
        for tick in 0..ISSUE_MONITOR_STATUS_REPEATS_SKIPPED {
            let status = status(4 + u64::from(tick), 2, 2, true);
            assert!(!hub.issue_monitor_status_is_due(&status, true));
        }
        assert!(
            hub.issue_monitor_status_is_due(&status(9, 2, 2, true), true),
            "a lagged receiver"
        );
        assert!(
            hub.issue_monitor_status_is_due(&status(9, 2, 2, true), false),
            "a status that is not a periodic repeat"
        );
    }

    #[test]
    fn subscribe_creates_channel_lazily() {
        let hub = BroadcastHub::new();
        assert_eq!(hub.channel_count(), 0);
        let _rx = hub.subscribe("board");
        assert_eq!(hub.channel_count(), 1);
        let _rx2 = hub.subscribe("runtime-status");
        assert_eq!(hub.channel_count(), 2);
        let _rx3 = hub.subscribe("board");
        assert_eq!(
            hub.channel_count(),
            2,
            "second subscribe to existing channel must reuse the sender"
        );
    }

    #[test]
    fn materializer_presence_lease_is_counted_and_released_by_guard_lifetime() {
        let hub = BroadcastHub::new();
        assert!(!hub.issue_monitor_materializer_connected());

        let first = hub.acquire_issue_monitor_materializer();
        assert_eq!(hub.issue_monitor_materializer_count(), 1);
        let second = hub.acquire_issue_monitor_materializer();
        assert_eq!(hub.issue_monitor_materializer_count(), 2);

        drop(first);
        assert!(hub.issue_monitor_materializer_connected());
        assert_eq!(hub.issue_monitor_materializer_count(), 1);
        drop(second);
        assert!(!hub.issue_monitor_materializer_connected());
        assert_eq!(hub.issue_monitor_materializer_count(), 0);
    }

    #[test]
    fn gui_window_lease_stays_open_through_reconnect_grace_then_closes() {
        let hub = BroadcastHub::new();
        assert!(!hub.gui_window_open());
        let lease = hub.acquire_gui_window();
        assert!(hub.gui_window_open());
        assert_eq!(hub.gui_window_count(), 1);
        drop(lease);
        assert_eq!(hub.gui_window_count(), 0);
        assert!(hub.gui_window_open());
        let detached = Instant::now();
        hub.set_gui_window_detached_at_for_test(detached);
        assert!(hub.gui_window_open_at(detached));
        assert!(!hub.gui_window_open_at(detached + GUI_WINDOW_RECONNECT_GRACE));
    }

    #[test]
    fn publish_to_unknown_channel_returns_zero() {
        let hub = BroadcastHub::new();
        let queued = hub.publish("never-subscribed", DaemonFrame::Ack);
        assert_eq!(queued, 0);
    }

    #[test]
    fn publish_fans_out_to_all_subscribers() {
        let hub = BroadcastHub::new();
        let mut rx_a = hub.subscribe("board");
        let mut rx_b = hub.subscribe("board");

        let frame = DaemonFrame::Event {
            channel: "board".into(),
            payload: json!({"entries": 5}),
        };
        let queued = hub.publish("board", frame.clone());
        assert_eq!(queued, 2);

        let received_a = rx_a.try_recv().expect("rx_a frame was queued by publish");
        assert_eq!(received_a, frame);

        let received_b = rx_b.try_recv().expect("rx_b frame was queued by publish");
        assert_eq!(received_b, frame);
    }

    #[test]
    fn publish_skips_subscribers_on_other_channels() {
        let hub = BroadcastHub::new();
        let mut rx_board = hub.subscribe("board");
        let mut rx_runtime = hub.subscribe("runtime-status");

        let board_frame = DaemonFrame::Event {
            channel: "board".into(),
            payload: json!({"entries": 1}),
        };
        let queued = hub.publish("board", board_frame.clone());
        assert_eq!(queued, 1);

        let received = rx_board
            .try_recv()
            .expect("board frame was queued by publish");
        assert_eq!(received, board_frame);

        // The runtime-status receiver must NOT have observed the board
        // frame. `try_recv` is non-blocking; an empty channel returns
        // `TryRecvError::Empty`.
        match rx_runtime.try_recv() {
            Err(TryRecvError::Empty) => {}
            other => panic!("expected runtime-status to be empty, got: {other:?}"),
        }
    }

    #[test]
    fn hub_is_cheaply_cloneable_and_shares_state() {
        let hub = BroadcastHub::new();
        let hub_clone = hub.clone();
        let mut rx = hub.subscribe("board");

        // Publishing through the clone reaches the original's receiver.
        let frame = DaemonFrame::Ack;
        let queued = hub_clone.publish("board", frame.clone());
        assert_eq!(queued, 1);

        let received = rx
            .try_recv()
            .expect("clone publish queued the shared frame");
        assert_eq!(received, frame);
    }

    #[test]
    fn slow_subscriber_recovers_after_lag() {
        // A subscriber that does not drain fast enough loses old
        // frames once the publisher pushes more than
        // `DEFAULT_CHANNEL_CAPACITY` items. The first post-lag
        // `try_recv()` returns `TryRecvError::Lagged(skipped)`, but the
        // subscription is NOT closed — the next `try_recv()` returns the
        // newest still-buffered frame.
        //
        // The daemon's per-channel forwarder relies on this contract:
        // it must distinguish `Lagged` (recoverable, log + continue)
        // from `Closed` (terminal, break loop). A naive `match
        // result { Err(_) => break }` would silently kill a slow
        // subscriber's entire subscription on the very first lag,
        // not just the dropped frames. This test pins the recovery
        // semantic so the forwarder's `Lagged` branch stays correct.
        let hub = BroadcastHub::new();
        let mut rx = hub.subscribe("board");

        // Push capacity + a few extras with no draining, forcing the
        // broadcast channel to overwrite the oldest slots.
        let overflow = DEFAULT_CHANNEL_CAPACITY + 4;
        for i in 0..overflow {
            hub.publish(
                "board",
                DaemonFrame::Event {
                    channel: "board".into(),
                    payload: json!({"seq": i}),
                },
            );
        }

        // First receive after overflow must surface the lag signal,
        // not silently swallow or fail the subscription.
        match rx.try_recv() {
            Err(TryRecvError::Lagged(skipped)) => {
                assert!(
                    skipped > 0,
                    "expected a positive skipped count from TryRecvError::Lagged"
                );
            }
            other => panic!("expected TryRecvError::Lagged, got {other:?}"),
        }

        // The subscription is still alive: the next try_recv returns a
        // real frame. Confirms the forwarder's "log + continue"
        // strategy will keep delivering the newest events.
        match rx.try_recv() {
            Ok(DaemonFrame::Event { payload, .. }) => {
                let seq = payload["seq"].as_u64().expect("seq u64");
                assert!(
                    seq < overflow as u64,
                    "post-lag frame should still be from the recent burst"
                );
            }
            other => panic!("expected event frame after lag recovery, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn issue_monitor_control_admission_is_bounded_until_receipt_resolves() {
        let hub = BroadcastHub::new();
        let mut receiver = hub
            .take_issue_monitor_control_receiver()
            .expect("single Issues worker receiver");
        let mut receipts = Vec::with_capacity(ISSUE_MONITOR_CONTROL_CAPACITY);
        for seq in 0..ISSUE_MONITOR_CONTROL_CAPACITY {
            receipts.push(
                hub.enqueue_issue_monitor_control(DaemonFrame::Event {
                    channel: crate::runtime_daemon_events::ISSUE_MONITOR_CONTROL_CHANNEL
                        .to_string(),
                    payload: json!({"seq": seq}),
                })
                .await
                .expect("admission remains available"),
            );
        }
        let overflow = hub.enqueue_issue_monitor_control(DaemonFrame::Ack).await;
        assert!(matches!(overflow, Err(IssueMonitorControlQueueError::Busy)));

        let first = receiver
            .try_recv()
            .expect("first admitted request was already queued");
        assert!(matches!(
            first.frame(),
            DaemonFrame::Event { payload, .. } if *payload == json!({"seq": 0})
        ));
        first.commit();
        receipts
            .remove(0)
            .await
            .expect("first receipt sender remains live")
            .expect("first request commits");
        let final_receipt = hub
            .enqueue_issue_monitor_control(DaemonFrame::Event {
                channel: crate::runtime_daemon_events::ISSUE_MONITOR_CONTROL_CHANNEL.to_string(),
                payload: json!({"seq": ISSUE_MONITOR_CONTROL_CAPACITY}),
            })
            .await
            .expect("resolved receipt releases one admission");

        for (expected, receipt) in (1..ISSUE_MONITOR_CONTROL_CAPACITY).zip(receipts) {
            let request = receiver
                .try_recv()
                .expect("admitted control request was already queued");
            assert!(matches!(
                request.frame(),
                DaemonFrame::Event { payload, .. }
                    if *payload == json!({"seq": expected})
            ));
            request.commit();
            receipt
                .await
                .expect("receipt sender remains live")
                .expect("request commits");
        }
        let final_request = receiver
            .try_recv()
            .expect("final admitted request was already queued");
        assert!(matches!(
            final_request.frame(),
            DaemonFrame::Event { payload, .. }
                if *payload == json!({"seq": ISSUE_MONITOR_CONTROL_CAPACITY})
        ));
        final_request.commit();
        final_receipt
            .await
            .expect("final receipt sender remains live")
            .expect("final request commits");
    }

    #[tokio::test]
    async fn issue_monitor_control_queue_requires_one_live_worker_and_commit() {
        let hub = BroadcastHub::new();
        let frame = DaemonFrame::Event {
            channel: crate::runtime_daemon_events::ISSUE_MONITOR_CONTROL_CHANNEL.to_string(),
            payload: json!({"enabled": true}),
        };
        let mut receiver = hub
            .take_issue_monitor_control_receiver()
            .expect("worker claims the receiver once");
        assert!(hub.take_issue_monitor_control_receiver().is_none());
        let publish = tokio::spawn({
            let hub = hub.clone();
            let frame = frame.clone();
            async move { hub.publish_issue_monitor_control(frame).await }
        });
        let request = receiver.recv().await.expect("ready worker receives frame");
        assert_eq!(request.frame(), &frame);
        assert!(!publish.is_finished(), "commit receipt is still pending");
        request.commit();
        publish
            .await
            .expect("publisher joins")
            .expect("ready worker commits the frame");

        drop(receiver);
        assert!(
            hub.publish_issue_monitor_control(frame).await.is_err(),
            "closed worker receiver rejects the frame"
        );
    }

    #[tokio::test]
    async fn issue_monitor_control_starting_waits_for_ready_and_commit_receipt() {
        let hub = BroadcastHub::new();
        let frame = DaemonFrame::Event {
            channel: crate::runtime_daemon_events::ISSUE_MONITOR_CONTROL_CHANNEL.to_string(),
            payload: json!({"enabled": false}),
        };
        let publish = tokio::spawn({
            let hub = hub.clone();
            let frame = frame.clone();
            async move { hub.publish_issue_monitor_control(frame).await }
        });

        tokio::task::yield_now().await;
        assert!(
            !publish.is_finished(),
            "Starting waits for worker initialization instead of forcing fallback"
        );

        let mut receiver = hub
            .take_issue_monitor_control_receiver()
            .expect("valid startup claims receiver and becomes Ready");
        let request = receiver.recv().await.expect("worker receives request");
        assert_eq!(request.frame(), &frame);
        assert!(
            !publish.is_finished(),
            "mpsc enqueue alone must not complete the publisher"
        );
        request.commit();

        assert!(publish.await.expect("publisher joins").is_ok());
    }

    #[tokio::test]
    async fn issue_monitor_status_starting_waits_for_the_ready_projection() {
        let hub = BroadcastHub::new();
        let mut status = Box::pin(hub.wait_for_issue_monitor_status());

        let was_pending = std::future::poll_fn(|context| {
            Poll::Ready(matches!(status.as_mut().poll(context), Poll::Pending))
        })
        .await;
        assert!(
            was_pending,
            "a connectable daemon is not status-ready while its worker is Starting"
        );

        let projection = json!({"queue": []});
        hub.set_issue_monitor_status(projection.clone());
        let _receiver = hub
            .take_issue_monitor_control_receiver()
            .expect("projection publication precedes the Ready transition");

        assert_eq!(status.await, Some(projection));
    }

    #[tokio::test]
    async fn issue_monitor_control_starting_resolves_to_recovery_blocked_or_closed() {
        let recovery_hub = BroadcastHub::new();
        let recovery_status = json!({
            "queue": [],
            "stall_reason": "unknown",
            "scan_stall": "authority recovery blocked by issue-monitor.shutdown-revoke",
        });
        recovery_hub.set_issue_monitor_status(recovery_status.clone());
        let recovery_publish = tokio::spawn({
            let hub = recovery_hub.clone();
            async move { hub.publish_issue_monitor_control(DaemonFrame::Ack).await }
        });
        tokio::task::yield_now().await;
        recovery_hub.mark_issue_monitor_control_recovery_blocked();
        let recovery_error = recovery_publish
            .await
            .expect("recovery publisher joins")
            .expect_err("recovery blocks controls");
        assert_eq!(
            recovery_error.message(),
            crate::runtime_daemon_events::ISSUE_MONITOR_CONTROL_RECOVERY_BLOCKED_ERROR
        );
        assert_eq!(
            recovery_hub.issue_monitor_status(),
            Some(recovery_status.clone()),
            "read-only status must retain the actual recovery blocker"
        );
        assert_eq!(
            recovery_hub.wait_for_issue_monitor_status().await,
            Some(recovery_status)
        );
        assert_eq!(
            recovery_hub
                .publish_issue_monitor_control(DaemonFrame::Ack)
                .await
                .expect_err("terminal recovery state rejects immediately")
                .message(),
            crate::runtime_daemon_events::ISSUE_MONITOR_CONTROL_RECOVERY_BLOCKED_ERROR
        );

        let closed_hub = BroadcastHub::new();
        let closed_publish = tokio::spawn({
            let hub = closed_hub.clone();
            async move { hub.publish_issue_monitor_control(DaemonFrame::Ack).await }
        });
        tokio::task::yield_now().await;
        closed_hub.close_issue_monitor_controls();
        assert!(closed_publish
            .await
            .expect("closed publisher joins")
            .is_err());
    }

    #[tokio::test]
    async fn issue_monitor_control_shutdown_rejects_uncommitted_receipts() {
        let hub = BroadcastHub::new();
        let mut receiver = hub
            .take_issue_monitor_control_receiver()
            .expect("worker receiver");
        let first = tokio::spawn({
            let hub = hub.clone();
            async move { hub.publish_issue_monitor_control(DaemonFrame::Ack).await }
        });
        let second = tokio::spawn({
            let hub = hub.clone();
            async move { hub.publish_issue_monitor_control(DaemonFrame::Ack).await }
        });

        let first_request = receiver.recv().await.expect("first queued request");
        let second_request = receiver.recv().await.expect("second queued request");
        receiver.close();
        hub.close_issue_monitor_controls();
        first_request.reject_closed();
        second_request.reject_closed();

        assert!(first.await.expect("first publisher joins").is_err());
        assert!(second.await.expect("second publisher joins").is_err());
    }
}
