//! Command decoding, event scoping, and outbound framing for the mobile transport.

use std::{
    collections::{HashMap, VecDeque},
    io::{self, Write},
    net::{IpAddr, SocketAddr},
    sync::{Arc, RwLock},
    time::{Duration, Instant},
};

use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    Engine as _,
};
use gwt_core::repo_hash::ProjectKey;
use serde::{Deserialize, Serialize};
use str0m::{
    net::{Protocol, Receive},
    Candidate, Event, Input, Output,
};
use tokio::{
    net::UdpSocket,
    sync::{mpsc, watch, Semaphore},
};
use uuid::Uuid;

use crate::{
    mobile_connection::{
        AuthorizationError, HostBinding, MobileAuthorization, MobileConnection, MobileInputRequest,
        PeerBinding,
    },
    mobile_host::{
        credential::LoadedHostCredential,
        registration_client::{
            run_registration, ConnectionEvent, OutboundSignal, RegistrationClientError,
        },
        signal::{BrowserSignal, HostSignal, MAX_CANDIDATES},
        sockets::HostSockets,
        transport::{HostWebRtcError, HostWebRtcPeer, MAX_FRAME_BYTES},
        MobileHost, MobileHostConfig,
    },
    mobile_project::{
        MobileAccess, MobileAsk, MobileAskRequest, MobileProjectRequest, MobileProjectRow,
        MobileProjectView, MobileProjects,
    },
    mobile_screen::{PhoneScreen, ScreenLane, SCREENS},
    pane_runtime::OUTPUT_BATCH_MAX_BYTES,
    persistence::{WindowPlacement, WindowState},
    project_runtime::agent_dispatch::collect_running_agents,
    project_transport::{
        ClientHub, ClientProjectBinding, ClientQueue, ClientScope, DrainStep, TransportState,
    },
    protocol::{AppStateView, BackendEvent, ProjectTabView, WorkspaceView},
};

const MAX_SNAPSHOT_BYTES: usize = 4 * 1024 * 1024;
const FRAME_CHUNK_BYTES: usize = 12_000;
const MAX_SNAPSHOT_ID_BYTES: usize = 128;

/// Build a delivery candidate from one Host-selected Project tab and the current
/// pane scope. The caller still checks live authorization at send time.
pub fn build_mobile_snapshot(
    app_version: &str,
    tab: &ProjectTabView,
    authorized_project: &ProjectKey,
    source_project: &ProjectKey,
    allows_pane: impl Fn(&str) -> bool,
) -> Option<BackendEvent> {
    if source_project != authorized_project || tab.project_key != authorized_project.as_str() {
        return None;
    }

    let windows: Vec<_> = tab
        .workspace
        .windows
        .iter()
        // gwt's own screens, such as Settings, are for the computer alone.
        .filter(|pane| pane.preset.requires_process() && allows_pane(&pane.id))
        .filter(|pane| !is_over(pane.status))
        .cloned()
        .map(|mut pane| {
            pane.placement = WindowPlacement::Surface;
            pane.is_pm = false;
            pane.pm_activity = None;
            pane
        })
        .collect();
    let running_agents = collect_running_agents(&windows);
    let mobile_tab = ProjectTabView {
        id: tab.id.clone(),
        project_key: tab.project_key.clone(),
        title: tab.title.clone(),
        project_root: tab.project_root.clone(),
        place_names: Vec::new(),
        project_scope: tab.project_scope.clone(),
        kind: tab.kind,
        workspace: WorkspaceView {
            windows,
            work_items: Vec::new(),
            launches: Vec::new(),
            not_resumed: Vec::new(),
        },
        running_agent_count: running_agents.len() as u32,
        running_agents,
        execution: None,
    };

    Some(BackendEvent::WorkspaceState {
        workspace: AppStateView {
            app_version: app_version.to_owned(),
            active_tab_id: Some(mobile_tab.id.clone()),
            tabs: vec![mobile_tab],
            recent_projects: Vec::new(),
        },
    })
}

/// Whether the program of a terminal ended. A phone has no use for such a one:
/// there is nothing to read, and it takes no input.
pub fn is_over(status: WindowState) -> bool {
    matches!(
        status,
        WindowState::Stopped | WindowState::Error | WindowState::Interrupted
    )
}

/// Check whether the event is eligible for mobile delivery. The caller supplies
/// trusted Host provenance and the panes currently permitted in the authorized
/// Project. Live session authorization is checked separately at send time.
pub fn allows_backend_event(
    event: &BackendEvent,
    authorized_project: &ProjectKey,
    source_project: &ProjectKey,
    allows_pane: impl Fn(&str) -> bool,
) -> bool {
    if source_project != authorized_project {
        return false;
    }

    match event {
        BackendEvent::WorkspaceState { workspace } => {
            let [tab] = workspace.tabs.as_slice() else {
                return false;
            };
            tab.project_key == authorized_project.as_str()
                && workspace.active_tab_id.as_deref() == Some(tab.id.as_str())
                && workspace.recent_projects.is_empty()
                && tab.workspace.work_items.is_empty()
                && tab.execution.as_ref().is_none_or(|execution| {
                    execution.project_key == authorized_project.as_str()
                        && execution.operation_outcome.is_none()
                })
                && tab
                    .workspace
                    .windows
                    .iter()
                    .all(|window| window.pm_activity.is_none() && allows_pane(&window.id))
        }
        BackendEvent::TerminalOutput { id, .. }
        | BackendEvent::TerminalSnapshot { id, .. }
        | BackendEvent::TerminalPreview { id, .. } => allows_pane(id),
        _ => false,
    }
}

#[derive(Debug, thiserror::Error)]
pub enum MobileReadError {
    #[error("mobile read event is outside the authorized scope")]
    NotAllowed,
    #[error("invalid mobile snapshot ID")]
    InvalidId,
    #[error("mobile read event or frame exceeds the byte limit")]
    TooLarge,
    #[error("invalid mobile terminal output encoding")]
    InvalidTerminalOutput,
    #[error("queued mobile read payload is not a terminal event")]
    UnsupportedEvent,
    #[error("cannot serialize mobile read event: {0}")]
    Serialize(#[from] serde_json::Error),
}

pub use MobileReadError as MobileSnapshotError;

#[derive(Serialize)]
struct SnapshotChunk<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    snapshot_id: &'a str,
    index: usize,
    count: usize,
    data_base64: String,
}

#[derive(Serialize)]
struct Computer<'a> {
    kind: &'static str,
    name: &'a str,
    /// `macos`, `windows` or `linux`.
    os: &'static str,
    /// It understands `terminals`, so a page can ask for the view alone.
    quiet: bool,
    /// Which of its own screens it shows on a phone.
    screens: &'static [PhoneScreen],
    /// Its PMs take files from a phone.
    pm_files: bool,
    /// It gives a message to its PM once, however often the phone sends it.
    pm_once: bool,
}

#[derive(Serialize)]
struct ProjectChoice<'a> {
    kind: &'static str,
    project: &'a str,
    /// `one_project`: the phone is not allowed another one. `closed`: it is not
    /// open on this computer now.
    refused: Option<&'static str>,
}

#[derive(Serialize)]
struct PaneGrid<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    id: &'a str,
    cols: u16,
    rows: u16,
}

#[derive(Default)]
struct SnapshotBytes(Vec<u8>);

impl Write for SnapshotBytes {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_SNAPSHOT_BYTES - self.0.len() {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Frame a candidate from `build_mobile_snapshot` using a unique Host-selected ID.
/// Outbound frames share the inbound DataChannel byte limit. The caller handles
/// connection authorization and queue pressure at delivery.
pub fn encode_mobile_snapshot(
    event: &BackendEvent,
    snapshot_id: &str,
    authorized_project: &ProjectKey,
    source_project: &ProjectKey,
    allows_pane: impl Fn(&str) -> bool,
) -> Result<Vec<String>, MobileSnapshotError> {
    if !matches!(event, BackendEvent::WorkspaceState { .. })
        || !allows_backend_event(event, authorized_project, source_project, allows_pane)
    {
        return Err(MobileSnapshotError::NotAllowed);
    }
    encode_snapshot_chunks(event, snapshot_id)
}

fn encode_snapshot_chunks(
    event: &impl Serialize,
    snapshot_id: &str,
) -> Result<Vec<String>, MobileSnapshotError> {
    if snapshot_id.is_empty()
        || snapshot_id.len() > MAX_SNAPSHOT_ID_BYTES
        || !snapshot_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        return Err(MobileSnapshotError::InvalidId);
    }

    let mut bytes = SnapshotBytes::default();
    serde_json::to_writer(&mut bytes, event).map_err(|error| {
        if error.io_error_kind() == Some(io::ErrorKind::FileTooLarge) {
            MobileSnapshotError::TooLarge
        } else {
            MobileSnapshotError::Serialize(error)
        }
    })?;

    let chunks = bytes.0.chunks(FRAME_CHUNK_BYTES);
    let count = chunks.len();
    chunks
        .enumerate()
        .map(|(index, bytes)| {
            encode_text_frame(&SnapshotChunk {
                kind: "snapshot_chunk",
                snapshot_id,
                index,
                count,
                data_base64: STANDARD.encode(bytes),
            })
        })
        .collect()
}

fn encode_text_frame(payload: &impl Serialize) -> Result<String, MobileReadError> {
    let frame = serde_json::to_string(payload)?;
    if frame.len() > MAX_FRAME_BYTES {
        return Err(MobileReadError::TooLarge);
    }
    Ok(frame)
}

/// Encoded frames and the exact pane scope they carry.
pub struct MobileReadDelivery {
    project: ProjectKey,
    pane_ids: Vec<String>,
    frames: Vec<String>,
}

pub use MobileReadDelivery as MobileSnapshotDelivery;

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum MobileReadSendError {
    #[error("mobile read frame index is out of range")]
    FrameIndex,
    #[error("mobile read client or pane scope is no longer current")]
    Scope,
    #[error(transparent)]
    Authorization(#[from] AuthorizationError),
    #[error(transparent)]
    Transport(#[from] HostWebRtcError),
}

pub use MobileReadSendError as SnapshotSendError;

impl MobileReadDelivery {
    /// Prepare a bounded snapshot from a trusted Host projection before taking
    /// the session and authorization locks.
    pub fn new(
        app_version: &str,
        tab: &ProjectTabView,
        snapshot_id: &str,
        authorized_project: &ProjectKey,
        source_project: &ProjectKey,
        allows_pane: impl Fn(&str) -> bool,
    ) -> Result<Self, MobileSnapshotError> {
        let event = build_mobile_snapshot(
            app_version,
            tab,
            authorized_project,
            source_project,
            &allows_pane,
        )
        .ok_or(MobileSnapshotError::NotAllowed)?;
        let frames = encode_mobile_snapshot(
            &event,
            snapshot_id,
            authorized_project,
            source_project,
            allows_pane,
        )?;
        let BackendEvent::WorkspaceState { workspace } = event else {
            return Err(MobileSnapshotError::NotAllowed);
        };
        let [tab] = workspace.tabs.as_slice() else {
            return Err(MobileSnapshotError::NotAllowed);
        };
        Ok(Self {
            project: authorized_project.clone(),
            pane_ids: tab
                .workspace
                .windows
                .iter()
                .map(|pane| pane.id.clone())
                .collect(),
            frames,
        })
    }

    /// Prepare one terminal snapshot from a trusted Host Project. The caller
    /// assigns a unique snapshot ID across both workspace and pane snapshots.
    pub fn from_terminal_snapshot(
        event: &BackendEvent,
        snapshot_id: &str,
        authorized_project: &ProjectKey,
        source_project: &ProjectKey,
        allows_pane: impl Fn(&str) -> bool,
    ) -> Result<Self, MobileSnapshotError> {
        let BackendEvent::TerminalSnapshot { id, .. } = event else {
            return Err(MobileSnapshotError::NotAllowed);
        };
        if !allows_backend_event(event, authorized_project, source_project, allows_pane) {
            return Err(MobileSnapshotError::NotAllowed);
        }

        let frames = encode_snapshot_chunks(event, snapshot_id)?;
        Ok(Self {
            project: authorized_project.clone(),
            pane_ids: vec![id.clone()],
            frames,
        })
    }

    /// Prepare independently decodable frames for one trusted Host output batch.
    pub fn from_terminal_output(
        event: &BackendEvent,
        authorized_project: &ProjectKey,
        source_project: &ProjectKey,
        allows_pane: impl Fn(&str) -> bool,
    ) -> Result<Self, MobileReadError> {
        let BackendEvent::TerminalOutput { id, data_base64 } = event else {
            return Err(MobileReadError::NotAllowed);
        };
        if !allows_backend_event(event, authorized_project, source_project, allows_pane) {
            return Err(MobileReadError::NotAllowed);
        }
        if id.len() > MAX_FRAME_BYTES || data_base64.len() > OUTPUT_BATCH_MAX_BYTES.div_ceil(3) * 4
        {
            return Err(MobileReadError::TooLarge);
        }
        let bytes = STANDARD
            .decode(data_base64)
            .map_err(|_| MobileReadError::InvalidTerminalOutput)?;
        if bytes.len() > OUTPUT_BATCH_MAX_BYTES {
            return Err(MobileReadError::TooLarge);
        }
        let frames = bytes
            .chunks(FRAME_CHUNK_BYTES)
            .map(|chunk| {
                encode_text_frame(&BackendEvent::TerminalOutput {
                    id: id.clone(),
                    data_base64: STANDARD.encode(chunk),
                })
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            project: authorized_project.clone(),
            pane_ids: vec![id.clone()],
            frames,
        })
    }

    /// Prepare one bounded preview from a trusted Host Project.
    pub fn from_terminal_preview(
        event: &BackendEvent,
        authorized_project: &ProjectKey,
        source_project: &ProjectKey,
        allows_pane: impl Fn(&str) -> bool,
    ) -> Result<Self, MobileReadError> {
        let BackendEvent::TerminalPreview { id, text } = event else {
            return Err(MobileReadError::NotAllowed);
        };
        if !allows_backend_event(event, authorized_project, source_project, allows_pane) {
            return Err(MobileReadError::NotAllowed);
        }
        if id.len().saturating_add(text.len()) > MAX_FRAME_BYTES {
            return Err(MobileReadError::TooLarge);
        }
        let frame = encode_text_frame(event)?;
        Ok(Self {
            project: authorized_project.clone(),
            pane_ids: vec![id.clone()],
            frames: vec![frame],
        })
    }

    /// Prepare one terminal event materialized by `ClientQueue`. Only a
    /// Host-supplied `source_project` admits the payload; without it the payload
    /// is not parsed. `snapshot_id` is used only for a terminal snapshot.
    pub fn from_queued_terminal(
        payload: &str,
        source_project: Option<&ProjectKey>,
        snapshot_id: &str,
        authorized_project: &ProjectKey,
        allows_pane: impl Fn(&str) -> bool,
    ) -> Result<Self, MobileReadError> {
        let Some(source_project) = source_project.filter(|source| *source == authorized_project)
        else {
            return Err(MobileReadError::NotAllowed);
        };
        if payload.len() > MAX_SNAPSHOT_BYTES {
            return Err(MobileReadError::TooLarge);
        }
        // Serde's internally tagged enums also accept positional arrays.
        if !payload.trim_start().starts_with('{') {
            return Err(MobileReadError::UnsupportedEvent);
        }
        let (authorized, source) = (authorized_project, source_project);
        match serde_json::from_str(payload).map_err(|_| MobileReadError::UnsupportedEvent)? {
            QueuedTerminalEvent::Output { id, data_base64 } => Self::from_terminal_output(
                &BackendEvent::TerminalOutput { id, data_base64 },
                authorized,
                source,
                allows_pane,
            ),
            QueuedTerminalEvent::Snapshot { id, data_base64 } => Self::from_terminal_snapshot(
                &BackendEvent::TerminalSnapshot { id, data_base64 },
                snapshot_id,
                authorized,
                source,
                allows_pane,
            ),
            QueuedTerminalEvent::Preview { id, text } => Self::from_terminal_preview(
                &BackendEvent::TerminalPreview { id, text },
                authorized,
                source,
                allows_pane,
            ),
        }
    }

    fn of(project: &ProjectKey, frame: String) -> Self {
        Self {
            project: project.clone(),
            pane_ids: Vec::new(),
            frames: vec![frame],
        }
    }

    pub fn frame_count(&self) -> usize {
        self.frames.len()
    }

    /// Attempt one write. Backpressure returns false and leaves retry or
    /// discard to the caller. The caller supplies the binding captured for
    /// this connection and a current Host pane scope. The scope check runs
    /// under both fences and must stay synchronous and avoid reentering them.
    pub fn try_send_frame(
        &self,
        index: usize,
        peer: &mut HostWebRtcPeer,
        connection: &MobileConnection,
        client: &ClientProjectBinding,
        now: impl FnOnce() -> u64,
        allows_pane: impl Fn(&str) -> bool,
    ) -> Result<bool, MobileReadSendError> {
        let frame = self
            .frames
            .get(index)
            .ok_or(MobileReadSendError::FrameIndex)?;
        let binding = peer.peer_binding().ok_or(HostWebRtcError::Channel)?;
        connection
            .with_authorized_read(&self.project, &binding, now, || {
                Ok(client.while_current(&self.project, || {
                    if !self.pane_ids.iter().all(|id| allows_pane(id)) {
                        return Err(MobileReadSendError::Scope);
                    }
                    Ok(peer.try_send_text(frame)?)
                }))
            })?
            .ok_or(MobileReadSendError::Scope)?
    }
}

/// Outcome of one `MobileReadPump::pump` call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MobileReadPumpStatus {
    /// Nothing is pending and the queue is currently empty.
    Idle,
    /// The channel refused a frame. The next call retries the same frame.
    Backpressure,
    /// The Host closed the client queue.
    Closed,
}

/// Writes one mobile client's queued terminal events to its DataChannel.
/// Events outside the authorized Project and panes are discarded unsent.
/// Its terminal snapshots use `queue-` IDs; other snapshots on the same
/// connection must use a different prefix.
pub struct MobileReadPump {
    project: ProjectKey,
    pending: Option<(MobileReadDelivery, usize)>,
    /// The newest Project projection, sent before anything queued.
    projection: Option<MobileReadDelivery>,
    /// The projection the phone has or is about to get.
    sent_projection: Option<String>,
    /// The Project's terminals may have changed since the last projection.
    outdated: bool,
    /// Pane sizes, sent before the output drawn at them, and outcomes of asks.
    grids: Vec<MobileReadDelivery>,
    /// The newest talk, questions and tasks, when they changed.
    view: Option<MobileReadDelivery>,
    sent_view: Option<MobileProjectView>,
    /// The newest list of this computer's projects, when it changed.
    projects: Option<MobileReadDelivery>,
    sent_projects: Option<MobileProjects>,
    /// The asks whose outcome the phone still waits for.
    asks: HashMap<u64, Instant>,
    /// An ask came to its end, so the view is probably old.
    asked: bool,
    /// A terminal began or ended something, so the PM may have read, or
    /// answered.
    moved: bool,
    /// The page shows no terminal, so nothing of one is sent.
    quiet: bool,
    /// The panes of the newest projection and the size last sent for each.
    sized: HashMap<String, Option<(u16, u16)>>,
    next_snapshot: u64,
    repair_panes: Vec<String>,
    /// The one terminal that the page shows, if any, once it says so. An
    /// earlier page does not, and gets them all.
    watched: Option<Option<String>>,
    /// The computer's own screens. Everything else goes before them.
    screen: ScreenLane,
}

impl MobileReadPump {
    /// Create the pump of one connection authorized for `project`.
    pub fn new(project: ProjectKey) -> Self {
        Self {
            project,
            pending: None,
            projection: None,
            sent_projection: None,
            outdated: false,
            grids: Vec::new(),
            view: None,
            sent_view: None,
            projects: None,
            sent_projects: None,
            asks: HashMap::new(),
            asked: false,
            moved: false,
            quiet: false,
            sized: HashMap::new(),
            next_snapshot: 0,
            repair_panes: Vec::new(),
            watched: None,
            screen: ScreenLane::default(),
        }
    }

    /// Send until backpressure, an empty queue, or close. A delivery whose
    /// pane scope ends mid-way is discarded. An authorization or transport
    /// error discards the pending delivery and is returned to the caller,
    /// which must stop using this connection.
    pub fn pump(
        &mut self,
        queue: &ClientQueue,
        peer: &mut HostWebRtcPeer,
        connection: &MobileConnection,
        client: &ClientProjectBinding,
        mut now: impl FnMut() -> u64,
        allows_pane: impl Fn(&str) -> bool,
    ) -> Result<MobileReadPumpStatus, MobileReadSendError> {
        let watched = self.watched.clone();
        let shows_pane = |pane: &str| allows_pane(pane) && watches(&watched, pane);
        loop {
            if let Some((delivery, index)) = &mut self.pending {
                match delivery.try_send_frame(
                    *index,
                    peer,
                    connection,
                    client,
                    &mut now,
                    &allows_pane,
                ) {
                    Ok(true) => {
                        *index += 1;
                        if *index == delivery.frame_count() {
                            self.pending = None;
                        }
                    }
                    Ok(false) => return Ok(MobileReadPumpStatus::Backpressure),
                    Err(MobileReadSendError::Scope) => self.pending = None,
                    Err(error) => {
                        self.pending = None;
                        return Err(error);
                    }
                }
                continue;
            }
            let first = self.projection.take().or_else(|| self.grids.pop());
            if let Some(first) = first
                .or_else(|| self.view.take())
                .or_else(|| self.projects.take())
            {
                self.pending = Some((first, 0));
                continue;
            }
            let (payload, source_project, repair_panes) = match queue.try_next() {
                None => {
                    let Some(frame) = self.screen.next_frame() else {
                        return Ok(MobileReadPumpStatus::Idle);
                    };
                    let delivery = MobileReadDelivery::of(&self.project, frame.to_owned());
                    if !delivery.try_send_frame(
                        0,
                        peer,
                        connection,
                        client,
                        &mut now,
                        &allows_pane,
                    )? {
                        return Ok(MobileReadPumpStatus::Backpressure);
                    }
                    self.screen.sent();
                    continue;
                }
                Some(DrainStep::Closed(_)) => return Ok(MobileReadPumpStatus::Closed),
                Some(DrainStep::Message {
                    payload,
                    source_project,
                    repair_panes,
                    ..
                }) => (payload, source_project, repair_panes),
            };
            if self.quiet {
                self.take_outcome(&payload);
                continue;
            }
            for pane in repair_panes {
                if shows_pane(&pane) && !self.repair_panes.contains(&pane) {
                    self.repair_panes.push(pane);
                }
            }
            if self.take_outcome(&payload) {
                continue;
            }
            if payload.starts_with(TERMINAL_STATUS) {
                // Only the PM's own is of use to the talk.
                let pm = self
                    .sent_view
                    .as_ref()
                    .and_then(|view| view.pm_window.as_deref());
                self.moved |= pm.is_some_and(|pm| payload.contains(&format!("\"id\":\"{pm}\"")));
                continue;
            }
            if payload.starts_with(WORKSPACE_STATE) {
                self.outdated = true;
                continue;
            }
            let snapshot_id = format!("queue-{}", self.next_snapshot);
            self.next_snapshot += 1;
            if let Ok(delivery) = MobileReadDelivery::from_queued_terminal(
                &payload,
                source_project.as_deref(),
                &snapshot_id,
                &self.project,
                shows_pane,
            ) {
                self.pending = Some((delivery, 0));
            }
        }
    }

    /// Replace the waiting Project projection, unless the phone has the same
    /// one. A tab of another Project, or one too large to send, is ignored.
    /// The terminals it names and the one before did not.
    fn push_projection(
        &mut self,
        tab: &ProjectTabView,
        allows_pane: impl Fn(&str) -> bool,
    ) -> Vec<String> {
        let shown = build_mobile_snapshot(
            env!("CARGO_PKG_VERSION"),
            tab,
            &self.project,
            &self.project,
            &allows_pane,
        )
        .and_then(|event| serde_json::to_string(&event).ok());
        if shown.is_none() || shown == self.sent_projection {
            return Vec::new();
        }
        let snapshot_id = format!("project-{}", self.next_snapshot);
        self.next_snapshot += 1;
        if let Ok(delivery) = MobileReadDelivery::new(
            env!("CARGO_PKG_VERSION"),
            tab,
            &snapshot_id,
            &self.project,
            &self.project,
            allows_pane,
        ) {
            let mut opened = Vec::new();
            for pane in &delivery.pane_ids {
                if !self.sized.contains_key(pane) && watches(&self.watched, pane) {
                    opened.push(pane.clone());
                }
                self.sized.entry(pane.clone()).or_default();
            }
            self.sized
                .retain(|pane, _| delivery.pane_ids.contains(pane));
            self.projection = Some(delivery);
            self.sent_projection = shown;
            return opened;
        }
        Vec::new()
    }

    /// The page shows this terminal from now on, or none.
    fn watch(&mut self, window: Option<String>) {
        self.watched = Some(window);
        let watched = &self.watched;
        self.repair_panes.retain(|pane| watches(watched, pane));
        // The rest of a long screen that nobody looks at only holds up others.
        let is_left = |delivery: &MobileReadDelivery| {
            delivery.frame_count() > 1
                && matches!(delivery.pane_ids.as_slice(), [pane] if !watches(watched, pane))
        };
        if self.pending.as_ref().is_some_and(|(one, _)| is_left(one)) {
            self.pending = None;
        }
    }

    /// Replace the waiting view, unless the phone has the same one.
    fn push_view(&mut self, view: MobileProjectView) {
        if self.sent_view.as_ref() == Some(&view) {
            return;
        }
        let snapshot_id = format!("view-{}", self.next_snapshot);
        self.next_snapshot += 1;
        if let Ok(frames) = encode_snapshot_chunks(&view, &snapshot_id) {
            self.view = Some(MobileReadDelivery {
                project: self.project.clone(),
                pane_ids: Vec::new(),
                frames,
            });
            self.sent_view = Some(view);
        } else {
            tracing::warn!(target: "gwt::mobile_transport", "the talk is too long for the phone");
        }
    }

    /// Replace the waiting list of projects, unless the phone has the same
    /// one. `None`: the phone is allowed this one project only.
    fn push_projects(&mut self, rows: Option<Vec<MobileProjectRow>>) {
        let list = MobileProjects {
            all: rows.is_some(),
            projects: rows.unwrap_or_default(),
        };
        if self.sent_projects.as_ref() == Some(&list) {
            return;
        }
        let snapshot_id = format!("projects-{}", self.next_snapshot);
        self.next_snapshot += 1;
        if let Ok(frames) = encode_snapshot_chunks(&list, &snapshot_id) {
            self.projects = Some(MobileReadDelivery {
                project: self.project.clone(),
                pane_ids: Vec::new(),
                frames,
            });
            self.sent_projects = Some(list);
        }
    }

    /// What became of the phone's wish to go on with `chosen`.
    fn push_choice(&mut self, chosen: &ProjectKey, refused: Option<&'static str>) {
        let answer = ProjectChoice {
            kind: "project_choice",
            project: chosen.as_str(),
            refused,
        };
        if let Ok(frame) = encode_text_frame(&answer) {
            self.grids.push(MobileReadDelivery {
                project: self.project.clone(),
                pane_ids: Vec::new(),
                frames: vec![frame],
            });
        }
    }

    /// Whether this ask may start. It is refused while too many wait.
    fn start_ask(&mut self, id: u64) -> bool {
        self.asks.retain(|_, since| since.elapsed() < ASK_LIFETIME);
        if self.asks.contains_key(&id) {
            return false;
        }
        if self.asks.len() >= MAX_WAITING_ASKS {
            self.push_outcome(id, Some("Wait until your last messages arrived."));
            return false;
        }
        self.asks.insert(id, Instant::now());
        true
    }

    /// Tell the phone which computer it reached, for its own screens.
    fn push_computer(&mut self, name: &str) {
        let frame = Computer {
            kind: "computer",
            name,
            os: std::env::consts::OS,
            quiet: true,
            screens: &SCREENS,
            pm_files: true,
            pm_once: true,
        };
        if let Ok(frame) = encode_text_frame(&frame) {
            self.grids.push(MobileReadDelivery {
                project: self.project.clone(),
                pane_ids: Vec::new(),
                frames: vec![frame],
            });
        }
    }

    fn push_outcome(&mut self, id: u64, error: Option<&str>) {
        let result = AskResult {
            kind: "mobile_ask_result",
            id,
            error,
        };
        if let Ok(frame) = encode_text_frame(&result) {
            self.grids.push(MobileReadDelivery {
                project: self.project.clone(),
                pane_ids: Vec::new(),
                frames: vec![frame],
            });
        }
    }

    /// Take a reply to one of this session's own asks out of its queue.
    fn take_outcome(&mut self, payload: &str) -> bool {
        if self.asks.is_empty() || !payload.starts_with('{') {
            return false;
        }
        let Ok(QueuedOutcome::PaneSendResult {
            ok,
            request_id: Some(id),
            error,
        }) = serde_json::from_str(payload)
        else {
            return false;
        };
        if self.asks.remove(&id).is_none() {
            return false;
        }
        let error = (!ok).then(|| error.unwrap_or_else(|| "gwt could not do this.".into()));
        self.push_outcome(id, error.as_deref());
        self.asked = true;
        true
    }

    /// Whether the page shows the terminals from now on. One that shows them
    /// again starts anew, so it needs every size and screen.
    fn show_terminals(&mut self, on: bool) {
        self.quiet = !on;
        self.projection = None;
        self.sent_projection = None;
        self.outdated = false;
        self.sized.clear();
        self.repair_panes.clear();
        self.grids.retain(|delivery| delivery.pane_ids.is_empty());
    }

    /// Queue the size of every projected pane whose size changed.
    fn push_grids(&mut self, grid: impl Fn(&str) -> Option<(u16, u16)>) {
        for (pane, sent) in &mut self.sized {
            let Some((cols, rows)) = grid(pane).filter(|grid| *sent != Some(*grid)) else {
                continue;
            };
            let frame = PaneGrid {
                kind: "pane_grid",
                id: pane,
                cols,
                rows,
            };
            if let Ok(frame) = encode_text_frame(&frame) {
                *sent = Some((cols, rows));
                self.grids.push(MobileReadDelivery {
                    project: self.project.clone(),
                    pane_ids: vec![pane.clone()],
                    frames: vec![frame],
                });
            }
        }
    }

    /// Admitted panes whose queued output was dropped. The caller requests a
    /// terminal snapshot for each to repair the mobile screen.
    pub fn take_repair_panes(&mut self) -> Vec<String> {
        std::mem::take(&mut self.repair_panes)
    }
}

/// How a queued event starts that says the open windows changed. It is only a
/// sign to ask the runtime again: what it carries never reaches the phone.
const WORKSPACE_STATE: &str = r#"{"kind":"workspace_state""#;
/// The same for one that says what a terminal does now.
const TERMINAL_STATUS: &str = r#"{"kind":"terminal_status""#;

/// The terminal events of the `BackendEvent` wire admitted from a queue payload.
#[derive(Deserialize)]
#[serde(tag = "kind", deny_unknown_fields)]
enum QueuedTerminalEvent {
    #[serde(rename = "terminal_output")]
    Output { id: String, data_base64: String },
    #[serde(rename = "terminal_snapshot")]
    Snapshot { id: String, data_base64: String },
    #[serde(rename = "terminal_preview")]
    Preview { id: String, text: String },
}

/// The outcome of an ask, among the replies to this session's own client.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum QueuedOutcome {
    #[serde(alias = "decision_result")]
    PaneSendResult {
        ok: bool,
        request_id: Option<u64>,
        error: Option<String>,
    },
}

#[derive(Serialize)]
struct AskResult<'a> {
    kind: &'static str,
    id: u64,
    /// `None`: it was done.
    error: Option<&'a str>,
}

/// Decoded payload. The caller supplies the authenticated session and Project
/// and authorizes the command before processing it.
pub enum MobileCommand {
    SnapshotResync,
    /// The phone's page shows the project's talk, questions and tasks.
    ProjectOpen,
    /// The page lists the projects of this computer.
    ProjectsOpen,
    /// The phone goes on with this project on the same connection.
    ProjectChoose(ProjectKey),
    /// The page shows the terminals, or something else for now.
    Terminals {
        on: bool,
    },
    /// The page shows this one terminal, or none of them.
    TerminalWatch {
        window: Option<String>,
    },
    ProjectAsk {
        id: u64,
        ask: MobileAsk,
    },
    TerminalInput {
        window: String,
        data: String,
        sequence: u64,
    },
    /// The phone uses this terminal and shows this many columns and rows.
    TerminalSize {
        window: String,
        cols: u16,
        rows: u16,
    },
    /// The phone shows the computer's own screens, or no longer.
    Screen {
        on: bool,
    },
    /// The files those screens are made of, unless the phone has them.
    ScreenFiles {
        have: Option<String>,
    },
    /// A part of what one of those pages asks.
    ScreenAsk {
        part: String,
        more: bool,
    },
    /// A file for one of those pages, and its parts in order. An empty part
    /// takes it back.
    ScreenUpload {
        id: u64,
        name: String,
        mime_type: Option<String>,
        size: u64,
    },
    ScreenUploadPart {
        id: u64,
        data: Vec<u8>,
    },
    /// The device key's proof that keeps this session (`auth_challenge`).
    AuthProof {
        challenge_id: String,
        signature: Vec<u8>,
    },
}

#[derive(Debug, thiserror::Error)]
#[error("invalid mobile command frame")]
pub struct InvalidMobileCommand;

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum WireCommand {
    SnapshotResync {},
    ProjectOpen {},
    ProjectsOpen {},
    ProjectChoose {
        project: String,
    },
    Terminals {
        on: bool,
    },
    TerminalWatch {
        #[serde(default)]
        window: Option<String>,
    },
    ProjectAsk {
        id: u64,
        ask: MobileAsk,
    },
    TerminalInput {
        window: String,
        data: String,
        sequence: String,
    },
    TerminalSize {
        window: String,
        cols: u16,
        rows: u16,
    },
    Screen {
        on: bool,
    },
    ScreenFiles {
        #[serde(default)]
        have: Option<String>,
    },
    ScreenAsk {
        part: String,
        more: bool,
    },
    ScreenUpload {
        id: u64,
        name: String,
        #[serde(default)]
        mime_type: Option<String>,
        size: u64,
    },
    ScreenUploadPart {
        id: u64,
        data_base64: String,
    },
    AuthProof {
        challenge_id: String,
        signature: String,
    },
}

/// Decode a bounded text message from the DataChannel.
pub fn decode_command(frame: &[u8], binary: bool) -> Result<MobileCommand, InvalidMobileCommand> {
    if binary || frame.len() > MAX_FRAME_BYTES {
        return Err(InvalidMobileCommand);
    }
    // Serde's internally tagged enums also accept positional arrays.
    if frame
        .iter()
        .copied()
        .find(|byte| !byte.is_ascii_whitespace())
        != Some(b'{')
    {
        return Err(InvalidMobileCommand);
    }

    match serde_json::from_slice(frame).map_err(|_| InvalidMobileCommand)? {
        WireCommand::SnapshotResync {} => Ok(MobileCommand::SnapshotResync),
        WireCommand::ProjectOpen {} => Ok(MobileCommand::ProjectOpen),
        WireCommand::ProjectsOpen {} => Ok(MobileCommand::ProjectsOpen),
        WireCommand::ProjectChoose { project } => ProjectKey::parse(&project)
            .map(MobileCommand::ProjectChoose)
            .map_err(|_| InvalidMobileCommand),
        WireCommand::Terminals { on } => Ok(MobileCommand::Terminals { on }),
        WireCommand::TerminalWatch { window } => Ok(MobileCommand::TerminalWatch { window }),
        WireCommand::ProjectAsk { id, ask } => Ok(MobileCommand::ProjectAsk { id, ask }),
        WireCommand::TerminalInput {
            window,
            data,
            sequence,
        } => {
            if !sequence.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(InvalidMobileCommand);
            }
            let sequence = sequence.parse().map_err(|_| InvalidMobileCommand)?;
            Ok(MobileCommand::TerminalInput {
                window,
                data,
                sequence,
            })
        }
        WireCommand::TerminalSize { window, cols, rows } => {
            Ok(MobileCommand::TerminalSize { window, cols, rows })
        }
        WireCommand::Screen { on } => Ok(MobileCommand::Screen { on }),
        WireCommand::ScreenFiles { have } => Ok(MobileCommand::ScreenFiles { have }),
        WireCommand::ScreenAsk { part, more } => Ok(MobileCommand::ScreenAsk { part, more }),
        WireCommand::ScreenUpload {
            id,
            name,
            mime_type,
            size,
        } => Ok(MobileCommand::ScreenUpload {
            id,
            name,
            mime_type,
            size,
        }),
        WireCommand::ScreenUploadPart { id, data_base64 } => Ok(MobileCommand::ScreenUploadPart {
            id,
            data: STANDARD
                .decode(data_base64)
                .map_err(|_| InvalidMobileCommand)?,
        }),
        WireCommand::AuthProof {
            challenge_id,
            signature,
        } => Ok(MobileCommand::AuthProof {
            challenge_id,
            signature: URL_SAFE_NO_PAD
                .decode(signature)
                .map_err(|_| InvalidMobileCommand)?,
        }),
    }
}

/// A received command admitted for this connection's Project and panes.
pub enum MobileInbound {
    /// Send the authorized Project snapshot again.
    SnapshotResync,
    /// Send the Project's talk, questions and tasks from now on.
    ProjectOpen,
    /// Send the list of this computer's projects from now on.
    ProjectsOpen,
    /// Let the phone prove its key for this project and go on with it.
    ProjectChoose(ProjectKey),
    /// Send the terminals from now on, or not.
    Terminals {
        on: bool,
    },
    /// Of the terminals send only what is in this one from now on.
    TerminalWatch {
        window: Option<String>,
    },
    /// Hand to the runtime, which repeats the authorization check.
    ProjectAsk(Box<MobileAskRequest>),
    /// Queue for the Host input path. Its sequence is consumed only by the
    /// final dispatch, which repeats every authorization check.
    TerminalInput(MobileInputRequest),
    /// Give this pane that size.
    TerminalSize {
        window: String,
        cols: u16,
        rows: u16,
    },
    /// Register the computer's screens as a client of the Project, or not.
    Screen {
        on: bool,
    },
    /// Send the files of those screens.
    ScreenFiles {
        have: Option<String>,
    },
    /// Decide about it by its kind, then hand it to the runtime.
    ScreenAsk {
        part: String,
        more: bool,
        access: MobileAccess,
    },
    ScreenUpload {
        id: u64,
        name: String,
        mime_type: Option<String>,
        size: u64,
        access: MobileAccess,
    },
    ScreenUploadPart {
        id: u64,
        data: Vec<u8>,
    },
    /// Check against the challenge this session sent last.
    AuthProof {
        challenge_id: String,
        signature: Vec<u8>,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum MobileCommandError {
    #[error(transparent)]
    Invalid(#[from] InvalidMobileCommand),
    #[error("mobile command outside the authorized scope")]
    Scope,
    #[error(transparent)]
    Authorization(#[from] AuthorizationError),
    #[error(transparent)]
    Transport(#[from] HostWebRtcError),
}

/// Admit one frame received on `peer`'s DataChannel. The Host supplies the
/// authenticated connection, the live client binding and ID, and the Project
/// it authorized. A rejected frame creates no input request.
#[allow(clippy::too_many_arguments)]
pub fn admit_command(
    frame: &[u8],
    binary: bool,
    peer: &mut HostWebRtcPeer,
    connection: &Arc<MobileConnection>,
    client: &ClientProjectBinding,
    client_id: &str,
    project: &ProjectKey,
    now: impl FnOnce() -> u64,
    allows_pane: impl Fn(&str) -> bool,
) -> Result<MobileInbound, MobileCommandError> {
    let command = decode_command(frame, binary)?;
    let binding = peer.peer_binding().ok_or(HostWebRtcError::Channel)?;
    let access = || MobileAccess {
        connection: connection.clone(),
        peer: binding.clone(),
        project: project.clone(),
    };
    connection
        .with_authorized_read(project, &binding, now, || {
            Ok(client.while_current(project, || match command {
                MobileCommand::SnapshotResync => Some(MobileInbound::SnapshotResync),
                MobileCommand::ProjectOpen => Some(MobileInbound::ProjectOpen),
                MobileCommand::ProjectsOpen => Some(MobileInbound::ProjectsOpen),
                MobileCommand::ProjectChoose(chosen) => Some(MobileInbound::ProjectChoose(chosen)),
                MobileCommand::Terminals { on } => Some(MobileInbound::Terminals { on }),
                MobileCommand::TerminalWatch { window } => Some(MobileInbound::TerminalWatch {
                    window: window.filter(|window| allows_pane(window)),
                }),
                MobileCommand::ProjectAsk { id, ask } => {
                    Some(MobileInbound::ProjectAsk(Box::new(MobileAskRequest {
                        access: access(),
                        client_id: client_id.to_owned(),
                        id,
                        ask,
                    })))
                }
                MobileCommand::Screen { on } => Some(MobileInbound::Screen { on }),
                MobileCommand::ScreenFiles { have } => Some(MobileInbound::ScreenFiles { have }),
                MobileCommand::ScreenAsk { part, more } => Some(MobileInbound::ScreenAsk {
                    part,
                    more,
                    access: access(),
                }),
                MobileCommand::ScreenUpload {
                    id,
                    name,
                    mime_type,
                    size,
                } => Some(MobileInbound::ScreenUpload {
                    id,
                    name,
                    mime_type,
                    size,
                    access: access(),
                }),
                MobileCommand::ScreenUploadPart { id, data } => {
                    Some(MobileInbound::ScreenUploadPart { id, data })
                }
                MobileCommand::AuthProof {
                    challenge_id,
                    signature,
                } => Some(MobileInbound::AuthProof {
                    challenge_id,
                    signature,
                }),
                MobileCommand::TerminalSize { window, cols, rows } => {
                    allows_pane(&window).then(|| MobileInbound::TerminalSize { window, cols, rows })
                }
                MobileCommand::TerminalInput {
                    window,
                    data,
                    sequence,
                } => allows_pane(&window).then(|| {
                    MobileInbound::TerminalInput(MobileInputRequest::new(
                        connection.clone(),
                        client_id.to_owned(),
                        project.clone(),
                        sequence,
                        window,
                        data,
                    ))
                }),
            }))
        })?
        .flatten()
        .ok_or(MobileCommandError::Scope)
}

/// Longest wait before the session rechecks its authorization. Revocation
/// has no wakeup of its own, so this bounds how long a revoked session lives.
const AUTHORIZATION_RECHECK: Duration = Duration::from_secs(1);
/// Shortest time between two projections asked of the runtime.
const RESYNC_INTERVAL: Duration = Duration::from_secs(2);
/// Shortest time between two renewal challenges: as long as one is valid.
const RENEWAL_INTERVAL: Duration = Duration::from_secs(60);

/// Key presses of one session the PC works on at once. The rest wait here, in
/// order, so that the PC's own controls never stand behind them.
const INPUTS_AT_ONCE: usize = 16;
/// How long a phone that goes on with another project waits for what it typed
/// before, and how often that is looked at.
const LAST_INPUTS: Duration = Duration::from_secs(2);
const CHOICE_RECHECK: Duration = Duration::from_millis(50);
/// Longest text one session may have waiting: far more than a person pastes.
const MAX_WAITING_INPUT_BYTES: usize = 1024 * 1024;
/// What a waiting key press counts for besides its text.
const INPUT_OVERHEAD_BYTES: usize = 256;

/// How often a phone that shows its project gets the changes.
pub(crate) const VIEW_INTERVAL: Duration = Duration::from_secs(3);
/// The same while it shows several computers and none of their terminals.
const QUIET_VIEW_INTERVAL: Duration = Duration::from_secs(10);
/// How soon the list of projects is asked for again when it could not be read
/// and the phone waits to go on with one.
const LIST_AGAIN: Duration = Duration::from_secs(1);
/// The shortest time between two of them when its terminals begin and end
/// something.
const MOVED_VIEW_INTERVAL: Duration = Duration::from_millis(500);
/// How long the terminals wait for the page to say whether it shows them.
const FIRST_WORD: Duration = Duration::from_millis(500);
const MAX_WAITING_ASKS: usize = 8;
/// An ask without an outcome by then has none to wait for.
const ASK_LIFETIME: Duration = Duration::from_secs(60);

/// Larger than any datagram str0m sends or accepts.
pub(crate) const DATAGRAM_BYTES: usize = 2048;

/// Longest wait for the PC's goodbye to leave, sending included.
const GOODBYE_TIME: Duration = Duration::from_millis(500);

/// One authenticated connection, ready for `drive_peer`. `socket` holds the
/// UDP sockets whose addresses the Host offered as its candidates.
pub struct MobileSession {
    pub peer: HostWebRtcPeer,
    pub socket: HostSockets,
    pub connection: Arc<MobileConnection>,
    pub client_id: String,
    pub project: ProjectKey,
}

/// Why `drive_peer` returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MobileSessionEnd {
    /// The caller requested the stop.
    Stopped,
    /// The WebRTC connection or its data channel closed.
    PeerClosed,
    /// The Host closed the client queue.
    ClientClosed,
    /// The connection's authorization ended.
    Authorization(AuthorizationError),
    /// The UDP socket failed.
    Transport,
    /// The phone sent more than its terminals take.
    TooMuchInput,
}

/// Whether the page shows this terminal, as far as it said so.
fn watches(watched: &Option<Option<String>>, pane: &str) -> bool {
    watched
        .as_ref()
        .is_none_or(|window| window.as_deref() == Some(pane))
}

/// Whose screens a phone needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MobileScreens {
    All,
    /// Those of these terminals, or none.
    Of(Vec<String>),
}

impl MobileScreens {
    pub fn has(&self, pane: &str) -> bool {
        match self {
            Self::All => true,
            Self::Of(panes) => panes.iter().any(|one| one == pane),
        }
    }
}

/// A mobile client that needs the Project's current tab. The runtime replies
/// with it and, when `screens` is set, queues a terminal snapshot of each pane.
/// It names no authority; the session checks what it may send.
#[derive(Clone, Debug)]
pub struct MobileResync {
    pub client_id: String,
    pub project: ProjectKey,
    pub screens: MobileScreens,
    pub reply: mpsc::Sender<ProjectTabView>,
}

/// Drive one authenticated connection until it ends. While it runs, its
/// client is registered on `hub` for its Project: queued terminal events go
/// to the data channel through `MobileReadPump`, and admitted terminal input
/// goes to `submit_input`. Every turn first rechecks the read authorization.
/// `request_resync` is called once at the start, whenever the phone asks,
/// when dropped output must be repaired, and when the open windows changed. `request_project` is called for each
/// admitted ask, and every few seconds for the Project's talk, questions and
/// tasks once the phone asked for them. A phone that is allowed every project
/// may go on with another one: then the same runs for that project, as another
/// client, by a fresh proof of the phone's key. On return the client is unregistered
/// and the peer closed.
#[allow(clippy::too_many_arguments)]
pub async fn drive_peer(
    session: MobileSession,
    hub: ClientHub,
    mut submit_input: impl FnMut(Arc<MobileInputRequest>),
    mut request_resync: impl FnMut(MobileResync),
    mut request_project: impl FnMut(MobileProjectRequest),
    allows_pane: impl Fn(&str) -> bool,
    mut now: impl FnMut() -> u64,
    stop: watch::Receiver<bool>,
) -> MobileSessionEnd {
    let MobileSession {
        mut peer,
        socket,
        mut connection,
        client_id: first_client,
        mut project,
    } = session;
    let mut client_id = first_client.clone();
    let mut moves = 0_u64;
    let end = loop {
        // A phone in a pocket shows nothing: it must not count as an open page,
        // or the PC would keep its own notices back.
        let queue =
            hub.register_operation(client_id.clone(), ClientScope::Project(project.clone()));
        let end = match hub.capture_project_binding(&client_id) {
            Some(client) => {
                run_session(
                    &mut peer,
                    &socket,
                    &connection,
                    &hub,
                    &queue,
                    &client,
                    &client_id,
                    &project,
                    moves > 0,
                    &mut submit_input,
                    &mut request_resync,
                    &mut request_project,
                    &allows_pane,
                    &mut now,
                    stop.clone(),
                )
                .await
            }
            None => Err(MobileSessionEnd::ClientClosed),
        };
        hub.unregister(&client_id);
        match end {
            // Another client, so that nothing on its way to the one before
            // reaches the phone as part of this project.
            Ok(moved) => {
                (connection, project) = moved;
                moves += 1;
                client_id = format!("{first_client}-{moves}");
            }
            Err(end) => break end,
        }
    };
    // The phone would learn it only from the silence, some 20 seconds later.
    // One that hung up or fell silent itself is no longer alive here.
    if peer.is_alive() {
        say_goodbye(&mut peer, &socket).await;
    }
    peer.close();
    end
}

/// Tell the phone that the PC ended the connection. Nothing the phone sends
/// meanwhile is read.
pub(crate) async fn say_goodbye(peer: &mut HostWebRtcPeer, sockets: &HostSockets) {
    peer.hang_up();
    // One that cannot leave in time is lost: the phone notices the silence.
    let _ = tokio::time::timeout(GOODBYE_TIME, send_what_is_left(peer, sockets)).await;
}

async fn send_what_is_left(peer: &mut HostWebRtcPeer, sockets: &HostSockets) {
    let until = Instant::now() + GOODBYE_TIME;
    let mut datagram = vec![0; DATAGRAM_BYTES];
    loop {
        let next = loop {
            match peer.poll_output() {
                Ok(Output::Transmit(packet)) => {
                    sockets
                        .send(packet.source, packet.destination, &packet.contents)
                        .await;
                }
                Ok(Output::Timeout(next)) => break next,
                Ok(Output::Event(_)) => {}
                Err(_) => return,
            }
        };
        // The timeout is only looked at when this waits, and it never waits
        // while one datagram follows the other.
        if !peer.is_alive() || Instant::now() >= until {
            return;
        }
        let input = tokio::select! {
            received = sockets.recv_from(&mut datagram) => {
                let Ok((len, source, destination)) = received else {
                    return;
                };
                let Ok(contents) = datagram[..len].try_into() else {
                    continue;
                };
                let received = Receive { proto: Protocol::Udp, source, destination, contents };
                Input::Receive(Instant::now(), received)
            }
            () = tokio::time::sleep_until(next.into()) => {
                Input::Timeout(Instant::now())
            }
        };
        if peer.handle_input(input).is_err() {
            return;
        }
    }
}

/// Completes when the registration stops or the coordinator fails.
pub type RegistrationTask = tokio::task::JoinHandle<Result<(), RegistrationClientError>>;

/// Explicit PC selection for reconnects only. The stream must be connected
/// to the selected credential's coordinator, whose TLS identity is verified
/// by the registration client. No invite channel is exposed.
pub struct ReconnectRegistration {
    pub credential: LoadedHostCredential,
    pub tls: Arc<rustls::ClientConfig>,
    pub tcp: tokio::net::TcpStream,
    pub bind_ip: IpAddr,
    pub allows_pane: Arc<dyn Fn(&str) -> bool + Send + Sync>,
}

/// First start from an explicitly selected PC config. The device store
/// and credential must come from that same selection.
pub struct ConfiguredReconnect {
    pub config: MobileHostConfig,
    pub tls: Arc<rustls::ClientConfig>,
    pub tcp: tokio::net::TcpStream,
    pub bind_ip: IpAddr,
    pub allows_pane: Arc<dyn Fn(&str) -> bool + Send + Sync>,
}

/// Starts authenticated sessions on the Host runtime. Their terminal input
/// goes to the Host transport (`TransportState::send_mobile_input`), whose
/// final dispatch reaches the pane. Clones share one stop signal.
#[derive(Clone)]
pub struct MobileSessionLauncher {
    runtime: tokio::runtime::Handle,
    transport: TransportState,
    clients: ClientHub,
    stop: watch::Receiver<bool>,
    now: fn() -> u64,
}

impl MobileSessionLauncher {
    /// `now` is the trusted Unix time for every authorization check.
    pub fn new(
        runtime: tokio::runtime::Handle,
        transport: TransportState,
        clients: ClientHub,
        stop: watch::Receiver<bool>,
        now: fn() -> u64,
    ) -> Self {
        Self {
            runtime,
            transport,
            clients,
            stop,
            now,
        }
    }

    /// Install a restored Host only after the launcher accepts the start.
    /// Later registrations on the same Host use start_reconnects directly:
    /// the Host retains its device lock even after a network failure.
    pub fn start_configured_reconnects(
        &self,
        host: &mut MobileHost,
        selection: ConfiguredReconnect,
    ) -> Result<RegistrationTask, RegistrationClientError> {
        if self.is_stopped() {
            return Err(AuthorizationError::Disabled.into());
        }
        if host.has_registration() {
            return Err(RegistrationClientError::AlreadyRunning);
        }
        let (mut restored, credential) = host.prepare_restore(selection.config)?;
        let task = self.start_reconnects(
            &mut restored,
            ReconnectRegistration {
                credential,
                tls: selection.tls,
                tcp: selection.tcp,
                bind_ip: selection.bind_ip,
                allows_pane: selection.allows_pane,
            },
        )?;
        *host = restored;
        Ok(task)
    }

    /// Run one registration and its signal router together on the server
    /// runtime. Neither can outlive the other or the PC Host.
    pub fn start_reconnects(
        &self,
        host: &mut MobileHost,
        registration: ReconnectRegistration,
    ) -> Result<RegistrationTask, RegistrationClientError> {
        if self.is_stopped() {
            return Err(AuthorizationError::Disabled.into());
        }
        let mut lifetime = host.begin_registration()?;
        let authority = host.authorization().clone();
        let routes = ReconnectRoutes {
            host: registration.credential.binding().clone(),
            bind_ip: registration.bind_ip,
            authorization: authority.clone(),
            launcher: self.clone(),
            allows_pane: registration.allows_pane,
            now: self.now,
        };
        let mut stop = self.stop.clone();
        Ok(self.runtime.spawn(async move {
            let (events, incoming) = mpsc::channel(64);
            let (outgoing, signals) = mpsc::channel(64);
            let client = run_registration(
                authority, &registration.credential, registration.tls, registration.tcp,
                stop.clone(), mpsc::channel(1).1, signals, events,
            );
            tokio::select! {
                biased;
                _ = lifetime.changed() => Ok(()),
                _ = stop.wait_for(|stopped| *stopped) => Ok(()),
                result = client => result,
                _ = route_reconnects(routes, incoming, outgoing) => Err(RegistrationClientError::Closed),
            }
        }))
    }

    pub(crate) fn runtime(&self) -> &tokio::runtime::Handle {
        &self.runtime
    }

    pub(crate) fn clock(&self) -> fn() -> u64 {
        self.now
    }

    /// Resolves when the Host stops its sessions.
    pub(crate) async fn stopped(&self) {
        let mut stop = self.stop.clone();
        // A dropped sender also stops every session.
        let _ = stop.wait_for(|stopped| *stopped).await;
    }

    /// Whether the Host stopped its sessions. A session launched afterwards
    /// ends at once.
    pub fn is_stopped(&self) -> bool {
        // A dropped sender also stops every session.
        *self.stop.borrow() || self.stop.has_changed().is_err()
    }

    /// Drive `session` until it ends, scoped to the panes `allows_pane`
    /// admits.
    pub fn launch(
        &self,
        session: MobileSession,
        allows_pane: impl Fn(&str) -> bool + Send + Sync + 'static,
    ) -> tokio::task::JoinHandle<MobileSessionEnd> {
        let (transport, resync) = (self.transport.clone(), self.transport.clone());
        let project = self.transport.clone();
        self.runtime.spawn(drive_peer(
            session,
            self.clients.clone(),
            move |request| transport.send_mobile_input(request),
            move |request| resync.send_mobile_resync(request),
            move |request| project.send_mobile_project(request),
            allows_pane,
            self.now,
            self.stop.clone(),
        ))
    }
}

/// One connection the coordinator announced as an approved device's
/// reconnect, after the registration client bound it to that device on the
/// ledger (`claim_reconnect`). `socket` is bound to the IP the Host offers as
/// its only candidate.
pub struct MobileReconnect {
    pub host: HostBinding,
    pub connection_id: Uuid,
    pub device_id: String,
    pub client_id: String,
    pub socket: UdpSocket,
    pub authorization: Arc<RwLock<MobileAuthorization>>,
}

/// Why `establish_reconnect` returned no session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum EstablishError {
    #[error("the reconnect signals ended or arrived out of order")]
    Signal,
    #[error("the mobile WebRTC peer failed")]
    Peer,
    #[error("the mobile UDP socket failed")]
    Transport,
    #[error(transparent)]
    Authorization(AuthorizationError),
}

/// Turn one reconnect's relayed signals into an authenticated session for
/// `drive_peer`. The browser's offer gets the Host answer; ICE, DTLS and the
/// data channel then come up over `socket`. Only then does the Host send an
/// `auth_challenge` bound to the verified peer, and only the matching
/// `auth_proof` from the device's key yields the session. Data channel frames
/// before that are dropped unread. The caller bounds the whole exchange by
/// dropping this future; the returned session must be driven at once.
pub async fn establish_reconnect(
    reconnect: MobileReconnect,
    mut signals: mpsc::Receiver<BrowserSignal>,
    outbound: mpsc::Sender<OutboundSignal>,
    mut now: impl FnMut() -> u64,
) -> Result<MobileSession, EstablishError> {
    let MobileReconnect {
        host,
        connection_id,
        device_id,
        client_id,
        socket,
        authorization,
    } = reconnect;
    let send = |signal| {
        let outbound = &outbound;
        async move {
            outbound
                .send(OutboundSignal {
                    connection_id,
                    signal,
                })
                .await
                .map_err(|_| EstablishError::Signal)
        }
    };
    let local = socket.local_addr().map_err(|_| EstablishError::Transport)?;
    let Some(BrowserSignal::Offer { sdp }) = signals.recv().await else {
        return Err(EstablishError::Signal);
    };
    let candidate = Candidate::host(local, "udp").map_err(|_| EstablishError::Transport)?;
    let (mut peer, answer) =
        HostWebRtcPeer::accept_offer(host, connection_id, &sdp, candidate, Instant::now())
            .map_err(|_| EstablishError::Peer)?;
    send(HostSignal::Answer { sdp: answer }).await?;

    let mut open = false;
    let mut challenge: Option<(String, ProjectKey)> = None;
    let mut datagram = vec![0; DATAGRAM_BYTES];
    loop {
        let deadline = loop {
            match peer.poll_output().map_err(|_| EstablishError::Peer)? {
                Output::Transmit(packet) => {
                    socket
                        .send_to(&packet.contents, packet.destination)
                        .await
                        .map_err(|_| EstablishError::Transport)?;
                }
                Output::Timeout(deadline) => break deadline,
                Output::Event(Event::ChannelOpen(_, _)) => open = true,
                // Nothing from the browser is read before it is authenticated.
                Output::Event(_) => {}
            }
        };
        if open && challenge.is_none() {
            let binding = peer.peer_binding().ok_or(EstablishError::Peer)?;
            let (issued, project) = {
                let mut authority = authorization
                    .write()
                    .map_err(|_| EstablishError::Authorization(AuthorizationError::Unavailable))?;
                let project = authority
                    .devices()
                    .into_iter()
                    .find(|device| device.id() == device_id)
                    .map(|device| ProjectKey::parse(device.project()))
                    .ok_or(EstablishError::Authorization(
                        AuthorizationError::UnknownDevice,
                    ))?
                    .map_err(|_| {
                        EstablishError::Authorization(AuthorizationError::InvalidDevice)
                    })?;
                let issued = authority
                    .challenge_peer_bound(&device_id, &project, &binding, now())
                    .map_err(EstablishError::Authorization)?;
                (issued, project)
            };
            let signing_payload = String::from_utf8(issued.signing_payload)
                .map_err(|_| EstablishError::Authorization(AuthorizationError::Unavailable))?;
            send(HostSignal::AuthChallenge {
                challenge_id: issued.id.clone(),
                signing_payload,
            })
            .await?;
            challenge = Some((issued.id, project));
        }

        tokio::select! {
            signal = signals.recv() => match signal {
                Some(BrowserSignal::Candidate { candidate, sdp_mid, sdp_m_line_index }) => {
                    // A rejected candidate, such as mDNS, leaves the peer usable.
                    let _ = peer.add_remote_candidate(
                        &candidate,
                        sdp_mid.as_deref(),
                        sdp_m_line_index,
                    );
                }
                Some(BrowserSignal::EndOfCandidates {}) => {}
                Some(BrowserSignal::AuthProof { challenge_id, signature }) => {
                    let Some((issued, project)) = challenge.take() else {
                        return Err(EstablishError::Signal);
                    };
                    if challenge_id != issued {
                        return Err(EstablishError::Signal);
                    }
                    let binding = peer.peer_binding().ok_or(EstablishError::Peer)?;
                    let session = authorization
                        .write()
                        .map_err(|_| EstablishError::Authorization(AuthorizationError::Unavailable))?
                        .authenticate_peer_bound(&issued, &binding, &signature, now())
                        .map_err(EstablishError::Authorization)?;
                    return Ok(MobileSession {
                        peer,
                        socket: socket.into(),
                        connection: Arc::new(MobileConnection::new(authorization, session)),
                        client_id,
                        project,
                    });
                }
                _ => return Err(EstablishError::Signal),
            },
            received = socket.recv_from(&mut datagram) => {
                let (len, source) = received.map_err(|_| EstablishError::Transport)?;
                let Ok(contents) = datagram[..len].try_into() else {
                    continue;
                };
                let input = Input::Receive(
                    Instant::now(),
                    Receive {
                        proto: Protocol::Udp,
                        source,
                        destination: local,
                        contents,
                    },
                );
                peer.handle_input(input).map_err(|_| EstablishError::Peer)?;
            }
            _ = tokio::time::sleep_until(deadline.into()) => {
                peer.handle_input(Input::Timeout(Instant::now()))
                    .map_err(|_| EstablishError::Peer)?;
            }
        }
    }
}

/// Longest a reconnect may take from its announcement to an authenticated
/// session; a slower connection is dropped.
const ESTABLISH_TIMEOUT: Duration = Duration::from_secs(30);
/// Signals one connection may have pending: every candidate it may trickle,
/// plus its offer, end of candidates and proof.
const CONNECTION_SIGNALS: usize = MAX_CANDIDATES + 4;

/// What `route_reconnects` needs to establish and drive reconnects.
pub struct ReconnectRoutes {
    pub host: HostBinding,
    /// The address each connection's UDP socket binds, and so the only Host
    /// candidate it offers.
    pub bind_ip: IpAddr,
    pub authorization: Arc<RwLock<MobileAuthorization>>,
    pub launcher: MobileSessionLauncher,
    /// The panes every routed session may read and write.
    pub allows_pane: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    pub now: fn() -> u64,
}

/// Route the registration's connection events until `events` closes. Each
/// announced reconnect is established on its own task from its relayed
/// signals, within `ESTABLISH_TIMEOUT`, and its session handed to the
/// launcher. A closed connection, signals of a connection never announced as
/// a reconnect, and claimed (pairing) connections get no Host signal. A
/// connection whose signals back up is dropped. Returning aborts every
/// reconnect still being established; launched sessions are the launcher's.
pub async fn route_reconnects(
    routes: ReconnectRoutes,
    mut events: mpsc::Receiver<ConnectionEvent>,
    outbound: mpsc::Sender<OutboundSignal>,
) {
    let routes = Arc::new(routes);
    let mut connections: HashMap<Uuid, mpsc::Sender<BrowserSignal>> = HashMap::new();
    let mut establishing = tokio::task::JoinSet::new();
    loop {
        let event = tokio::select! {
            event = events.recv() => event,
            Some(_) = establishing.join_next() => continue,
        };
        match event {
            None => break,
            Some(ConnectionEvent::Reconnect {
                connection_id,
                device_id,
            }) => {
                if connections.contains_key(&connection_id) {
                    continue;
                }
                let (signals, signal_rx) = mpsc::channel(CONNECTION_SIGNALS);
                connections.insert(connection_id, signals);
                let routes = routes.clone();
                let outbound = outbound.clone();
                establishing.spawn(async move {
                    let Ok(socket) = UdpSocket::bind(SocketAddr::new(routes.bind_ip, 0)).await
                    else {
                        return;
                    };
                    let reconnect = MobileReconnect {
                        host: routes.host.clone(),
                        connection_id,
                        device_id: device_id.to_string(),
                        client_id: format!("mobile-{connection_id}"),
                        socket,
                        authorization: routes.authorization.clone(),
                    };
                    let established = tokio::time::timeout(
                        ESTABLISH_TIMEOUT,
                        establish_reconnect(reconnect, signal_rx, outbound, routes.now),
                    )
                    .await;
                    if let Ok(Ok(session)) = established {
                        let allows_pane = routes.allows_pane.clone();
                        routes
                            .launcher
                            .launch(session, move |pane: &str| allows_pane(pane));
                    }
                });
            }
            Some(ConnectionEvent::Signal {
                connection_id,
                signal,
            }) => {
                if let Some(signals) = connections.get(&connection_id) {
                    if signals.try_send(signal).is_err() {
                        connections.remove(&connection_id);
                    }
                }
            }
            Some(ConnectionEvent::Closed { connection_id }) => {
                connections.remove(&connection_id);
            }
            // Pairing a claimed connection is not served here.
            Some(ConnectionEvent::Claimed { .. }) => {}
        }
    }
    establishing.shutdown().await;
}

/// Ask the phone to prove its key again, or for `another` project. `None`: the
/// channel is busy, so the next turn tries again.
fn send_renewal(
    peer: &mut HostWebRtcPeer,
    connection: &MobileConnection,
    another: Option<&ProjectKey>,
    binding: &PeerBinding,
    now: u64,
) -> Result<Option<String>, MobileSessionEnd> {
    let challenge = match another {
        Some(project) => connection.challenge_for(project, binding, now),
        None => connection.challenge_renewal(binding, now),
    };
    let challenge = challenge.map_err(MobileSessionEnd::Authorization)?;
    let frame = String::from_utf8(challenge.signing_payload)
        .ok()
        .and_then(|signing_payload| {
            encode_text_frame(&HostSignal::AuthChallenge {
                challenge_id: challenge.id.clone(),
                signing_payload,
            })
            .ok()
        })
        .ok_or(MobileSessionEnd::PeerClosed)?;
    match peer.try_send_text(&frame) {
        Ok(true) => Ok(Some(challenge.id)),
        Ok(false) => {
            connection.drop_challenge(&challenge.id);
            Ok(None)
        }
        Err(_) => Err(MobileSessionEnd::PeerClosed),
    }
}

/// The same phone on the same connection, now for another project.
type Moved = (Arc<MobileConnection>, ProjectKey);

/// Another project that the phone chose, on its way.
enum Choice {
    /// The runtime is asked whether it is open.
    Asked(ProjectKey),
    /// It is. The phone has to prove its key for it.
    Open(ProjectKey),
    Challenged {
        id: String,
        project: ProjectKey,
    },
    Proven {
        moved: Moved,
        since: Instant,
    },
}

impl Choice {
    fn is_asked(&self) -> bool {
        matches!(self, Self::Asked(_))
    }

    fn is_proof_of(&self, challenge_id: &str) -> bool {
        matches!(self, Self::Challenged { id, .. } if id == challenge_id)
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_session(
    peer: &mut HostWebRtcPeer,
    socket: &HostSockets,
    connection: &Arc<MobileConnection>,
    hub: &ClientHub,
    queue: &ClientQueue,
    client: &ClientProjectBinding,
    client_id: &str,
    project: &ProjectKey,
    has_moved: bool,
    mut submit_input: impl FnMut(Arc<MobileInputRequest>),
    mut request_resync: impl FnMut(MobileResync),
    mut request_project: impl FnMut(MobileProjectRequest),
    allows_pane: impl Fn(&str) -> bool,
    mut now: impl FnMut() -> u64,
    mut stop: watch::Receiver<bool>,
) -> Result<Moved, MobileSessionEnd> {
    let mut pump = MobileReadPump::new(project.clone());
    let mut datagram = vec![0; DATAGRAM_BYTES];
    let (tabs, mut projected) = mpsc::channel(1);
    let mut resync = false;
    let mut repair: Vec<String> = Vec::new();
    let mut first_word = Some(Instant::now() + FIRST_WORD);
    let mut on_their_way = MobileScreens::Of(Vec::new());
    let mut resynced_at = None;
    let mut renewal: Option<(String, Instant)> = None;
    let places = Arc::new(Semaphore::new(INPUTS_AT_ONCE));
    let mut waiting: VecDeque<MobileInputRequest> = VecDeque::new();
    let mut waiting_bytes = 0;
    let mut project_open = false;
    let mut viewed_at = None;
    let mut view: Option<mpsc::Receiver<MobileProjectView>> = None;
    let mut updating = hub.updating();
    let mut said_updating = false;
    let mut projects_open = false;
    let mut listed_at = None;
    let mut list: Option<mpsc::Receiver<Vec<MobileProjectRow>>> = None;
    let mut choice: Option<Choice> = None;
    if has_moved {
        // Whatever comes after this is of the project the phone chose.
        pump.push_choice(project, None);
    }
    loop {
        if *stop.borrow_and_update() {
            return Err(MobileSessionEnd::Stopped);
        }
        let Some(binding) = peer.peer_binding() else {
            return Err(MobileSessionEnd::PeerClosed);
        };
        if let Err(error) = connection.with_authorized_read(project, &binding, &mut now, || Ok(()))
        {
            return Err(MobileSessionEnd::Authorization(error));
        }
        let time = now();
        // A phone that does not answer simply reaches the session's end.
        if connection.renewal_due(time)
            && renewal
                .as_ref()
                .is_none_or(|(_, sent)| sent.elapsed() >= RENEWAL_INTERVAL)
        {
            match send_renewal(peer, connection, None, &binding, time) {
                Ok(Some(id)) => renewal = Some((id, Instant::now())),
                Ok(None) => {}
                Err(end) => return Err(end),
            }
        }
        match &choice {
            Some(Choice::Open(chosen)) => {
                match send_renewal(peer, connection, Some(chosen), &binding, time) {
                    Ok(Some(id)) => {
                        choice = Some(Choice::Challenged {
                            id,
                            project: chosen.clone(),
                        });
                    }
                    Ok(None) => {}
                    Err(end) => return Err(end),
                }
            }
            // What was typed before still belongs to this project, and is
            // taken only while this client is there.
            Some(Choice::Proven { since, .. })
                if (waiting.is_empty() && places.available_permits() == INPUTS_AT_ONCE)
                    || since.elapsed() >= LAST_INPUTS =>
            {
                if let Some(Choice::Proven { moved, .. }) = choice.take() {
                    return Ok(moved);
                }
            }
            _ => {}
        }
        // The connection ends by it, and the page tells that from a fault.
        let is_updating = *updating.borrow_and_update();
        if is_updating != said_updating {
            let word = serde_json::json!({ "type": "updating", "on": is_updating });
            match peer.try_send_text(&word.to_string()) {
                Ok(true) => said_updating = is_updating,
                Ok(false) => {}
                Err(_) => return Err(MobileSessionEnd::PeerClosed),
            }
        }
        if first_word.is_some_and(|until| until <= Instant::now()) {
            first_word = None;
            resync = !pump.quiet;
        }
        if let Some(tab) = projected.try_recv().ok().filter(|_| !pump.quiet) {
            let opened = pump.push_projection(&tab, &allows_pane).into_iter();
            repair.extend(opened.filter(|pane| !on_their_way.has(pane)));
        }
        pump.push_grids(|pane| hub.pane_grid(project, pane));
        // Only what is missing: all the others once more would hold up the
        // same slow link, and then more goes missing.
        repair.extend(pump.take_repair_panes());
        // A phone or a slow link must not make the runtime project endlessly.
        if (resync || pump.outdated || !repair.is_empty())
            && resynced_at.is_none_or(|at: Instant| at.elapsed() >= RESYNC_INTERVAL)
        {
            let all = std::mem::take(&mut resync);
            let missing = std::mem::take(&mut repair);
            pump.outdated = false;
            let screens = match &pump.watched {
                _ if !all => MobileScreens::Of(missing),
                None => MobileScreens::All,
                Some(window) => MobileScreens::Of(window.iter().cloned().collect()),
            };
            on_their_way = screens.clone();
            if all {
                pump.sent_projection = None;
            }
            resynced_at = Some(Instant::now());
            request_resync(MobileResync {
                client_id: client_id.to_owned(),
                project: project.clone(),
                screens,
                reply: tabs.clone(),
            });
        }
        let every = if pump.quiet {
            QUIET_VIEW_INTERVAL
        } else {
            VIEW_INTERVAL
        };
        let every = if pump.moved {
            MOVED_VIEW_INTERVAL
        } else {
            every
        };
        let old = viewed_at.is_none_or(|at: Instant| at.elapsed() >= every);
        if project_open && view.is_none() && (old || std::mem::take(&mut pump.asked)) {
            viewed_at = Some(Instant::now());
            pump.moved = false;
            let (reply, received) = mpsc::channel(1);
            view = Some(received);
            request_project(MobileProjectRequest::View {
                project: project.clone(),
                reply,
            });
        }
        let is_choosing = choice.as_ref().is_some_and(Choice::is_asked);
        let every = if is_choosing {
            LIST_AGAIN
        } else {
            QUIET_VIEW_INTERVAL
        };
        if (projects_open || is_choosing)
            && list.is_none()
            && listed_at.is_none_or(|at: Instant| at.elapsed() >= every)
        {
            listed_at = Some(Instant::now());
            if connection.has_all_projects() {
                let (reply, received) = mpsc::channel(1);
                list = Some(received);
                request_project(MobileProjectRequest::Projects { reply });
            } else {
                pump.push_projects(None);
                if let Some(Choice::Asked(chosen)) = choice.take_if(|one| one.is_asked()) {
                    pump.push_choice(&chosen, Some("one_project"));
                }
            }
        }
        match pump.pump(queue, peer, connection, client, &mut now, &allows_pane) {
            Ok(MobileReadPumpStatus::Closed) => return Err(MobileSessionEnd::ClientClosed),
            Ok(_) => {}
            Err(MobileReadSendError::Authorization(error)) => {
                return Err(MobileSessionEnd::Authorization(error))
            }
            Err(_) => return Err(MobileSessionEnd::PeerClosed),
        }

        let deadline = loop {
            match peer.poll_output() {
                Err(_) => return Err(MobileSessionEnd::PeerClosed),
                Ok(Output::Transmit(packet)) => {
                    socket
                        .send(packet.source, packet.destination, &packet.contents)
                        .await;
                }
                Ok(Output::Timeout(deadline)) => break deadline,
                Ok(Output::Event(Event::ChannelData(data))) => {
                    match admit_command(
                        &data.data,
                        data.binary,
                        peer,
                        connection,
                        client,
                        client_id,
                        project,
                        &mut now,
                        &allows_pane,
                    ) {
                        Ok(MobileInbound::TerminalInput(request)) => {
                            waiting_bytes += request.data().len() + INPUT_OVERHEAD_BYTES;
                            if waiting_bytes > MAX_WAITING_INPUT_BYTES {
                                return Err(MobileSessionEnd::TooMuchInput);
                            }
                            waiting.push_back(request);
                        }
                        Ok(MobileInbound::TerminalSize { window, cols, rows }) => {
                            if let Some((cols, rows)) =
                                hub.take_pane_grid(project, &window, cols, rows)
                            {
                                request_project(MobileProjectRequest::Resize {
                                    project: project.clone(),
                                    window,
                                    cols,
                                    rows,
                                });
                            }
                        }
                        Ok(MobileInbound::SnapshotResync) => resync = true,
                        Ok(MobileInbound::Terminals { on }) => {
                            pump.show_terminals(on);
                            first_word = None;
                            resync = on;
                        }
                        Ok(MobileInbound::TerminalWatch { window }) => {
                            repair.clear();
                            pump.watch(window);
                            first_word = None;
                            // Its screen now, and the list of all in any case.
                            resync = !pump.quiet;
                            resynced_at = None;
                        }
                        Ok(MobileInbound::ProjectOpen) => {
                            // A page that shows terminals starts with this.
                            first_word = first_word.map(|_| Instant::now());
                            if !std::mem::replace(&mut project_open, true) {
                                pump.push_computer(&crate::process::current_hostname());
                            }
                        }
                        Ok(MobileInbound::ProjectsOpen) => {
                            projects_open = true;
                            listed_at = None;
                        }
                        Ok(MobileInbound::ProjectChoose(chosen)) => {
                            // One at a time; the phone waits for the answer.
                            if choice.is_none() {
                                choice = Some(Choice::Asked(chosen));
                                (listed_at, list) = (None, None);
                            }
                        }
                        Ok(MobileInbound::ProjectAsk(request)) => {
                            if pump.start_ask(request.id) {
                                request_project(MobileProjectRequest::Ask(request));
                            }
                        }
                        Ok(MobileInbound::Screen { on: true }) => {
                            pump.screen.open(hub, client_id, project);
                        }
                        Ok(MobileInbound::Screen { on: false }) => pump.screen.close(),
                        Ok(MobileInbound::ScreenFiles { have }) => {
                            if let Some(request) = pump.screen.ask_files(have) {
                                request_project(request);
                            }
                        }
                        Ok(MobileInbound::ScreenAsk { part, more, access }) => {
                            if let Some(request) = pump.screen.take(&part, more, access) {
                                request_project(request);
                            }
                        }
                        Ok(MobileInbound::ScreenUpload {
                            id,
                            name,
                            mime_type,
                            size,
                            access,
                        }) => {
                            if let Some(upload) =
                                pump.screen.begin_upload(id, name, mime_type, size)
                            {
                                request_project(MobileProjectRequest::ScreenUpload {
                                    access,
                                    upload: Arc::new(upload),
                                });
                            }
                        }
                        Ok(MobileInbound::ScreenUploadPart { id, data }) => {
                            pump.screen.upload_part(id, data);
                        }
                        Ok(MobileInbound::AuthProof {
                            challenge_id,
                            signature,
                        }) => {
                            if let Some(Choice::Challenged { project, .. }) =
                                choice.take_if(|one| one.is_proof_of(&challenge_id))
                            {
                                let next = connection.go_on_with(
                                    &project,
                                    &challenge_id,
                                    &binding,
                                    &signature,
                                    now(),
                                );
                                match next {
                                    Ok(next) => {
                                        choice = Some(Choice::Proven {
                                            moved: (Arc::new(next), project),
                                            since: Instant::now(),
                                        });
                                    }
                                    Err(error) => {
                                        return Err(MobileSessionEnd::Authorization(error))
                                    }
                                }
                            }
                            // An answer to an earlier challenge changes nothing.
                            if renewal.as_ref().is_some_and(|(id, _)| *id == challenge_id) {
                                renewal = None;
                                if let Err(error) =
                                    connection.renew(&challenge_id, &binding, &signature, now())
                                {
                                    return Err(MobileSessionEnd::Authorization(error));
                                }
                            }
                        }
                        Err(MobileCommandError::Invalid(_) | MobileCommandError::Scope) => {}
                        Err(MobileCommandError::Authorization(error)) => {
                            return Err(MobileSessionEnd::Authorization(error))
                        }
                        Err(MobileCommandError::Transport(_)) => {
                            return Err(MobileSessionEnd::PeerClosed)
                        }
                    }
                }
                Ok(Output::Event(_)) => {}
            }
        };
        let deadline = deadline.min(Instant::now() + AUTHORIZATION_RECHECK);
        let deadline = first_word.map_or(deadline, |until| deadline.min(until));
        let deadline = match choice {
            Some(Choice::Open(_) | Choice::Proven { .. }) => {
                deadline.min(Instant::now() + CHOICE_RECHECK)
            }
            _ => deadline,
        };

        tokio::select! {
            Ok(place) = places.clone().acquire_owned(), if !waiting.is_empty() => {
                if let Some(request) = waiting.pop_front() {
                    waiting_bytes -= request.data().len() + INPUT_OVERHEAD_BYTES;
                    submit_input(Arc::new(request.with_place(place)));
                }
            }
            changed = stop.changed() => {
                if changed.is_err() {
                    return Err(MobileSessionEnd::Stopped);
                }
            }
            received = socket.recv_from(&mut datagram) => {
                let Ok((len, source, local)) = received else {
                    return Err(MobileSessionEnd::Transport);
                };
                let Ok(contents) = datagram[..len].try_into() else {
                    continue;
                };
                let input = Input::Receive(
                    Instant::now(),
                    Receive {
                        proto: Protocol::Udp,
                        source,
                        destination: local,
                        contents,
                    },
                );
                if peer.handle_input(input).is_err() {
                    return Err(MobileSessionEnd::PeerClosed);
                }
            }
            _ = tokio::time::sleep_until(deadline.into()) => {
                if peer.handle_input(Input::Timeout(Instant::now())).is_err() {
                    return Err(MobileSessionEnd::PeerClosed);
                }
            }
            _ = queue.wait_ready() => {}
            _ = pump.screen.wait() => {}
            Ok(()) = updating.changed() => {}
            Some(tab) = projected.recv() => {
                if !pump.quiet {
                    let opened = pump.push_projection(&tab, &allows_pane).into_iter();
                    repair.extend(opened.filter(|pane| !on_their_way.has(pane)));
                }
            }
            received = async { list.as_mut().expect("a list is awaited").recv().await }, if list.is_some() => {
                list = None;
                if let Some(rows) = received {
                    if let Some(Choice::Asked(chosen)) = choice.take_if(|one| one.is_asked()) {
                        if rows.iter().any(|row| row.key == chosen.as_str()) {
                            choice = Some(Choice::Open(chosen));
                        } else {
                            pump.push_choice(&chosen, Some("closed"));
                        }
                    }
                    pump.push_projects(Some(rows));
                }
            }
            received = async { view.as_mut().expect("a view is awaited").recv().await }, if view.is_some() => {
                view = None;
                if let Some(received) = received {
                    pump.push_view(received);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    use gwt_core::repo_hash::ProjectKey;

    use super::{
        allows_backend_event, build_mobile_snapshot, decode_command, encode_mobile_snapshot,
        MobileCommand, MobileReadDelivery, MobileReadError, MobileSnapshotError, FRAME_CHUNK_BYTES,
        MAX_SNAPSHOT_BYTES,
    };
    use crate::{
        mobile_host::transport::MAX_FRAME_BYTES,
        persistence::{default_workspace_state, ProjectKind, WindowPlacement, WindowState},
        project_runtime::agent_dispatch::collect_running_agents,
        project_transport::{ClientHub, ClientScope, DrainStep, OutboundEvent},
        protocol::{
            AppStateView, BackendEvent, HubStateView, ProjectExecutionStatusView, ProjectTabView,
            RecentProjectView, RunningAgentSummary, WorkspaceHistoryView, WorkspaceView,
        },
    };

    fn project_tab(project: &ProjectKey) -> ProjectTabView {
        ProjectTabView {
            id: "tab-1".into(),
            project_key: project.to_string(),
            title: "Project".into(),
            project_root: "/project".into(),
            place_names: Vec::new(),
            project_scope: project.to_string(),
            kind: ProjectKind::Git,
            workspace: WorkspaceView {
                windows: default_workspace_state().windows,
                work_items: Vec::new(),
                launches: Vec::new(),
                not_resumed: Vec::new(),
            },
            running_agent_count: 0,
            running_agents: Vec::new(),
            execution: None,
        }
    }

    #[test]
    fn builds_a_snapshot_from_only_the_authorized_project_and_panes() {
        let project = ProjectKey::parse("0123456789abcdef").unwrap();
        let foreign = ProjectKey::parse("fedcba9876543210").unwrap();
        let mut tab = project_tab(&project);
        let allowed = &mut tab.workspace.windows[0];
        assert_eq!(allowed.id, "claude-1");
        allowed.dynamic_title = Some("Visible agent".into());
        allowed.is_pm = true;
        allowed.pm_activity = Some(crate::pm_activity::PmActivity::Starting);
        allowed.placement = WindowPlacement::IssuePreview {
            issue_window_id: "desktop-parent".into(),
            issue_number: 10,
        };
        let hidden = &mut tab.workspace.windows[1];
        hidden.dynamic_title = Some("Hidden agent".into());
        hidden.dynamic_title_detail = Some("private-branch".into());
        tab.running_agents = collect_running_agents(&tab.workspace.windows);
        tab.running_agent_count = tab.running_agents.len() as u32;
        assert_eq!(tab.running_agent_count, 2);
        tab.workspace.work_items.push(
            serde_json::from_value::<WorkspaceHistoryView>(serde_json::json!({
                "id": "work-1", "title": "Private Work", "status_category": "active",
                "created_at": "", "updated_at": "", "agents": [], "execution_containers": [],
                "board_refs": [], "related_workspace_ids": [], "events": []
            }))
            .unwrap(),
        );
        tab.execution = Some(
            serde_json::from_value::<ProjectExecutionStatusView>(serde_json::json!({
                "project_key": project.as_str(), "generation": 1, "revision": 1,
                "effective_state": "running", "start_reason": "private", "view_state": "ready",
                "lineage_summary": [], "observed_at": "", "degraded": false, "view_set_revision": 0
            }))
            .unwrap(),
        );

        let allows_pane = |id: &str| id == "claude-1";
        assert!(build_mobile_snapshot("1.0.0", &tab, &project, &foreign, allows_pane).is_none());
        let foreign_tab = project_tab(&foreign);
        assert!(
            build_mobile_snapshot("1.0.0", &foreign_tab, &project, &project, allows_pane).is_none()
        );
        // One whose program ended is no terminal for a phone any more.
        for ended in [
            WindowState::Stopped,
            WindowState::Error,
            WindowState::Interrupted,
        ] {
            let mut tab = tab.clone();
            tab.workspace.windows[0].status = ended;
            let event =
                build_mobile_snapshot("1.0.0", &tab, &project, &project, allows_pane).unwrap();
            let BackendEvent::WorkspaceState { workspace } = event else {
                panic!("expected a workspace snapshot");
            };
            assert!(workspace.tabs[0].workspace.windows.is_empty());
        }

        let event = build_mobile_snapshot("1.0.0", &tab, &project, &project, allows_pane).unwrap();
        assert!(allows_backend_event(
            &event,
            &project,
            &project,
            allows_pane
        ));
        let BackendEvent::WorkspaceState { workspace } = event else {
            panic!("expected a workspace snapshot");
        };
        let [tab] = workspace.tabs.as_slice() else {
            panic!("expected one project tab");
        };
        assert_eq!(workspace.app_version, "1.0.0");
        assert!(tab.execution.is_none());
        let [pane] = tab.workspace.windows.as_slice() else {
            panic!("expected one permitted pane");
        };
        assert_eq!(pane.id, "claude-1");
        assert!(!pane.is_pm);
        assert_eq!(pane.placement, WindowPlacement::Surface);
        assert_eq!(tab.running_agent_count, 1);
        assert_eq!(
            tab.running_agents,
            [RunningAgentSummary {
                display_name: "Visible agent".into(),
                branch: None,
            }]
        );
    }

    #[test]
    fn allows_only_a_single_project_snapshot_with_authorized_panes() {
        let project = ProjectKey::parse("0123456789abcdef").unwrap();
        let foreign = ProjectKey::parse("fedcba9876543210").unwrap();
        let mut workspace = AppStateView {
            app_version: "1.0.0".into(),
            tabs: vec![project_tab(&project)],
            active_tab_id: Some("tab-1".into()),
            recent_projects: Vec::new(),
        };
        let allows = |workspace, source| {
            allows_backend_event(
                &BackendEvent::WorkspaceState { workspace },
                &project,
                source,
                |id| id == "claude-1",
            )
        };
        assert!(!allows(workspace.clone(), &project));
        workspace.tabs[0].workspace.windows.truncate(1);
        assert!(allows(workspace.clone(), &project));
        assert!(!allows(workspace.clone(), &foreign));
        workspace.tabs.push(workspace.tabs[0].clone());
        assert!(!allows(workspace.clone(), &project));
        workspace.tabs.pop();
        workspace.recent_projects.push(RecentProjectView {
            path: "/other-project".into(),
            title: "Other Project".into(),
            kind: ProjectKind::Git,
            opened_at: None,
            folder_gone: false,
            project_key: Some(foreign.to_string()),
        });
        assert!(!allows(workspace.clone(), &project));
        workspace.recent_projects.clear();
        workspace.tabs[0].workspace.windows[0].pm_activity =
            Some(crate::pm_activity::PmActivity::Starting);
        assert!(!allows(workspace.clone(), &project));
        workspace.tabs[0].workspace.windows[0].pm_activity = None;
        workspace.tabs[0].project_key = foreign.to_string();
        assert!(!allows(workspace, &project));
    }

    #[test]
    fn round_trips_authorized_snapshot_through_bounded_frames() {
        let project = ProjectKey::parse("0123456789abcdef").unwrap();
        let foreign = ProjectKey::parse("fedcba9876543210").unwrap();
        let mut tab = project_tab(&project);
        tab.title = "端末".repeat(3_000);
        let allows_pane = |id: &str| id == "claude-1";
        let event = build_mobile_snapshot("1.0.0", &tab, &project, &project, allows_pane).unwrap();
        let snapshot_id = "gwt-_".repeat(25) + "end";
        let frames =
            encode_mobile_snapshot(&event, &snapshot_id, &project, &project, allows_pane).unwrap();
        assert!(frames.len() > 1);

        let mut assembled = Vec::new();
        for (index, frame) in frames.iter().enumerate() {
            assert!(frame.len() <= 16 * 1024);
            let message: serde_json::Value = serde_json::from_str(frame).unwrap();
            assert_eq!(message["type"], "snapshot_chunk");
            assert_eq!(message["snapshot_id"], snapshot_id);
            assert_eq!(message["index"], index);
            assert_eq!(message["count"], frames.len());
            let chunk = STANDARD
                .decode(message["data_base64"].as_str().unwrap())
                .unwrap();
            assert!(chunk.len() <= 12_000);
            assembled.extend(chunk);
        }
        assert_eq!(assembled, serde_json::to_vec(&event).unwrap());
        let max_frame = frames.iter().map(String::len).max().unwrap();
        println!(
            "{} snapshot bytes, {} frames, {max_frame} max frame bytes",
            assembled.len(),
            frames.len()
        );

        assert!(matches!(
            encode_mobile_snapshot(&event, &snapshot_id, &project, &foreign, allows_pane),
            Err(MobileSnapshotError::NotAllowed)
        ));
        assert!(matches!(
            encode_mobile_snapshot(&event, &snapshot_id, &project, &project, |_| false),
            Err(MobileSnapshotError::NotAllowed)
        ));
        let terminal = BackendEvent::TerminalSnapshot {
            id: "claude-1".into(),
            data_base64: "YQ==".into(),
        };
        assert!(matches!(
            encode_mobile_snapshot(&terminal, &snapshot_id, &project, &project, allows_pane),
            Err(MobileSnapshotError::NotAllowed)
        ));
        for invalid in ["", "line\nbreak", &"a".repeat(129)] {
            assert!(matches!(
                encode_mobile_snapshot(&event, invalid, &project, &project, allows_pane),
                Err(MobileSnapshotError::InvalidId)
            ));
        }
    }

    #[test]
    fn bounds_serialized_snapshot_at_four_mib() {
        let project = ProjectKey::parse("0123456789abcdef").unwrap();
        let tab = project_tab(&project);
        let mut event = build_mobile_snapshot("1.0.0", &tab, &project, &project, |_| true).unwrap();
        let remaining_bytes = 4 * 1024 * 1024 - serde_json::to_vec(&event).unwrap().len();
        let BackendEvent::WorkspaceState { workspace } = &mut event else {
            panic!("expected a workspace snapshot");
        };
        workspace.tabs[0]
            .title
            .push_str(&"a".repeat(remaining_bytes));
        let frames =
            encode_mobile_snapshot(&event, "snapshot-1", &project, &project, |_| true).unwrap();
        assert_eq!(frames.len(), 350);
        assert!(frames.iter().all(|frame| frame.len() <= 16 * 1024));

        let BackendEvent::WorkspaceState { workspace } = &mut event else {
            panic!("expected a workspace snapshot");
        };
        workspace.tabs[0].title.push('a');
        assert!(matches!(
            encode_mobile_snapshot(&event, "snapshot-1", &project, &project, |_| true),
            Err(MobileSnapshotError::TooLarge)
        ));
    }

    #[test]
    fn accepts_only_allowed_terminal_events_from_the_bound_project() {
        let project = ProjectKey::parse("0123456789abcdef").unwrap();
        let foreign = ProjectKey::parse("fedcba9876543210").unwrap();
        let allows = |event: &BackendEvent, source: &ProjectKey| {
            allows_backend_event(event, &project, source, |id| id == "pane-1")
        };
        let output = |id: &str| BackendEvent::TerminalOutput {
            id: id.into(),
            data_base64: "YQ==".into(),
        };
        assert!(allows(&output("pane-1"), &project));
        assert!(allows(
            &BackendEvent::TerminalSnapshot {
                id: "pane-1".into(),
                data_base64: "YQ==".into(),
            },
            &project,
        ));
        assert!(allows(
            &BackendEvent::TerminalPreview {
                id: "pane-1".into(),
                text: "a".into(),
            },
            &project,
        ));
        assert!(!allows(&output("pane-1"), &foreign));
        assert!(!allows(&output("pane-2"), &project));
        assert!(!allows(
            &BackendEvent::HubState {
                hub: HubStateView {
                    orphan_daemons: Vec::new(),
                    app_version: "1.0.0".into(),
                    device_name: "device".into(),
                    projects: Vec::new(),
                    recent_projects: Vec::new(),
                    github_limit: None,
                    github_sign_in: None,
                    github_app_stop: None,
                },
            },
            &project,
        ));
        assert!(!allows(
            &BackendEvent::ProjectViewChallenge {
                project_key: project.to_string(),
                generation: 1,
                nonce: "private".into(),
            },
            &project,
        ));
    }

    #[test]
    fn decodes_only_the_mobile_command_payload() {
        assert!(matches!(
            decode_command(br#"{"type":"snapshot_resync"}"#, false),
            Ok(MobileCommand::SnapshotResync)
        ));
        for sequence in [0, u64::MAX] {
            let frame = format!(
                r#"{{"type":"terminal_input","window":"pane-1","data":"日本\r","sequence":"{sequence}"}}"#
            );
            assert!(matches!(
                decode_command(frame.as_bytes(), false),
                Ok(MobileCommand::TerminalInput { window, data, sequence: decoded })
                    if window == "pane-1" && data == "日本\r" && decoded == sequence
            ));
        }
        assert!(matches!(
            decode_command(
                br#"{"type":"terminal_size","window":"pane-1","cols":45,"rows":28}"#,
                false
            ),
            Ok(MobileCommand::TerminalSize { window, cols: 45, rows: 28 }) if window == "pane-1"
        ));
    }

    #[test]
    fn rejects_binary_malformed_and_oversized_frames() {
        let snapshot = br#"{"type":"snapshot_resync"}"#;
        assert!(decode_command(snapshot, true).is_err());
        assert!(decode_command(b"{", false).is_err());
        let mut invalid_utf8 =
            br#"{"type":"terminal_input","window":"pane-1","sequence":"0","data":""#.to_vec();
        invalid_utf8.extend_from_slice(b"\xff\"}");
        assert!(decode_command(&invalid_utf8, false).is_err());

        let mut frame = snapshot.to_vec();
        frame.resize(MAX_FRAME_BYTES, b' ');
        assert!(decode_command(&frame, false).is_ok());
        frame.push(b' ');
        assert!(decode_command(&frame, false).is_err());
    }

    #[test]
    fn rejects_extra_authority_generic_commands_and_duplicate_fields() {
        for frame in [
            r#"{"type":"snapshot_resync","project":"other"}"#,
            r#"{"type":"terminal_input","window":"pane-1","data":"","sequence":"0","client":"other"}"#,
            r#"{"type":"terminal_input","window":"pane-1","data":"","sequence":"0","session":"other"}"#,
            r#"{"type":"terminal_input","window":"pane-1","data":"","sequence":"0","sequence":"1"}"#,
            r#"{"type":"snapshot_resync","type":"snapshot_resync"}"#,
            r#"{"type":"frontend_ready"}"#,
            r#"{"type":"pane_send_input","id":"pane-1","data":""}"#,
            r#"{"type":"stop_window","id":"pane-1"}"#,
            r#"{"type":"unknown"}"#,
            r#"{"type":"terminal_size","window":"pane-1","cols":-1,"rows":28}"#,
            r#"{"type":"terminal_size","window":"pane-1","cols":45,"rows":28,"project":"other"}"#,
            r#"["snapshot_resync"]"#,
            r#"["terminal_input","pane-1","","0"]"#,
        ] {
            assert!(decode_command(frame.as_bytes(), false).is_err(), "{frame}");
        }
    }

    #[test]
    fn queued_terminal_events_become_the_typed_delivery_frames() {
        let project = ProjectKey::parse("0123456789abcdef").unwrap();
        let hub = ClientHub::default();
        let queue = hub.register_scoped("client".into(), ClientScope::Project(project.clone()));
        let allows = |id: &str| id == "pane-1";
        let output = BackendEvent::TerminalOutput {
            id: "pane-1".into(),
            data_base64: STANDARD.encode(vec![b'a'; FRAME_CHUNK_BYTES + 1]),
        };
        let snapshot = BackendEvent::TerminalSnapshot {
            id: "pane-1".into(),
            data_base64: "QUJD".into(),
        };
        let preview = BackendEvent::TerminalPreview {
            id: "pane-1".into(),
            text: "日本\"\n".into(),
        };
        hub.dispatch(vec![
            OutboundEvent::project(project.clone(), output.clone()),
            OutboundEvent::project(project.clone(), snapshot.clone()),
            OutboundEvent::project(project.clone(), preview.clone()),
            OutboundEvent::reply(
                "client",
                BackendEvent::TerminalPreview {
                    id: "pane-3".into(),
                    text: "direct".into(),
                },
            ),
        ]);
        let next = || {
            let Some(DrainStep::Message {
                payload,
                source_project,
                ..
            }) = queue.try_next()
            else {
                panic!("expected a queued terminal event");
            };
            (payload, source_project)
        };

        let typed = [
            MobileReadDelivery::from_terminal_output(&output, &project, &project, allows).unwrap(),
            MobileReadDelivery::from_terminal_snapshot(
                &snapshot,
                "snapshot-1",
                &project,
                &project,
                allows,
            )
            .unwrap(),
            MobileReadDelivery::from_terminal_preview(&preview, &project, &project, allows)
                .unwrap(),
        ];
        assert_eq!(typed[0].frame_count(), 2);
        for expected in typed {
            let (payload, source) = next();
            let queued = MobileReadDelivery::from_queued_terminal(
                &payload,
                source.as_deref(),
                "snapshot-1",
                &project,
                allows,
            )
            .unwrap();
            assert_eq!(queued.project, expected.project);
            assert_eq!(queued.pane_ids, expected.pane_ids);
            assert_eq!(queued.frames, expected.frames);
        }

        let (payload, source) = next();
        assert!(source.is_none());
        assert!(matches!(
            MobileReadDelivery::from_queued_terminal(&payload, None, "s", &project, |_| true),
            Err(MobileReadError::NotAllowed)
        ));
        assert!(queue.try_next().is_none());
    }

    #[test]
    fn rejects_queued_events_outside_the_terminal_scope() {
        let project = ProjectKey::parse("0123456789abcdef").unwrap();
        let foreign = ProjectKey::parse("fedcba9876543210").unwrap();
        let queued = |payload: &str, source: Option<&ProjectKey>| {
            MobileReadDelivery::from_queued_terminal(payload, source, "s", &project, |id| {
                id == "pane-1"
            })
        };
        let preview = r#"{"kind":"terminal_preview","id":"pane-1","text":"a"}"#;
        assert!(queued(preview, Some(&project)).is_ok());

        // Without Host provenance the payload is never interpreted.
        assert!(matches!(
            queued("not json", None),
            Err(MobileReadError::NotAllowed)
        ));
        assert!(matches!(
            queued(preview, Some(&foreign)),
            Err(MobileReadError::NotAllowed)
        ));
        assert!(matches!(
            queued(
                r#"{"kind":"terminal_preview","id":"pane-2","text":"a"}"#,
                Some(&project)
            ),
            Err(MobileReadError::NotAllowed)
        ));
        for payload in [
            r#"{"kind":"workspace_state","workspace":{}}"#,
            r#"{"kind":"project_view_challenge","project_key":"0123456789abcdef","generation":1,"nonce":"n"}"#,
            r#"{"kind":"terminal_preview","id":"pane-1","text":"a","project":"fedcba9876543210"}"#,
            r#"{"kind":"terminal_output","id":"pane-1","data_base64":"YQ==","seq":1}"#,
            r#"{"kind":"terminal_preview","id":"pane-1","text":"a","text":"b"}"#,
            r#"{"kind":"terminal_preview","id":"pane-1"}"#,
            r#"["terminal_preview","pane-1","a"]"#,
            "not json",
        ] {
            assert!(
                matches!(
                    queued(payload, Some(&project)),
                    Err(MobileReadError::UnsupportedEvent)
                ),
                "{payload}"
            );
        }

        let oversized = format!(
            r#"{{"kind":"terminal_snapshot","id":"pane-1","data_base64":"{}"}}"#,
            "A".repeat(MAX_SNAPSHOT_BYTES)
        );
        assert!(matches!(
            queued(&oversized, Some(&project)),
            Err(MobileReadError::TooLarge)
        ));
        let preview = format!(
            r#"{{"kind":"terminal_preview","id":"pane-1","text":"{}"}}"#,
            "a".repeat(MAX_FRAME_BYTES)
        );
        assert!(matches!(
            queued(&preview, Some(&project)),
            Err(MobileReadError::TooLarge)
        ));
    }

    #[test]
    fn requires_a_decimal_u64_string_for_the_sequence() {
        for sequence in [
            r#""""#,
            r#""+1""#,
            r#""-1""#,
            r#"" 1""#,
            r#""1 ""#,
            r#""1e0""#,
            r#""18446744073709551616""#,
            "1",
        ] {
            let frame = format!(
                r#"{{"type":"terminal_input","window":"pane-1","data":"","sequence":{sequence}}}"#
            );
            assert!(decode_command(frame.as_bytes(), false).is_err(), "{frame}");
        }
    }
}
