//! Private project-owner wire data. Never contains capability or GUI authority.
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize)]
pub struct OwnerRequest {
    pub project_key: String,
    pub command: OwnerCommand,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum OwnerCommand {
    UpdateLayout {
        layout: crate::persistence::PersistedWindowRegistry,
    },
    CloseStoppedSession {
        session_id: String,
        expected: Box<gwt_agent::Session>,
    },
    Health,
    ListPanes,
    ContinueWork {
        client_id: String,
        operation_id: String,
        work_id: String,
    },
    PendingCancel {
        id: String,
        operation_id: String,
    },
    PromoteStandalone,
    LaunchShell {
        id: String,
        command: String,
        args: Vec<String>,
        cols: u16,
        rows: u16,
    },
    LaunchConfiguredShell {
        id: String,
        operation_id: String,
        config: Box<crate::launch_wizard::ShellLaunchConfig>,
        cols: u16,
        rows: u16,
    },
    RestoreSavedSession {
        id: String,
        operation_id: String,
        source_session_id: String,
        expected_source: Box<gwt_agent::Session>,
        origin: gwt_agent::SessionLaunchOrigin,
        cols: u16,
        rows: u16,
    },
    LaunchAgent {
        id: String,
        operation_id: String,
        tab_id: String,
        config: Box<gwt_agent::LaunchConfig>,
        #[serde(default)]
        metadata: Box<super::launch_payload::OwnerLaunchMetadata>,
        cols: u16,
        rows: u16,
    },
    Input {
        id: String,
        incarnation: u64,
        data: Vec<u8>,
    },
    SendInput {
        id: String,
        incarnation: u64,
        text: String,
    },
    Resize {
        id: String,
        incarnation: u64,
        cols: u16,
        rows: u16,
    },
    Snapshot {
        id: String,
        incarnation: u64,
    },
    Close {
        id: String,
        incarnation: u64,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum OwnerEvent {
    LaunchProgress {
        operation_id: String,
        id: String,
        incarnation: u64,
        message: String,
    },
    PreparationOutput {
        operation_id: String,
        id: String,
        incarnation: u64,
        data: Vec<u8>,
    },
    AgentStarted {
        id: String,
        incarnation: u64,
        session_id: String,
        awaiting_readiness: bool,
    },
    LaunchFailed {
        id: String,
        incarnation: u64,
        detail: String,
    },
    FocusExisting {
        id: String,
        incarnation: u64,
    },
    ContinueWorkOutcome {
        client_id: String,
        operation_id: String,
        work_id: String,
        outcome: crate::ContinueWorkOutcomeKind,
        message: Option<String>,
        error_code: Option<String>,
        retryable: bool,
    },
    Hook {
        event: crate::RuntimeHookEvent,
    },
    Notice {
        level: String,
        message: String,
        issue_number: Option<u64>,
    },
    Output {
        id: String,
        incarnation: u64,
        data: Vec<u8>,
        seq: u64,
        screen: String,
        screen_ansi: Vec<u8>,
        screen_seq: u64,
    },
    Status {
        id: String,
        incarnation: u64,
        status: crate::WindowProcessStatus,
        detail: Option<String>,
        exit_confirmed: bool,
        raw_status: crate::WindowProcessStatus,
        exit_code: Option<u32>,
    },
    WindowRemoved {
        id: String,
        incarnation: u64,
    },
    Closed {
        id: String,
        incarnation: u64,
        error: Option<String>,
    },
    Invalidated,
}

pub type OwnerReply = Result<serde_json::Value, String>;
