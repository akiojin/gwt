use gwt_agent::{ClaudeCodeOpenaiCompatInput, CustomCodingAgent, PresetDefinition};
use gwt_core::{
    coordination::{BoardEntry, BoardEntryKind},
    logging::LogEvent,
};
use serde::{Deserialize, Serialize};

/// Payload limits shared with the file attachment pipeline.
#[derive(Debug, Clone, Copy)]
pub struct ContentLimits {
    pub text_max_bytes: u64,
    pub binary_chunk_max_bytes: u64,
}

impl Default for ContentLimits {
    fn default() -> Self {
        Self {
            text_max_bytes: 5 * 1024 * 1024,
            binary_chunk_max_bytes: 10 * 1024 * 1024,
        }
    }
}

/// Project Reports cursor. A new reader starts a new epoch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PmReportsVersion {
    pub epoch: String,
    pub revision: u64,
}

fn serialize_board_entries<S: serde::Serializer>(
    entries: &[BoardEntry],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    // SPEC #5016 AC-019 (T-HTML-3): Board bodies travel as a typed node tree;
    // host-built HTML never reaches the wire.
    use crate::board_remote::markdown_tree::memoized_tree_value;
    let mut rendered = serde_json::to_value(entries).map_err(serde::ser::Error::custom)?;
    for (entry, value) in entries
        .iter()
        .zip(rendered.as_array_mut().into_iter().flatten())
    {
        if let Some(object) = value.as_object_mut() {
            object.remove("body_html");
            object.insert("body_tree".to_string(), memoized_tree_value(&entry.body));
        }
    }
    serde::Serialize::serialize(&rendered, serializer)
}

fn serialize_release_notes_entries<S: serde::Serializer>(
    entries: &[gwt_core::release_notes::ReleaseEntry],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    // SPEC #5016 AC-019 (T-HTML-3): send a typed node tree; the client maps
    // it to elements, so no HTML is assembled for the view.
    use crate::board_remote::markdown_tree::markdown_to_tree;
    let mut rendered = serde_json::to_value(entries).map_err(serde::ser::Error::custom)?;
    for (entry, value) in entries
        .iter()
        .zip(rendered.as_array_mut().into_iter().flatten())
    {
        for (section, value) in entry
            .sections
            .iter()
            .zip(value["sections"].as_array_mut().into_iter().flatten())
        {
            let markdown = section
                .items
                .iter()
                .map(|item| format!("- {item}\n"))
                .collect::<String>();
            value["body_tree"] = serde_json::to_value(markdown_to_tree(&markdown))
                .map_err(serde::ser::Error::custom)?;
        }
    }
    rendered.serialize(serializer)
}

use crate::{
    branch_cleanup::{BranchCleanupProgressPhase, BranchCleanupResultEntry},
    branch_list::BranchListEntry,
    daemon_runtime::RuntimeHookEvent,
    knowledge_bridge::{KnowledgeDetailView, KnowledgeKind, KnowledgeListItem},
    launch_wizard::{LaunchWizardAction, LaunchWizardView},
    persistence::{
        AgentKanbanLane, PersistedWindowState, ProjectKind, WindowProcessStatus, WindowSurfaceOwner,
    },
    preset::WindowPreset,
    project_notifications::NotificationCategory,
    scheduler::{MonitorNotificationTransition, SchedulerInboxItem, SchedulerStatusView},
};

#[derive(Deserialize)]
#[serde(untagged)]
enum U64OrDecimalString {
    Number(u64),
    Decimal(String),
}

fn deserialize_u64_or_decimal_string<'de, D>(deserializer: D) -> Result<u64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    match U64OrDecimalString::deserialize(deserializer)? {
        U64OrDecimalString::Number(value) => Ok(value),
        U64OrDecimalString::Decimal(value) => {
            value.parse::<u64>().map_err(serde::de::Error::custom)
        }
    }
}

fn deserialize_positive_capacity_override<'de, D>(
    deserializer: D,
) -> Result<Option<usize>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<usize>::deserialize(deserializer)?;
    if value == Some(0) {
        return Err(serde::de::Error::custom("manual capacity must be positive"));
    }
    Ok(value)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Hash)]
#[serde(rename_all = "snake_case")]
pub enum IndexSearchScope {
    Issues,
    Specs,
    Memory,
    Discussions,
    Board,
    Works,
    Reports,
    Files,
    #[serde(rename = "files-docs")]
    FilesDocs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum IndexSearchMatchMode {
    #[default]
    Semantic,
    AllTerms,
}

impl IndexSearchMatchMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Semantic => "semantic",
            Self::AllTerms => "all_terms",
        }
    }
}

impl IndexSearchScope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Issues => "issues",
            Self::Specs => "specs",
            Self::Memory => "memory",
            Self::Discussions => "discussions",
            Self::Board => "board",
            Self::Works => "works",
            Self::Reports => "reports",
            Self::Files => "files",
            Self::FilesDocs => "files-docs",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum IndexSearchTarget {
    Issue {
        number: u64,
    },
    Spec {
        spec_id: u64,
    },
    /// A specification kept as a file of the repository.
    SpecFile {
        id: String,
        path: String,
        /// SPEC Issues it was written from; empty when it never had one.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        issue_numbers: Vec<u64>,
    },
    Memory {
        heading: String,
        date: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        user_instruction: Option<Box<gwt_core::user_instruction::UserInstruction>>,
    },
    Discussion {
        heading: String,
        date: String,
    },
    Board {
        entry_id: String,
    },
    Work {
        work_id: String,
        /// The Issue this work belongs to: a work opens as its Issue.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        issue_number: Option<u64>,
    },
    Report {
        report_id: String,
        /// Board post that records this report; user instructions have none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        board_entry_id: Option<String>,
        created_at: String,
        report_type: String,
        source_kind: String,
        question: String,
        body: String,
        issue_numbers: Vec<u64>,
    },
    File {
        path: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IndexSearchResult {
    pub scope: IndexSearchScope,
    pub title: String,
    pub subtitle: String,
    pub preview: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub distance: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub match_mode: Option<IndexSearchMatchMode>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub matched_terms: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing_terms: Vec<String>,
    /// Text around the match, for the search window only: the command line
    /// output drops it so an agent's search does not grow.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub excerpt: Option<String>,
    pub target: IndexSearchTarget,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FocusCycleDirection {
    Forward,
    Backward,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BranchEntriesPhase {
    Inventory,
    Hydrated,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceResumeSource {
    Current,
    Journal,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum FileAttachment {
    NativePath {
        path: String,
    },
    Inline {
        filename: String,
        mime_type: Option<String>,
        size: u64,
        data_base64: String,
    },
    Uploaded {
        upload_id: String,
        filename: String,
        mime_type: Option<String>,
        size: u64,
    },
}

/// Public comparison tuple captured at attachment intent; never grants authority.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentExpectedTarget {
    pub project_key: String,
    pub session_id: String,
    pub host_id: String,
    pub runtime_incarnation: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentProgressPhase {
    Queued,
    Staging,
    Injecting,
    Attached,
    Failed,
    OutcomeUnknown,
}

/// Final, client-scoped result of one correlated `Continue work` operation.
///
/// The public result deliberately carries no Session, conversation, execution
/// binding, Host route, or capability identity. Those values are resolved and
/// verified by the current Host and remain internal authorization evidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContinueWorkOutcomeKind {
    FocusedExisting,
    ContinuedConversation,
    StartedWithHandoff,
    ConflictUnknown,
    Failed,
}

/// SPEC #1921 Phase 86 (#3813): wire shape of the agent process-tree
/// resource policy shared by `update_system_settings` and the
/// `system_settings` / `system_settings_updated` replies. Numeric `null`
/// means automatic mode; zero is rejected at the settings boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentResourceSettings {
    pub enabled: bool,
    /// `automatic` / `gui-responsiveness` / `build-speed` / `custom`.
    /// Older senders omit it, which keeps the automatic preset.
    #[serde(default = "default_agent_resource_preset")]
    pub preset: String,
    /// `normal` / `below-normal` / `idle` (Custom preset).
    pub priority: String,
    #[serde(default)]
    pub cpu_limit_percent: Option<u8>,
    /// Build parallelism per agent (Custom preset).
    #[serde(default)]
    pub build_jobs: Option<u32>,
}

fn default_agent_resource_preset() -> String {
    gwt_config::AgentResourcePreset::Automatic
        .as_str()
        .to_string()
}

impl AgentResourceSettings {
    pub fn from_config(config: &gwt_config::AgentResourceConfig) -> Self {
        Self {
            enabled: config.enabled,
            preset: config.preset.as_str().to_string(),
            priority: config.priority.as_str().to_string(),
            cpu_limit_percent: config.cpu_limit_percent,
            build_jobs: config.build_jobs,
        }
    }

    /// Convert to the persisted config, rejecting unknown preset / priority
    /// names. Range validation of the numeric fields happens in
    /// [`gwt_config::AgentResourceConfig::validate`].
    pub fn to_config(&self) -> Result<gwt_config::AgentResourceConfig, String> {
        let preset = gwt_config::AgentResourcePreset::parse(&self.preset).ok_or_else(|| {
            format!(
                "invalid agent resource preset `{}`: expected `automatic`, `gui-responsiveness`, `build-speed`, or `custom`",
                self.preset
            )
        })?;
        let priority =
            gwt_config::AgentProcessPriority::parse(&self.priority).ok_or_else(|| {
                format!(
                "invalid agent process priority `{}`: expected `normal`, `below-normal`, or `idle`",
                self.priority
            )
            })?;
        Ok(gwt_config::AgentResourceConfig {
            enabled: self.enabled,
            preset,
            priority,
            cpu_limit_percent: self.cpu_limit_percent,
            build_jobs: self.build_jobs,
        })
    }
}

fn deserialize_roster_revision<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<u64>, D::Error> {
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    let Some(value) = value else { return Ok(None) };
    let revision = match &value {
        serde_json::Value::String(text) => text
            .parse::<u64>()
            .ok()
            .filter(|revision| revision.to_string() == *text),
        serde_json::Value::Number(number) => number
            .as_u64()
            .filter(|revision| *revision <= 9_007_199_254_740_991),
        _ => None,
    };
    revision.map(Some).ok_or_else(|| {
        serde::de::Error::custom(
            "Agent roster revision must be an exact decimal u64; reload Agents before retrying",
        )
    })
}

fn deserialize_agent_switch_action<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<crate::scheduler::AgentSwitchAction, D::Error> {
    use crate::scheduler::AgentSwitchAction;

    let action = AgentSwitchAction::deserialize(deserializer)?;
    match &action {
        AgentSwitchAction::Request {
            disposition,
            target_issue_number,
            ..
        } if !disposition.permits_target(*target_issue_number) => Err(serde::de::Error::custom(
            "Agent switch target does not match its disposition",
        )),
        _ => Ok(action),
    }
}

/// A browser can reopen or cancel tracking, but cannot supply actor or provenance.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PmRequestTaskUserRequest {
    pub operation_id: String,
    pub expected_revision: u64,
    pub reason: String,
    pub task_id: String,
}

/// Correct a saved draft without accepting actor or source provenance.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PmRequestTaskUpdateRequest {
    pub operation_id: String,
    pub expected_revision: u64,
    pub reason: String,
    pub task: gwt_core::pm_request_tasks::TaskDraft,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PmRequestTaskCompleteRequest {
    pub operation_id: String,
    pub expected_revision: u64,
    pub reason: String,
    pub task_id: String,
    pub condition_revision: u64,
    pub review_generation: u64,
    pub evidence: Vec<String>,
}

/// Raw tracking reads retain their shape; selected previews omit provenance.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum PmRequestTaskResult {
    Detail {
        revision: u64,
        key: String,
        detail: Box<crate::pm_current::PmTaskDetail>,
    },
    Ready {
        revision: u64,
        task: Box<gwt_core::pm_request_tasks::Task>,
        receipt: Option<Box<gwt_core::pm_request_tasks::Receipt>>,
    },
    Error {
        code: String,
        message: String,
        current_revision: Option<u64>,
        recovery_operation: String,
    },
}

/// A secret the person typed. It never shows in a log.
#[derive(Clone, Deserialize)]
#[serde(transparent)]
pub struct SecretInput(String);

impl SecretInput {
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for SecretInput {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("[redacted]")
    }
}

/// What to do with a layout change that stopped half way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayoutRecovery {
    /// Put the files back as they were before the change.
    Restore,
    /// Leave the folder as it is, and keep the copy out of the way.
    Keep,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FrontendEvent {
    /// Explicitly confirmed recovery of the authenticated project owner.
    RestartWedgedOwner {
        confirmed: bool,
        recovery_id: String,
    },
    /// The person's answer to [`ProjectOwnerHealthView::record_repair`]: which
    /// side of the project's record gwt goes on with.
    RepairProjectRecord {
        id: String,
        keep: crate::agent_registry::RecordSide,
    },
    RefreshOrphanDaemons,
    ReapOrphanDaemon {
        observation_token: String,
    },
    /// project-list-screen FR-018: take a closed project off the list, or put
    /// it back. Nothing of the project is deleted.
    SetClosedProjectListed {
        project_key: String,
        listed: bool,
    },
    FrontendReady,
    /// frontend-protocol FR-089: the screens of these terminals, and nothing
    /// else of the project. Replies with [`BackendEvent::TerminalSnapshot`].
    LoadTerminalSnapshots {
        ids: Vec<String>,
    },
    ProjectClientAttention {
        visible: bool,
        focused: bool,
        notification_permission: crate::project_notifications::NotificationPermission,
    },
    /// project-per-browser-tab FR-039: this computer's own notification
    /// permission. `ask` is set only by the user's press.
    NativeNotificationPermission {
        ask: bool,
    },
    /// notification-toast-center FR-031: replies with
    /// [`BackendEvent::NotificationSettings`].
    GetNotificationSettings,
    UpdateNotificationSettings {
        settings: gwt_config::NotificationsConfig,
    },
    /// notification-toast-center FR-036: a person read or dismissed rows of
    /// [`BackendEvent::NoticeList`]. Every page hears the change.
    MarkNotices {
        ids: Vec<String>,
        action: crate::notices::NoticeAction,
    },
    RetryWorkspaceStateLoad,
    /// The person goes back to gwt's copy of a record it cannot read. The
    /// unreadable record is kept beside it.
    RestoreWorkspaceStateCopy {
        /// Unix time of the copy the person saw.
        copy_from: u64,
    },
    ProjectAggregateAck {
        revision: u64,
        visible: bool,
        focused: bool,
    },
    /// Toggle Claude account-usage collection (SPEC-2970 FR-009).
    SetClaudeAccountUsageEnabled {
        enabled: bool,
    },
    /// Request an immediate usage refresh (SPEC-2970 FR-022).
    RefreshUsage,
    /// Project-bound member controls. The client cannot select a filesystem root.
    AgentRoster {
        action: crate::agent_names::AgentRosterAction,
        #[serde(default, deserialize_with = "deserialize_roster_revision")]
        expected_revision: Option<u64>,
        #[serde(default)]
        project_key: Option<String>,
        #[serde(default)]
        request_id: Option<String>,
    },
    /// Read or reassign the authenticated project's persistent Agent schedule.
    AgentSchedule {
        action: crate::scheduler::AgentScheduleAction,
    },
    AgentSwitch {
        #[serde(deserialize_with = "deserialize_agent_switch_action")]
        action: crate::scheduler::AgentSwitchAction,
    },
    /// The page mounted its initial surfaces. `navigation_ms` is the page's
    /// own time since its navigation started (Issue #8105); an older
    /// frontend omits it.
    StartupAutoResumeReady {
        #[serde(default)]
        navigation_ms: Option<f64>,
    },
    /// Initial workspace has had a browser rendering opportunity (#3808).
    StartupFirstFrame {
        navigation_ms: f64,
        #[serde(default)]
        project_switch: bool,
    },
    /// xterm can accept input; the backend also requires a live PTY writer.
    StartupTerminalReady {
        id: String,
    },
    /// SPEC-3431 FR-018/FR-019: the PM launcher was activated. Opens the
    /// resident PM pane if it is not running, then activates its surface.
    OpenPmAgent {},
    /// SPEC-3431 FR-026: opt the active project in or out of PM auto-start.
    /// Governs the next project open only — it never stops a live PM.
    SetPmAutoStart {
        enabled: bool,
    },
    /// Issue #3812: preserve residency while pausing autonomous PM work.
    SetPmPaused {
        paused: bool,
    },
    /// SPEC-3431 FR-132: persist the active project's resident-loop interval.
    SetPmLoopInterval {
        #[serde(deserialize_with = "deserialize_u64_or_decimal_string")]
        loop_interval_secs: u64,
    },
    /// SPEC-3431 FR-026: persist what the NEXT PM start runs as. The running
    /// pane is untouched; applying the change is the explicit restart below.
    SetPmLaunchProfile {
        #[serde(default)]
        project_key: Option<String>,
        #[serde(default)]
        member_id: Option<String>,
        #[serde(default)]
        request_id: Option<String>,
        #[serde(default)]
        expected_profile_revision: Option<String>,
        agent_id: String,
        #[serde(default)]
        model: Option<String>,
        #[serde(default)]
        reasoning: Option<String>,
        #[serde(default)]
        codex_speed: Option<gwt_agent::CodexSpeed>,
        #[serde(default)]
        fast_mode: Option<bool>,
    },
    /// SPEC-3431 FR-026: stop the live PM and bring it back on the configured
    /// profile. Resume the last conversation unless explicitly discarded.
    RestartPmAgent {
        #[serde(default)]
        new_conversation: bool,
    },
    GetPmRepair {
        project_key: String,
    },
    RepairPmRegistration {
        project_key: String,
        revision: String,
        session_id: Option<String>,
    },
    OpenProjectDialog,
    SelectCloneProjectParent,
    /// An empty `query` asks for the person's own repositories.
    GithubRepositorySearch {
        query: String,
    },
    /// Folders under Git beside the projects of this computer (first-run-setup
    /// FR-049). Reads names and dates only. Hub connections only.
    FindProjectFolders,
    CloneProjectStart {
        url: String,
        parent_path: String,
        /// What the project uses of this computer; saved before it opens.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        accounts: Option<Vec<String>>,
        /// The branch its work starts from, when the person chose one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base_branch: Option<String>,
        /// The person left "Moves on by itself" off: it opens stopped.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        stopped: bool,
        /// Whether the person trusts the files of this new project, when asked.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        trusts_files: Option<bool>,
    },
    ReopenRecentProject {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<String>,
        /// What the project uses of this computer; saved before it opens.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        accounts: Option<Vec<String>>,
        /// The branch its work starts from, when the person chose one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base_branch: Option<String>,
        /// The person left "Moves on by itself" off: it opens stopped.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        stopped: bool,
        /// Whether the person trusts the files of this new project, when asked.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        trusts_files: Option<bool>,
    },
    PreviewCloseProject {
        project_key: String,
        #[serde(default)]
        project_wide: bool,
    },
    ConfirmCloseProject {
        token: CloseProjectToken,
        #[serde(default)]
        choice: Option<gwt_core::project_execution_policy::Choice>,
        #[serde(default)]
        operation_id: Option<String>,
        #[serde(default)]
        expected_policy_revision: Option<u64>,
        #[serde(default)]
        expected_view_set_revision: Option<u64>,
    },
    CancelCloseProject {
        token: CloseProjectToken,
    },
    ProjectViewReady {
        generation: u64,
        nonce: String,
        view_id: String,
    },
    GetProjectExecutionStatus {
        #[serde(default)]
        project_key: Option<String>,
        #[serde(default)]
        operation_id: Option<String>,
    },
    CreateWindow {
        preset: WindowPreset,
        #[serde(default)]
        surface_owner: Option<WindowSurfaceOwner>,
    },
    FocusWindow {
        id: String,
    },
    CycleFocus {
        direction: FocusCycleDirection,
    },
    ActivateWindowTab {
        id: String,
    },
    PlaceAgentWindowInKanban {
        id: String,
        board_id: String,
        lane_id: AgentKanbanLane,
        order: Option<u32>,
    },
    MoveAgentKanbanCard {
        id: String,
        board_id: String,
        lane_id: AgentKanbanLane,
        order: u32,
    },
    UndockAgentWindow {
        id: String,
    },
    /// SPEC-3885 FR-012: fold a Windowized Issue window back into its Issue row. The
    /// window already knows its Issue, so the frontend only names the window.
    DockAgentWindowToIssue {
        id: String,
    },
    SetAgentKanbanCardCollapsed {
        id: String,
        collapsed: bool,
    },
    UpdateTerminalGrid {
        id: String,
        cols: u16,
        rows: u16,
    },
    /// A person uses a terminal here that a phone had sized (FR-030).
    UseTerminalHere {
        id: String,
    },
    ListWindows,
    /// Read live pane identities without inferring generations from Session metadata.
    ListFleetPanes,
    /// Fetch the gwt-assigned identity; the principal supplies all scope.
    PaneName {
        #[serde(default)]
        candidate: String,
        request_id: String,
    },
    CloseWindow {
        id: String,
        #[serde(default)]
        request_id: Option<String>,
    },
    /// A fleet close never treats an absent runtime generation as a wildcard.
    CloseFleetPane {
        request_id: String,
        id: String,
        session_id: String,
        child_pid: Option<u32>,
        child_started_at: Option<u64>,
    },
    RecoverRestoredWindow {
        id: String,
        session_id: String,
        child_pid: u32,
        child_started_at: u64,
    },
    /// SPEC-2356 安心 Addendum (FR-041): stop the window's agent runtime (kill
    /// the PTY through the existing stop path) but KEEP the window and its
    /// terminal output on the canvas, rendered as `Stopped`. Distinct from
    /// [`Self::CloseWindow`], which removes the window. Idempotent if the
    /// window is already stopped. The stopped window stays restartable through
    /// [`Self::RestartWindow`].
    StopWindow {
        id: String,
    },
    /// SPEC-2356 安心 Addendum (FR-044): relaunch the window's agent in place
    /// using its existing preset / persisted Session, preserving the window id
    /// and appending to (never wiping) the prior terminal output. Works for a
    /// window that is currently `Stopped` or `Error`.
    RestartWindow {
        id: String,
    },
    TerminalInput {
        id: String,
        data: String,
    },
    /// Read the registered PM's conversation. Native paths and identities are
    /// resolved on the host from this authenticated window, never from the client.
    LoadPmConversation {
        id: String,
    },
    /// Issue #7639: read the decisions every open project's PM is waiting on,
    /// for the Home conversation. Hub connections only.
    LoadHomeConversation {
        request_id: u64,
        #[serde(default)]
        history: std::collections::BTreeMap<String, String>,
        /// The page of the overall PM's chat before this message (#8152).
        #[serde(default)]
        all_before: Option<String>,
        /// Read this project alone, for its own page (FR-031).
        #[serde(default)]
        project_key: Option<String>,
        /// Which earlier answers that page shows.
        #[serde(default)]
        answers: gwt_core::decision_queue::AnswerSearch,
    },
    /// The owner sends a message of the overall PM's chat to other projects.
    HomeMessageMove {
        message_id: String,
        project_keys: Vec<String>,
        request_id: u64,
    },
    /// The owner takes back a message of the overall PM's chat, or is done with
    /// one that did not get to a project's PM, by the name the page gave it.
    HomeMessageCancel {
        message_id: String,
        request_id: u64,
    },
    /// What the open projects finished today, for the list of projects
    /// (project-list-screen FR-010).
    LoadToday {
        request_id: u64,
    },
    /// Issue #7654: read how many decisions every open project's queue has
    /// waiting, so a project page counts what Home shows without a PM window.
    LoadDecisionCounts {
        request_id: u64,
    },
    /// How every PM of this computer is, for Settings > PM.
    LoadPmOverview {
        request_id: u64,
    },
    /// How each PM did and what another tool found, for Settings > PM.
    PmReview {
        request_id: u64,
        #[serde(flatten)]
        request: crate::pm_review::ReviewRequest,
    },
    /// Start the overall PM again, from Home or from Settings > PM.
    StartOverallPm {
        request_id: u64,
        /// Leave its conversation as it is and begin another one.
        #[serde(default)]
        new_conversation: bool,
    },
    /// Read the standing instructions for the settings, add one or withdraw one.
    StandingInstructions {
        request_id: u64,
        #[serde(flatten)]
        request: crate::standing_instructions::StandingRequest,
    },
    /// Issue #7639: send one message from Home to the PM of an open project.
    /// The host resolves the PM pane from the project; the client never names
    /// a session or a window. Without a project it is for the overall PM.
    HomePmSend {
        #[serde(default)]
        project_key: String,
        text: String,
        request_id: u64,
        #[serde(default)]
        attachments: Vec<FileAttachment>,
        /// What the page calls the message. It is the same when it is sent
        /// again, so that the PM gets it once.
        #[serde(default)]
        name: Option<String>,
    },
    /// Issue #7742: answer one waiting decision of an open project from Home.
    /// The queue belongs to the project, so no PM has to be running.
    HomeAnswerDecision {
        project_key: String,
        decision_id: String,
        answer: String,
        request_id: u64,
    },
    /// Issue #7742: "decide later" from Home.
    HomeDeferDecision {
        project_key: String,
        decision_id: String,
        request_id: u64,
    },
    /// Take back an own answer, or decide after all what the PM took back
    /// (decision-queue FR-028, FR-029). Answered by `DecisionResult` with the
    /// action `reopen`.
    HomeReopenDecision {
        project_key: String,
        decision_id: String,
        request_id: u64,
    },
    /// Issue #7643: read the themes of this project (Issues that have
    /// sub-issues) and how many tasks finished today, for the Themes screen.
    LoadThemes {
        request_id: u64,
        /// How many times the person asked to read further.
        #[serde(default)]
        further: usize,
    },
    /// SPEC gui/theme-management FR-025: add a task with what is wanted and
    /// its theme. `queue` puts it into this terminal's queue as well.
    AddTask {
        request_id: u64,
        #[serde(flatten)]
        task: crate::task_registration::NewTask,
        #[serde(default)]
        queue: bool,
    },
    /// The tasks of this project that finished and how work ended, for the
    /// Tasks screen (issue-window-sole-work-surface FR-065, FR-066).
    LoadFinishedWork {
        request_id: u64,
    },
    /// SPEC #7007: the Branches screen reads the project's repository. Cleaning
    /// up goes through [`FrontendEvent::RunBranchCleanup`].
    Repository {
        request_id: u64,
        #[serde(flatten)]
        request: crate::repository_screen::RepositoryRequest,
    },
    /// SPEC specs-screen: read this project's spec files, one of them in full
    /// when `spec` names it, or only what the Issue `issue` takes care of.
    LoadSpecs {
        request_id: u64,
        #[serde(default)]
        spec: Option<String>,
        #[serde(default)]
        issue: Option<u64>,
    },
    /// docker-devcontainer-ui FR-030: read the containers of this project.
    LoadContainers {
        request_id: u64,
    },
    /// docker-devcontainer-ui FR-031: start, stop, restart or make one again.
    ChangeContainer {
        request_id: u64,
        #[serde(flatten)]
        change: crate::containers::ContainerChange,
    },
    /// SPEC lessons-semantic-search FR-036: read what this project's agents
    /// learned, after the `change` the person made to it, if any.
    ProjectMemory {
        request_id: u64,
        #[serde(default)]
        query: String,
        limit: usize,
        #[serde(default)]
        change: Option<gwt_core::project_memory::MemoryChange>,
    },
    /// Read the current project's bounded landed-PR observation.
    LoadLandedMetric {
        request_id: String,
    },
    /// Issue #7643: delete one theme. The host closes the GitHub Issue as not
    /// planned, only when the number names a current theme; the screen
    /// confirms first.
    DeleteTheme {
        number: u64,
        request_id: u64,
        /// How many times the person asked to read further.
        #[serde(default)]
        further: usize,
    },
    /// SPEC gui/theme-management FR-019 to FR-024: change what a theme is for
    /// or done when, stop it, start it again, or say that a finished one is
    /// not finished. Answered as [`FrontendEvent::LoadThemes`] is.
    ChangeTheme {
        number: u64,
        request_id: u64,
        /// How many times the person asked to read further.
        #[serde(default)]
        further: usize,
        #[serde(flatten)]
        change: crate::themes::ThemeChange,
    },
    /// Read explicitly posted reports for the registered PM window.
    LoadPmReports {
        id: String,
        #[serde(default)]
        request_id: u64,
        #[serde(default)]
        version: Option<PmReportsVersion>,
    },
    LoadPmRequestTask {
        id: String,
        request_id: u64,
        #[serde(default)]
        task_id: String,
        #[serde(default)]
        task_key: Option<String>,
        #[serde(default)]
        receipt_operation_id: Option<String>,
    },
    ReopenPmRequestTask {
        id: String,
        request_id: u64,
        #[serde(default)]
        task_key: Option<String>,
        request: PmRequestTaskUserRequest,
    },
    CancelPmRequestTask {
        id: String,
        request_id: u64,
        #[serde(default)]
        task_key: Option<String>,
        request: PmRequestTaskUserRequest,
    },
    UpdatePmRequestTask {
        id: String,
        request_id: u64,
        #[serde(default)]
        task_key: Option<String>,
        request: PmRequestTaskUpdateRequest,
    },
    CompletePmRequestTask {
        id: String,
        request_id: u64,
        #[serde(default)]
        task_key: Option<String>,
        request: PmRequestTaskCompleteRequest,
    },
    /// Answer one waiting decision in the gwtd decision queue (Issue #7742).
    /// gwtd records the answer and delivers it to the waiting sessions itself.
    AnswerDecision {
        id: String,
        request_id: u64,
        decision_id: String,
        answer: String,
        /// The person was asked once more, see [`BackendEvent::DecisionResult`].
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        sure: bool,
    },
    /// "Decide later": keep the decision waiting at the tail of the queue.
    DeferDecision {
        id: String,
        request_id: u64,
        decision_id: String,
    },
    /// `HomeReopenDecision` for a screen on the project's own connection.
    ReopenDecision {
        id: String,
        request_id: u64,
        decision_id: String,
    },
    /// Inject one line of input into the pane bound to the given agent
    /// session (SPEC-3050 FR-001/FR-002). Carries a session id instead of a
    /// window id so the event can only target the caller's own pane.
    PaneSendInput {
        session_id: String,
        text: String,
        /// Origin-connection correlation only; never pane access authority.
        #[serde(default)]
        request_id: Option<u64>,
    },
    /// What the person chose for the question that this agent asks in its
    /// terminal. Answered like [`FrontendEvent::PaneSendInput`].
    AnswerAgentQuestion {
        session_id: String,
        /// The question that the page shows, `SessionAsking::id`.
        asking: String,
        answers: Vec<crate::project_runtime::agent_question::QuestionAnswer>,
        #[serde(default)]
        request_id: Option<u64>,
    },
    /// SPEC-3431 FR-111 (T-206): PM-privileged message delivery into another
    /// agent pane of the same project. Caller identity comes only from the
    /// authenticated WebSocket principal; the general self-only contract of
    /// [`FrontendEvent::PaneSendInput`] is unchanged for every other caller.
    /// An empty `window_id` asks only whether the caller is that PM.
    PmPaneSendInput {
        operation_id: String,
        window_id: String,
        text: String,
    },
    /// SPEC-3431 FR-124: narrow request accepted only on the authenticated
    /// agent listener. Project identity is supplied by the server-side
    /// capability principal, never by this payload.
    #[serde(rename = "agent_issue_monitor_scan_now")]
    AgentSchedulerScanNow {
        /// Non-secret guard that binds the caller's persisted prefs target to
        /// the server-derived capability scope. It is never routing authority.
        expected_project_scope: String,
        /// Only a PM launch_now command carries a target. A plain scan never adds a session.
        #[serde(default)]
        launch_now: Option<u64>,
    },
    PasteImage {
        id: String,
        data_base64: String,
        mime_type: String,
        filename: Option<String>,
    },
    PasteImageUploaded {
        id: String,
        #[serde(default)]
        operation_id: Option<String>,
        #[serde(default)]
        expected_target: Option<AttachmentExpectedTarget>,
        upload_id: String,
        mime_type: String,
        filename: Option<String>,
        size: u64,
    },
    /// Browser-side upload failures use server-derived window/project scope.
    AttachmentUploadFailed {
        id: String,
        operation_id: String,
        message: String,
    },
    AttachFiles {
        id: String,
        #[serde(default)]
        operation_id: Option<String>,
        #[serde(default)]
        expected_target: Option<AttachmentExpectedTarget>,
        files: Vec<FileAttachment>,
    },
    LoadBranches {
        id: String,
    },
    /// SPEC-2359 US-83: the Workspace surface requests the list of eligible
    /// existing remote branches a user can start work on (the "Open a branch…"
    /// toolbar action / picker). `id` is the requesting Workspace window id.
    RequestRemoteStartWorkBranches {
        id: String,
    },
    LoadBoard {
        id: String,
        #[serde(default)]
        all: bool,
    },
    LoadBoardHistory {
        id: String,
        before_entry_id: Option<String>,
        #[serde(default = "default_board_history_limit")]
        limit: usize,
        #[serde(default)]
        all: bool,
    },
    LoadProfile {
        id: String,
    },
    LoadLogs {
        id: String,
        #[serde(default)]
        scope: LogScopeSelection,
        /// Another open project whose log is read; the page's own without it.
        #[serde(default)]
        project_key: Option<String>,
    },
    /// What the commands of gwt itself printed after the line `after`, for the
    /// Logs window that shows it. Answered with [`BackendEvent::CommandOutput`].
    LoadCommandOutput {
        id: String,
        #[serde(default)]
        after: u64,
    },
    /// The records of one list as a file, with the values that open an account
    /// or name a person taken out. Answered with [`BackendEvent::LogsExport`].
    ExportLogs {
        id: String,
        request_id: u64,
        #[serde(default)]
        scope: LogScopeSelection,
        #[serde(default)]
        project_key: Option<String>,
    },
    CheckKnowledgeRevision {
        id: String,
        knowledge_kind: KnowledgeKind,
    },
    LoadKnowledgeBridge {
        id: String,
        knowledge_kind: KnowledgeKind,
        #[serde(default)]
        request_id: Option<u64>,
        selected_number: Option<u64>,
        refresh: bool,
    },
    /// Issue #5287: validated Issue-window failures enter the error ledger.
    ReportKnowledgeError {
        id: String,
        stage: String,
        message: String,
    },
    SearchKnowledgeBridge {
        id: String,
        knowledge_kind: KnowledgeKind,
        query: String,
        request_id: u64,
        selected_number: Option<u64>,
    },
    SearchProjectIndex {
        id: String,
        query: String,
        request_id: u64,
        scopes: Vec<IndexSearchScope>,
        #[serde(default)]
        worktree_hash: Option<String>,
        #[serde(default)]
        match_mode: IndexSearchMatchMode,
    },
    /// SPEC-2359 US-80: Start Work duplicate-work advisory query. Sent
    /// (debounced) as the user types the intake prompt. The backend runs the
    /// curated, distance-thresholded `work_advisory` search and replies with
    /// `WorkAdvisoryResult`. Never blocks the launch.
    RequestWorkAdvisory {
        id: String,
        query: String,
        request_id: u64,
    },
    SelectKnowledgeBridgeEntry {
        id: String,
        knowledge_kind: KnowledgeKind,
        #[serde(default)]
        request_id: Option<u64>,
        number: u64,
    },
    EditIssueSubtask {
        id: String,
        request_id: u64,
        number: u64,
        change: crate::knowledge_bridge::IssueSubtaskChange,
    },
    /// Issue #7007: change the title of an Issue, comment on it or close it.
    /// Answered with the detail read back, or a knowledge error.
    EditIssue {
        id: String,
        request_id: u64,
        number: u64,
        change: crate::issue_edit::IssueEdit,
    },
    RunBranchCleanup {
        id: String,
        branches: Vec<String>,
        delete_remote: bool,
        #[serde(default)]
        force_filesystem_delete: bool,
        /// Issue #4433: frontend-generated id for this cleanup run, so a
        /// client that reconnects mid-cleanup can re-sync the operation it
        /// started. Required before cleanup work can begin.
        operation_id: String,
    },
    RunWorkspaceCleanup {
        branch: String,
        delete_remote: bool,
        #[serde(default)]
        force_filesystem_delete: bool,
        /// Issue #4433: see [`FrontendEvent::RunBranchCleanup::operation_id`].
        operation_id: String,
    },
    /// Issue #4433: a reconnected client asks for the current state of the
    /// cleanup operation it is still showing as running. The backend replies
    /// with the latest [`BackendEvent::BranchCleanupProgress`] or
    /// [`BackendEvent::BranchCleanupResult`], or with nothing when the
    /// operation is unknown.
    SyncBranchCleanup {
        id: String,
        operation_id: String,
    },
    /// Issue #4433: the client consumed the operation's result, so the backend
    /// can drop the snapshot instead of replaying it into the next cleanup.
    ClearBranchCleanupStatus {
        id: String,
        operation_id: String,
    },
    /// SPEC-1939 US-5: trigger a per-cell index rebuild for
    /// `(project_root, scope, worktree_hash?)`. The backend funnels this
    /// through the same orchestrator + `.lock` path as the auto-rebuild
    /// orchestrator and `gwt index rebuild` CLI so concurrent invocations
    /// dedup.
    RebuildIndexCell {
        project_root: String,
        scope: crate::IndexRebuildScope,
        #[serde(default)]
        worktree_hash: Option<String>,
    },
    /// Request the full Project Index health table. Startup only probes the
    /// current worktree; Settings.Index asks for the expensive all-worktree
    /// view on demand.
    RefreshIndexStatus {
        project_root: String,
    },
    PostBoardEntry {
        id: String,
        entry_kind: BoardEntryKind,
        body: String,
        /// SPEC-2963: optional post title/subject from the composer.
        #[serde(default)]
        title: Option<String>,
        parent_id: Option<String>,
        topics: Vec<String>,
        owners: Vec<String>,
        #[serde(default)]
        targets: Vec<String>,
        #[serde(default)]
        mentions: Vec<gwt_core::coordination::BoardMention>,
        /// SPEC-2959: composer "To:" selection. Pins the post to a specific
        /// Work lane (its workspace id). `None` uses the active-workspace default.
        #[serde(default)]
        target_workspace: Option<String>,
        /// SPEC-2959: when `true`, post to the General lane (empty audience)
        /// regardless of `target_workspace` or the active workspace.
        #[serde(default)]
        broadcast: bool,
        /// Closes a question, or opens, feeds or settles a disagreement.
        #[serde(default)]
        discussion: Option<gwt_core::coordination::BoardDiscussionAct>,
    },
    /// Try GitHub again right away, after the user fixed what stopped the
    /// Board. [`BackendEvent::ProjectBoardConfig`] follows once GitHub answered.
    RetryBoardSharing {
        project_root: String,
        /// `owner/name` of a repository that became public, once the person
        /// agreed that this project's messages go there.
        #[serde(default)]
        allow_public: Option<String>,
    },
    OpenBoardOriginAgent {
        id: String,
        origin_session_id: String,
    },
    SelectProfile {
        id: String,
        profile_name: String,
    },
    CreateProfile {
        id: String,
        name: String,
    },
    SetActiveProfile {
        id: String,
        profile_name: String,
    },
    SaveProfile {
        id: String,
        current_name: String,
        name: String,
        description: String,
        env_vars: Vec<ProfileEnvEntryView>,
        disabled_env: Vec<String>,
    },
    DeleteProfile {
        id: String,
        profile_name: String,
    },
    OpenIssueLaunchWizard {
        id: String,
        issue_number: u64,
    },
    OpenStartWorkInAgentKanban {
        board_id: String,
        lane_id: AgentKanbanLane,
    },
    OpenAgentKanbanLaunchWizard {
        board_id: String,
        lane_id: AgentKanbanLane,
    },
    ResumeWorkspace {
        source: WorkspaceResumeSource,
        #[serde(default)]
        journal_id: Option<String>,
    },
    /// SPEC-2359 US-42: enumerate agents that can be resumed for the
    /// current Workspace. The Resume button on a Workspace card sends
    /// this instead of [`Self::ResumeWorkspace`] so the user can pick
    /// which previous agent to restart without going through the Launch
    /// Wizard.
    ListResumableAgents {
        /// Retry correlation only; this value grants no authority.
        #[serde(default)]
        operation_id: String,
        #[serde(default)]
        workspace_id: Option<String>,
    },
    /// SPEC-2359 US-42: spawn a single previously-assigned agent in the
    /// current Workspace without opening the Launch Wizard. The
    /// `session_id` matches one of the entries returned by
    /// [`BackendEvent::WorkspaceResumableAgents`] and identifies the Work
    /// (the gwt launch / Session TOML). `agent_session_id`, when present,
    /// names a specific Session (a conversation UUID under that Work) so a
    /// single Session row can be resumed directly; when absent the Work's
    /// latest conversation is resumed.
    ResumeWorkspaceAgent {
        /// Retry correlation only; this value grants no authority.
        #[serde(default)]
        operation_id: String,
        session_id: String,
        #[serde(default)]
        agent_session_id: Option<String>,
    },
    /// Read a saved Session of this project: its record, one page of its
    /// conversation, and on request the last output of its terminal.
    LoadSessionHistory {
        request_id: u64,
        session_id: String,
        /// Oldest message already shown; the page before it is added.
        #[serde(default)]
        before: Option<String>,
        #[serde(default)]
        include_output: bool,
    },
    /// Unfold one entry of work in a Session's conversation: its newest steps,
    /// or the ones before a step already shown.
    LoadSessionWork {
        request_id: u64,
        session_id: String,
        work_id: String,
        #[serde(default)]
        before: Option<String>,
    },
    /// What agents and the Project Manager put on record about one task.
    LoadTaskNotes {
        request_id: u64,
        issue_number: u64,
    },
    /// What one task has used in tokens so far, over everyone who worked on it.
    LoadTaskTokens {
        request_id: u64,
        issue_number: u64,
    },
    /// Answer a thread of [`BackendEvent::TaskNotes`] as the user. The agents
    /// that wrote in it are told.
    ReplyToTaskNote {
        request_id: u64,
        issue_number: u64,
        /// The post that is answered.
        note_id: String,
        text: String,
    },
    /// What "Start by hand" can offer now; the reply is
    /// [`BackendEvent::StartByHandChoices`].
    LoadStartByHand {
        request_id: u64,
        /// The task the tools are read for.
        #[serde(default)]
        issue_number: Option<u64>,
        /// The queue's own work on it starts, which waits for no free place.
        #[serde(default)]
        from_queue: bool,
    },
    /// Start what the sheet says, in one go. It reports as a launch does.
    StartByHand {
        #[serde(flatten)]
        ask: crate::start_by_hand::StartByHandAsk,
    },
    /// The note the user left for the agent that starts on this task; the
    /// reply is [`BackendEvent::StartNote`].
    LoadStartNote {
        request_id: u64,
        issue_number: u64,
    },
    /// Keep `text` as that note. An empty text takes it back.
    SaveStartNote {
        request_id: u64,
        issue_number: u64,
        text: String,
    },
    /// What delivered tasks still wait for: all of them, or one task's.
    LoadMergedChecks {
        request_id: u64,
        #[serde(default)]
        issue_number: Option<u64>,
    },
    /// The user made one of these checks. The words go to the Project Manager,
    /// which certifies the criterion or adds a task for the fix; the reply is
    /// [`BackendEvent::PaneSendResult`].
    ReportMergedCheck {
        request_id: u64,
        issue_number: u64,
        criterion_id: String,
        /// The check as the user read it.
        text: String,
        works: bool,
        #[serde(default)]
        note: String,
    },
    /// Put uploaded files where the agent of this Session can read them. The
    /// words that name them come back, for the message that goes with them.
    StageSessionFiles {
        request_id: u64,
        session_id: String,
        files: Vec<FileAttachment>,
    },
    /// Go on from a finished task: `text` becomes a new Issue under the same
    /// theme, last in the queue.
    AddFollowUpTask {
        request_id: u64,
        issue_number: u64,
        text: String,
    },
    /// Stop the agents of one task, or take a stop back that still waits for
    /// its save. The task leaves the queue unless `next` puts it in front.
    StopTask {
        request_id: u64,
        issue_number: u64,
        how: crate::scheduler::TaskStopHow,
        #[serde(default)]
        next: crate::scheduler::TaskStopNext,
        #[serde(default)]
        reason: Option<String>,
    },
    /// Resume a saved Session with `text` as the first thing its agent reads.
    ContinueSession {
        /// Retry correlation only; this value grants no authority.
        operation_id: String,
        session_id: String,
        text: String,
    },
    /// Start or recover the producing Execution for one opaque Work identity.
    ///
    /// Caller-controlled Session/conversation/generation/binding identifiers
    /// are intentionally absent. `operation_id` is a retry correlation key,
    /// not authority.
    ContinueWork {
        operation_id: String,
        work_id: String,
    },
    ResumeBranchLatestAgent {
        id: String,
        branch_name: String,
    },
    OpenLaunchWizard {
        id: String,
        branch_name: String,
        linked_issue_number: Option<u64>,
    },
    OpenActiveWorkLaunchWizard {
        branch_name: String,
        linked_issue_number: Option<u64>,
    },
    LaunchWizardAction {
        action: LaunchWizardAction,
    },
    #[serde(rename = "set_issue_monitor_enabled")]
    SetSchedulerEnabled {
        enabled: bool,
    },
    /// Issue #7728: the one project stop/start. Stopping halts Issues
    /// new assignments and the PM patrol together; running sessions drain.
    /// The Hub names its Project; a Project connection may omit the key.
    SetProjectAutonomy {
        #[serde(default)]
        project_key: Option<String>,
        running: bool,
        /// With `running`: the user was told that this Start also turns
        /// automatic work on, and went on (`ProjectAutonomyView::start_notice`).
        #[serde(default)]
        automatic: bool,
        #[serde(default)]
        force_stop: Option<crate::scheduler::ProjectForceStop>,
        /// Without `running`: end the work now instead of letting it finish.
        /// Each task goes back to the front of the queue.
        #[serde(default)]
        now: bool,
    },
    /// SPEC #3200 T-047/FR-024: arm/disarm unattended autonomous mode.
    #[serde(rename = "set_issue_monitor_autonomous_mode")]
    SetSchedulerAutonomousMode {
        enabled: bool,
    },
    /// Read app-wide update preference and the requesting project's drain.
    GetUpdateSettings,
    /// Audit the authenticated connection's project; repair is explicit.
    GetHookDoctor {
        request_id: u64,
        #[serde(default)]
        repair: bool,
    },
    /// Issue #7730: register or remove one of the user's own hooks, then
    /// answer with the same audit as [`FrontendEvent::GetHookDoctor`].
    UpdateUserHooks {
        request_id: u64,
        change: crate::user_hooks::UserHookChange,
    },
    /// SPEC bug-report-sheet: write, review and follow up one's own report.
    BugReport {
        request_id: u64,
        #[serde(flatten)]
        request: crate::cli::user_report::BugReportRequest,
    },
    /// SPEC developer-mode: the detailed diagnostic records of this computer.
    DeveloperMode {
        request_id: u64,
        #[serde(flatten)]
        request: crate::perf::developer::Request,
    },
    /// SPEC team-work-on-github: what the people of this repository see of each
    /// other, and the person's own switches for it.
    Team {
        request_id: u64,
        #[serde(flatten)]
        request: crate::request_task_sharing::panel::Request,
    },
    /// SPEC request-task-sharing: the address this person's machines share
    /// through, and what each of them says there about this project.
    OwnMachines {
        request_id: u64,
        #[serde(flatten)]
        request: crate::request_task_sharing::own_machines::Request,
    },
    /// GUI-only app-wide update preference shared by projects and the Hub.
    SetAutoApplyUpdates {
        enabled: bool,
    },
    /// When gwt may update by itself. Answered like the preference above.
    SetUpdateHours {
        hours: crate::update_settings::UpdateHours,
    },
    /// The mark of this project in the navigation: letters, or a picture as a
    /// PNG in Base64. Neither goes back to the one from its name. Answered by
    /// [`BackendEvent::ProjectMark`].
    SetProjectMark {
        #[serde(default)]
        mark: Option<String>,
        #[serde(default)]
        picture: Option<String>,
    },
    /// The branch this project's work starts from, and what it could be.
    /// Answered by [`BackendEvent::ProjectBaseBranch`], like the change below.
    GetProjectBaseBranch,
    /// `None` goes back to the branch gwt takes by itself.
    SetProjectBaseBranch {
        #[serde(default)]
        branch: Option<String>,
    },
    /// The pictures in this project's repository that look like its icon.
    /// Answered by [`BackendEvent::ProjectPictures`].
    ListProjectPictures,
    /// Read the current project's complete saved launch profile pool.
    #[serde(rename = "get_issue_monitor_profiles")]
    GetSchedulerProfiles,
    /// Issue #7731: read what the first-run setup shows. Hub connections
    /// only. Response is [`BackendEvent::FirstRunSetup`]. `refresh` detects
    /// the installed tools again first, for a tool installed while gwt runs.
    GetFirstRunSetup {
        #[serde(default)]
        refresh: bool,
    },
    /// Issue #7731: designate this machine's Project Manager — an agent in
    /// the ledger (`pm_member_id`) or a new agent (`pm_name`). Exactly one is
    /// given. Hub connections only.
    SaveFirstRunSetup {
        #[serde(default)]
        pm_member_id: Option<String>,
        #[serde(default)]
        pm_name: Option<String>,
    },
    /// Create the Project Manager and the agents of a new machine and start
    /// (first-run-setup FR-017, FR-018). Nothing runs before it. Hub
    /// connections only.
    StartFirstRunSetup {
        crew: Box<crate::first_run_setup::SetupCrew>,
    },
    /// Check the agent tools, GitHub and Git on this machine
    /// (first-run-setup FR-015). Response is [`BackendEvent::SetupChecks`].
    GetSetupChecks,
    /// Save the name and email address Git records changes with, then check
    /// again.
    SaveGitIdentity {
        name: String,
        email: String,
    },
    /// Read what a project is like before it is opened (first-run-setup
    /// FR-026 to FR-031): a GitHub repository (`owner/name` or its address)
    /// or a folder. Nothing changes. Hub connections only.
    InspectProject {
        request_id: String,
        #[serde(default)]
        repository: Option<String>,
        #[serde(default)]
        path: Option<String>,
        /// Read it with this branch as the one work starts from.
        #[serde(default)]
        base_branch: Option<String>,
    },
    /// Put a folder that is not under Git under it, with a private repository
    /// on GitHub when `github_name` is given (first-run-setup FR-031), then
    /// inspect it. Response is [`BackendEvent::ProjectInspected`]. Hub
    /// connections only.
    PutUnderGit {
        request_id: String,
        path: String,
        #[serde(default)]
        github_name: Option<String>,
    },
    /// Open the terminal that signs `gh` in to GitHub, or that adds the
    /// permissions a sign-in lacks. It is driven and closed like an account's
    /// sign-in terminal, under the account id `github`. Hub connections only.
    StartGithubSignIn {
        #[serde(default)]
        add_permission: bool,
    },
    /// Open the terminal that signs an agent tool in the way it does on its
    /// own, under the tool's name as the account id. Leaving it half way
    /// leaves nothing behind. Hub connections only.
    StartToolSignIn {
        tool: String,
    },
    /// gwt's GitHub App (github-identity-separation FR-032).
    /// Response is [`BackendEvent::GithubApps`]. A Hub connection names an
    /// open project; a project's connection uses its own.
    GithubApps {
        action: crate::github_apps::GithubAppsAction,
        #[serde(default)]
        project_key: Option<String>,
        /// About the App of the person's own account, not of the project's.
        #[serde(default)]
        person: bool,
    },
    /// Issue #7741: read the execution environments, their accounts, and the
    /// current project's priority list. Response is
    /// [`BackendEvent::ExecutionEnvironments`].
    GetExecutionEnvironments,
    AddPoolAccount {
        tool: String,
    },
    SignInPoolAccount {
        account_id: String,
    },
    SaveCopilotAccount {
        #[serde(default)]
        account_id: Option<String>,
        login: String,
        token: SecretInput,
    },
    /// Add an account of `tool` that pays by use with this API key.
    SaveApiKeyAccount {
        tool: String,
        key: SecretInput,
    },
    /// Look at, add or change a local model or a key of another
    /// company. A look answers with
    /// [`BackendEvent::ModelServerLook`], a change with the list of accounts.
    ModelServer {
        action: ModelServerAction,
    },
    MovePoolAccount {
        account_id: String,
        direction: PoolAccountDirection,
    },
    UsePoolAccount {
        account_id: String,
    },
    /// Save the order this computer's accounts are used in: every id, first to
    /// last (tools-and-accounts FR-020).
    SetAccountOrder {
        account_ids: Vec<String>,
    },
    /// Use an account on this computer, or stop using it everywhere
    /// (tools-and-accounts FR-021).
    SetAccountUsed {
        account_id: String,
        on: bool,
    },
    /// Rename one sign-in of a tool.
    RenamePoolAccount {
        account_id: String,
        name: String,
    },
    DeletePoolAccount {
        account_id: String,
    },
    ResumeNextPoolAccount {
        id: String,
        /// The account the person chose, of those the view names.
        #[serde(default)]
        account_id: Option<String>,
    },
    /// What the person typed into the sign-in, a code among it. An empty one
    /// of a phone asks whether the sign-in is still there.
    PoolAccountLoginInput {
        login_id: String,
        data: SecretInput,
    },
    ClosePoolAccountLogin {
        login_id: String,
    },
    GetProjectEnvironmentSet,
    SetProjectEnvironmentSet {
        name: Option<String>,
    },
    /// Register an account reached through a tool that reads its own settings.
    AddExecutionEnvironment {
        account_id: String,
        via_tool: String,
        #[serde(default)]
        name: Option<String>,
    },
    /// Rename an environment or change its runtime options. A change takes
    /// effect from the next session.
    UpdateExecutionEnvironment {
        environment_id: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        runtime: Option<crate::execution_environments::RuntimeOptions>,
    },
    /// Delete an environment and take it off every project's list.
    DeleteExecutionEnvironment {
        environment_id: String,
    },
    /// The accounts the current project uses (tools-and-accounts FR-031):
    /// only the ones named, or the same as this computer without a list.
    SetProjectAccounts {
        #[serde(default)]
        account_ids: Option<Vec<String>>,
    },
    /// Where the tasks that gwt starts in the current project run
    /// (runtime-environment-model FR-042).
    SetProjectRunsOn {
        target: gwt_agent::LaunchRuntimeTarget,
    },
    /// Issue #4777: set the Docker service and lifecycle one entry of the
    /// current project's list starts its agents with. `null` clears a value;
    /// an absent value stays as it is saved.
    SetProjectEnvironmentDocker {
        environment_id: String,
        #[serde(
            default,
            deserialize_with = "crate::agent_names::present_nullable",
            skip_serializing_if = "Option::is_none"
        )]
        docker_service: Option<Option<String>>,
        #[serde(
            default,
            deserialize_with = "crate::agent_names::present_nullable",
            skip_serializing_if = "Option::is_none"
        )]
        docker_lifecycle_intent: Option<Option<gwt_agent::DockerLifecycleIntent>>,
    },
    /// Issue #7732: replace this machine's Project Manager execution
    /// environments. The order is the priority; an empty list is refused.
    SetPmExecutionEnvironments {
        environment_ids: Vec<String>,
    },
    /// Replace a registered agent's priority list. Empty inherits the project.
    SetAgentExecutionEnvironments {
        member_id: String,
        environment_ids: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        downgrade_environment_ids: Vec<String>,
    },
    #[serde(rename = "issue_monitor_profiles_set")]
    SchedulerProfilesSet {
        profiles: Vec<crate::SchedulerLaunchProfilePatch>,
        /// Legacy clients may still send this retired setting; ignore it.
        #[serde(skip)]
        usage_threshold_percent: Option<u8>,
        request_id: Option<u64>,
    },
    #[serde(rename = "set_issue_monitor_max_active_agents")]
    SetSchedulerMaxActiveAgents {
        #[serde(deserialize_with = "deserialize_positive_capacity_override")]
        max_active_agents: Option<usize>,
    },
    /// How long a pull request may wait for its merge, and how often gwt lets
    /// the agent correct one. A limit left out stays as it is.
    #[serde(rename = "set_issue_monitor_delivery_limits")]
    SetSchedulerDeliveryLimits {
        #[serde(flatten)]
        change: crate::scheduler::DeliveryLimitsChange,
    },
    /// Read the current project's label catalog; refresh explicitly bypasses its cache.
    GetRepositoryLabels {
        #[serde(default)]
        refresh: bool,
    },
    #[serde(rename = "reorder_issue_monitor_issues")]
    ReorderSchedulerIssues {
        issue_numbers: Vec<u64>,
    },
    /// SPEC #3165 TQ-9: put Issues into this terminal's explicit queue. This is
    /// the user's own act, so
    /// the entries are attributed to the operator.
    #[serde(rename = "issue_monitor_queue_push")]
    SchedulerQueuePush {
        issue_numbers: Vec<u64>,
        /// The person was told that another machine has them and takes them.
        #[serde(default)]
        force: bool,
    },
    /// SPEC #3165 TQ-9: remove Issues from this terminal's explicit queue.
    /// A launch already running for them is not stopped.
    #[serde(rename = "issue_monitor_queue_remove")]
    SchedulerQueueRemove {
        issue_numbers: Vec<u64>,
    },
    /// The person says that `terminal` was this computer's earlier name, or is
    /// gone: its queued Issues move into this computer's queue.
    #[serde(rename = "issue_monitor_queue_adopt")]
    SchedulerQueueAdopt {
        terminal: String,
    },
    #[serde(rename = "issue_monitor_queue_move")]
    SchedulerQueueMove {
        issue_number: u64,
        position: usize,
    },
    /// Audit-only notice for client-side Open Monitor navigation.
    /// It does not control monitoring or create/focus a backend window.
    #[serde(rename = "open_issue_monitor")]
    OpenScheduler,
    #[serde(rename = "list_issue_monitor")]
    ListScheduler,
    /// Issue #3628 (AC-3): return an issue whose launch is gone to the queue,
    /// without launching anything.
    ///
    /// Carries no launch identity on purpose. `stop` and `failover` resolve an
    /// exact live launch, which is right for them and impossible here — a row
    /// that reached `agent_failed` has already lost the launch those operations
    /// would name, and hand-editing `issue-monitor.json` was the only remaining
    /// recovery. The driver still refuses any row a launch does own.
    #[serde(rename = "issue_monitor_requeue")]
    SchedulerRequeue {
        issue_number: u64,
    },
    #[serde(rename = "issue_monitor_configure_issue")]
    SchedulerConfigureIssue {
        issue_number: u64,
        #[serde(default)]
        linked_issue_kind: Option<crate::LinkedIssueKind>,
    },
    #[serde(rename = "issue_monitor_configure_profile")]
    SchedulerConfigureProfile,
    /// Explicit header discovery, independent of automatic check scheduling.
    CheckForUpdates,
    /// Legacy Phase 14 entry point. Frontend now sends
    /// [`FrontendEvent::ApplyUpdateStart`] / [`FrontendEvent::ApplyUpdateRestartNow`]
    /// instead. Kept so older clients and unit tests that still drive
    /// `apply_update` continue to work; routes to the same backend behavior as
    /// `ApplyUpdateRestartNow` (download → spawn helper → exit).
    ApplyUpdate,
    /// SPEC-2041 Phase 19 (FR-052..057): user clicked the update CTA. Backend
    /// downloads/prepares the asset and emits [`BackendEvent::UpdateProgress`]
    /// during the transfer plus [`BackendEvent::UpdateReady`] on completion,
    /// without exiting the parent process.
    ApplyUpdateStart,
    /// SPEC-2041 Phase 19 (FR-055): user pressed Cancel on the downloading
    /// modal. Backend aborts the in-flight download and removes any partial
    /// payload.
    CancelUpdateDownload {
        #[serde(default)]
        version: Option<String>,
    },
    /// SPEC-2041 Phase 19 (FR-059..061): user pressed `Later`. Binary stays
    /// preserved; backend emits [`BackendEvent::UpdateApplyPendingPersisted`]
    /// so the CTA morphs to ready state and same-session polling stops.
    ApplyUpdateLater,
    /// SPEC-2041 Phase 19 (FR-058): user pressed `Restart now`. Backend swaps
    /// the prepared binary via the helper subprocess and exits the parent.
    ApplyUpdateRestartNow,
    /// Read current host activity before confirming an explicit restart.
    GetUpdateRestartImpact {
        request_id: String,
    },
    /// Explicitly schedule the staged update through the existing drain.
    ApplyUpdateWhenIdle,
    /// Issue #3906 AC-7 / #4076 AC-2: the user cancelled the automatic apply
    /// during its grace. The `update_drain` hold is released, the staged
    /// update stays on disk for the manual button, and the tick never
    /// reschedules that version.
    CancelUpdateAutoApply,
    /// Opens the update log in the OS default application, on the computer gwt
    /// runs on. The screens show gwt's log in the page instead (SPEC-2041
    /// FR-065).
    OpenUpdateLog {
        log_path: Option<String>,
    },
    /// SPEC-2785 US-1 / FR-C: user clicked the server URL cell in the status
    /// strip. Backend opens the URL in the OS default browser only when it
    /// matches the embedded server's bound URL (FR-E same-origin gate). The
    /// renderer-supplied `url` is treated as untrusted and validated against
    /// `AppRuntime::server_url` before any opener is spawned.
    OpenServerUrl {
        url: String,
    },
    /// Tools and accounts > Custom Agents: list every stored custom agent. Response is
    /// [`BackendEvent::CustomAgentList`].
    ListCustomAgents,
    /// SPEC #1921 L3: list supported built-ins and their cached detection state.
    ListSupportedAgents,
    MaintainSupportedAgent {
        agent_id: String,
        action: crate::agent_maintenance::MaintenanceAction,
    },
    /// The versions of a tool to choose from. Response is
    /// [`BackendEvent::AgentVersions`].
    ListAgentVersions {
        agent_id: String,
    },
    /// Keep one version of a tool for the agents gwt starts; no `version`
    /// stops keeping it.
    KeepAgentVersion {
        agent_id: String,
        version: Option<String>,
    },
    /// Leave only the copy of a tool that its maker's own way installs.
    UseOfficialAgent {
        agent_id: String,
    },
    /// Whether gwt updates the tools by itself. With `agent_id` it is the
    /// choice for that tool alone, and no `enabled` takes it away again.
    SetAgentAutoUpdate {
        #[serde(default)]
        agent_id: Option<String>,
        enabled: Option<bool>,
    },
    /// Tools and accounts > Custom Agents > Add from preset: enumerate built-in preset
    /// definitions for the picker. Response is
    /// [`BackendEvent::CustomAgentPresetList`].
    ListCustomAgentPresets,
    /// Tools and accounts > Custom Agents > Add > Claude Code (OpenAI-compat backend):
    /// persist a new custom agent seeded from the preset payload. Response
    /// is [`BackendEvent::CustomAgentSaved`] on success or
    /// [`BackendEvent::CustomAgentError`] on failure.
    AddCustomAgentFromPreset {
        input: ClaudeCodeOpenaiCompatInput,
    },
    /// Tools and accounts > Custom Agents > Edit: replace an existing custom agent in
    /// place. The agent id must match an existing entry.
    UpdateCustomAgent {
        agent: Box<CustomCodingAgent>,
    },
    /// Tools and accounts > Custom Agents > Delete: remove the custom agent with the
    /// given id.
    DeleteCustomAgent {
        agent_id: String,
    },
    /// Tools and accounts > Custom Agents > Test connection: probe
    /// `GET {base_url}/v1/models` with the provided api key. Response is
    /// [`BackendEvent::BackendConnectionResult`] on success or
    /// [`BackendEvent::CustomAgentError`] on failure.
    TestBackendConnection {
        base_url: String,
        api_key: String,
    },
    /// Tools and accounts > Agent Backends (SPEC-1921 2026-05-18 amendment / FR-099):
    /// list every saved Backend Override profile for the given built-in
    /// agent. Response is [`BackendEvent::AgentBackendList`].
    ListAgentBackends {
        agent: gwt_agent::BuiltinAgentId,
    },
    /// Tools and accounts > Agent Backends > Add: persist a new Backend Override
    /// profile under `[builtinAgents.<agent>.backends.<id>]`. Response is
    /// [`BackendEvent::AgentBackendSaved`] on success or
    /// [`BackendEvent::AgentBackendError`] on failure.
    AddAgentBackend {
        agent: gwt_agent::BuiltinAgentId,
        profile: Box<gwt_agent::AgentBackendProfile>,
    },
    /// Tools and accounts > Agent Backends > Edit: replace an existing profile in
    /// place. The patch id must match an existing entry.
    UpdateAgentBackend {
        agent: gwt_agent::BuiltinAgentId,
        id: String,
        profile: Box<gwt_agent::AgentBackendProfile>,
    },
    /// Tools and accounts > Agent Backends > Delete: remove the profile with the
    /// given id.
    DeleteAgentBackend {
        agent: gwt_agent::BuiltinAgentId,
        id: String,
    },
    /// Tools and accounts > Agent Backends > Test connection: same `/v1/models` probe
    /// as [`FrontendEvent::TestBackendConnection`], scoped to the chosen
    /// built-in agent for future per-agent probe variation.
    TestAgentBackendConnection {
        agent: gwt_agent::BuiltinAgentId,
        base_url: String,
        api_key: String,
    },
    /// SPEC-1934 US-6: user accepted the Migration confirmation modal for
    /// `tab_id`. Backend runs `gwt::migration::execute_migration` and streams
    /// progress as [`BackendEvent::MigrationProgress`] / [`BackendEvent::MigrationDone`]
    /// / [`BackendEvent::MigrationError`]. After a change that stopped half
    /// way it first puts everything back; `recover` says to do only that, or
    /// to leave the folder as it is (FR-065).
    StartMigration {
        tab_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        recover: Option<LayoutRecovery>,
    },
    /// SPEC-1934 US-6.7: user dismissed the migration modal for `tab_id`.
    /// Tab opens with the original Normal Git layout; the modal will appear
    /// again on the next launch.
    SkipMigration {
        tab_id: String,
    },
    /// SPEC-1934 US-6.8: user chose Quit from the migration modal. The app
    /// terminates without touching the repository.
    QuitMigration {
        tab_id: String,
    },
    /// SPEC-1933 US-4: Settings > System tab opened. Backend replies with
    /// [`BackendEvent::SystemSettings`] containing the current global
    /// `[ai].language` value (`auto` / `en` / `ja`).
    GetSystemSettings,
    /// SPEC-2963: query remote Board provider sign-in state. Backend replies
    /// with [`BackendEvent::BoardAuthStatus`].
    GetBoardAuthStatus,
    /// SPEC-2963: begin OAuth sign-in for a remote Board provider
    /// (`slack` / `teams`). Backend opens the browser and replies with
    /// [`BackendEvent::BoardAuthStatus`] (message describes next steps).
    BoardProviderSignIn {
        provider: String,
    },
    /// SPEC-2963: clear stored credentials for a remote Board provider.
    BoardProviderSignOut {
        provider: String,
    },
    /// SPEC-2963: persist remote Board provider configuration from the settings
    /// UI. Non-secret fields (`client_id`, `default_channel`, `tenant_id`) are
    /// written to `config.toml`; `client_secret` is routed to the secure
    /// credential store, never to `config.toml` (FR-006). Each `Some("")`
    /// clears that field; `None` leaves it unchanged. Backend replies with
    /// [`BackendEvent::BoardAuthStatus`] carrying the refreshed config view.
    UpdateBoardProviderConfig {
        /// `slack` or `teams`.
        provider: String,
        #[serde(default)]
        client_id: Option<String>,
        #[serde(default)]
        default_channel: Option<String>,
        #[serde(default)]
        tenant_id: Option<String>,
        #[serde(default)]
        client_secret: Option<String>,
    },
    /// SPEC-2963 FR-005: persist the fixed loopback OAuth callback port from the
    /// settings UI. `0` resets to the default (8765). Backend replies with
    /// [`BackendEvent::BoardAuthStatus`] carrying the canonical port. Takes
    /// effect on the next launch (the callback listener binds at server boot).
    UpdateBoardOauthPort {
        port: u16,
    },
    /// Turn the canonical Board on GitHub Discussions on or off, or change its
    /// category. `None` leaves a field unchanged. Replies with
    /// [`BackendEvent::ProjectBoardConfig`] and takes effect with the next post.
    UpdateBoardDiscussions {
        #[serde(default)]
        enabled: Option<bool>,
        #[serde(default)]
        category: Option<String>,
    },
    /// SPEC-2963 FR-030: read the per-project Board config + resolved routing for
    /// `project_root` (the Settings Board tab's per-project section). Backend
    /// replies with [`BackendEvent::ProjectBoardConfig`].
    GetProjectBoardConfig {
        project_root: String,
    },
    /// SPEC-2963 FR-025/FR-030: write per-project Board config to the repo's
    /// `<project_root>/.gwt/work/board.toml`. Each field: `Some("")` clears the
    /// override (inherit global), `Some(value)` sets it, `None` leaves it
    /// unchanged. Backend replies with [`BackendEvent::ProjectBoardConfig`]
    /// carrying the refreshed config + resolved routing.
    UpdateProjectBoardConfig {
        project_root: String,
        #[serde(default)]
        provider: Option<String>,
        #[serde(default)]
        channel: Option<String>,
        #[serde(default)]
        tenant: Option<String>,
    },
    /// SPEC-1933 US-4: Settings > System > Language select changed. Backend
    /// persists the value to `~/.gwt/config.toml` under `[ai].language` and
    /// replies with [`BackendEvent::SystemSettingsUpdated`] on success or
    /// [`BackendEvent::SystemSettingsError`] on failure.
    UpdateSystemSettings {
        /// `None` leaves the persisted language unchanged: another window may
        /// have changed it since this one read it.
        #[serde(default)]
        language: Option<String>,
        #[serde(default)]
        codex_trust_managed_hooks: Option<bool>,
        /// SPEC-2959: Board provider selection (`local` / `slack` / `teams`).
        /// `None` leaves the persisted value unchanged.
        #[serde(default)]
        board_provider: Option<String>,
        /// SPEC #1921 Phase 86 (#3813): complete agent process-tree resource
        /// policy. `None` leaves the persisted policy unchanged.
        #[serde(default)]
        agent_resource: Option<AgentResourceSettings>,
    },
    /// SPEC settings-and-profiles FR-027..FR-030: terminal shell, settings
    /// directory and measurement. Answered by [`BackendEvent::MachineSettings`].
    GetMachineSettings,
    /// Save the given fields only; the reply carries the saved state and, when
    /// the change was refused, the reason.
    /// What to know about a folder for new projects before it is saved.
    /// Nothing is written. Answered by [`BackendEvent::ProjectsFolderLook`].
    LookAtProjectsFolder {
        folder: String,
    },
    UpdateMachineSettings {
        #[serde(flatten)]
        change: crate::machine_settings::MachineSettingsChange,
    },
    /// SPEC #2920 Phase 11: Settings > System opened. Backend replies with
    /// the current OS autostart registration state for this user.
    GetAutostartStatus,
    /// SPEC #2920 Phase 11: Settings > System > Launch GWT at login changed.
    /// Backend installs or uninstalls the per-user autostart registration and
    /// replies with the authoritative status on success.
    UpdateAutostart {
        enabled: bool,
    },
    /// Diagnostics > Stop UI Trace: persist the browser-side metadata-only
    /// trace payload as a project-scoped JSONL artifact. Backend replies with
    /// [`BackendEvent::UiTraceSaved`] or [`BackendEvent::UiTraceError`].
    SaveUiTrace {
        trace: UiTracePayload,
    },
    /// SPEC #2780 Release Notes window. Request the bundled CHANGELOG entries
    /// and ask the frontend to open / focus the Release Notes window on
    /// `focus_version` when set (otherwise the newest entry). Backend replies
    /// with [`BackendEvent::ReleaseNotesPayload`] on success or
    /// [`BackendEvent::ReleaseNotesError`] when no entries could be produced.
    OpenReleaseNotes {
        id: String,
        #[serde(default)]
        focus_version: Option<String>,
    },
    /// SPEC #2780 v2 Amendment (FR-014): user clicked the Update / Downgrade
    /// action button in the Release Notes window. Backend resolves the
    /// release-by-tag, builds [`gwt_core::update::UpdateState::Available`]
    /// with the chosen version's platform-specific asset, then drives the
    /// existing prepare → apply pipeline. Progress and completion broadcast
    /// via [`BackendEvent::UpdateProgress`] / [`BackendEvent::UpdateReady`]
    /// / [`BackendEvent::UpdateApplyError`] (the same modal the standard
    /// update CTA uses).
    ApplyUpdateToVersion {
        version: String,
    },
    /// SPEC-2359 Phase W-12 Slice 4 (FR-352): the user closed a Work from the
    /// Work surface. `work_id` is the Work item id (`work-session-<session_id>`
    /// for agent-session Works); `close_kind` is `"done"` or `"discarded"`.
    /// Done records a terminal completion, Discarded a terminal discard; both
    /// remove the Work from the active surface. The backend blocks the close
    /// when the owning agent session is still live. Worktree and branch remain.
    CloseWork {
        work_id: String,
        close_kind: String,
    },
}

/// Browser-side metadata-only UI trace payload sent by Diagnostics > Stop UI
/// Trace. Top-level fields are typed so backend validation is explicit, while
/// individual entries remain schema-flexible for low-friction diagnostics.
#[derive(Debug, Clone, Deserialize)]
pub struct UiTracePayload {
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    entries: Option<Vec<UiTraceEntry>>,
}

impl UiTracePayload {
    pub fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    pub fn entries(&self) -> Result<&[UiTraceEntry], &'static str> {
        self.entries
            .as_deref()
            .ok_or("trace payload missing entries array")
    }
}

/// One trace entry. Non-object entries are preserved as invalid entries so the
/// artifact can still be written and inspected instead of dropping the session.
#[derive(Debug, Clone)]
pub struct UiTraceEntry {
    fields: Option<serde_json::Map<String, serde_json::Value>>,
}

impl UiTraceEntry {
    pub fn field(&self, key: &str) -> Option<&serde_json::Value> {
        self.fields.as_ref()?.get(key)
    }

    pub fn fields(&self) -> Option<&serde_json::Map<String, serde_json::Value>> {
        self.fields.as_ref()
    }
}

impl<'de> Deserialize<'de> for UiTraceEntry {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = serde_json::Value::deserialize(deserializer)?;
        let fields = match value {
            serde_json::Value::Object(fields) => Some(fields),
            _ => None,
        };
        Ok(Self { fields })
    }
}

fn default_board_history_limit() -> usize {
    50
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceView {
    pub windows: Vec<PersistedWindowState>,
    // Compatibility field only. Workspace history is intentionally not carried
    // by frequently-broadcast workspace_state events; active_work_projection is
    // the owner for work item / history payloads.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub work_items: Vec<WorkspaceHistoryView>,
    /// Windows whose agent is still being started, or never started.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub launches: Vec<crate::launch_stage::WindowLaunchView>,
    /// Stopped windows whose agent gwt did not bring back, and why.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub not_resumed: Vec<crate::session_history::SessionNotResumedView>,
}

/// The `id` of a page without a project in `load_logs` and `export_logs`. It
/// has no Logs window, and reads gwt's own log only.
pub const MACHINE_LOGS_ID: &str = "machine-logs";

/// Select the owning project's log or process-wide diagnostics.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LogScopeSelection {
    #[default]
    Project,
    Global,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProjectTabView {
    pub id: String,
    /// Canonical repository identity used to bind a browser connection.
    pub project_key: String,
    pub title: String,
    pub project_root: String,
    /// How the folders below are written on the screen; their paths are keys.
    #[serde(default)]
    pub place_names: Vec<crate::home_path::PlaceName>,
    pub project_scope: String,
    pub kind: ProjectKind,
    pub workspace: WorkspaceView,
    #[serde(default)]
    pub running_agent_count: u32,
    #[serde(default)]
    pub running_agents: Vec<RunningAgentSummary>,
    #[serde(default)]
    pub execution: Option<ProjectExecutionStatusView>,
}

/// Project-local observed execution, separate from the durable user choice.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectExecutionStatusView {
    pub project_key: String,
    pub generation: u64,
    pub revision: u64,
    pub choice: Option<gwt_core::project_execution_policy::Choice>,
    pub effective_state: String,
    pub start_reason: String,
    pub view_state: String,
    pub lineage_summary: Vec<String>,
    pub operation_outcome: Option<ProjectExecutionOperationView>,
    pub observed_at: String,
    pub degraded: bool,
    pub recovery_operation: Option<String>,
    pub view_set_revision: u64,
    #[serde(default)]
    pub policy_corruption_digest: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectExecutionOperationView {
    pub operation_id: String,
    pub before_revision: u64,
    pub after_revision: u64,
    pub generation: u64,
    pub choice: gwt_core::project_execution_policy::Choice,
    pub effect_state: gwt_core::project_execution_policy::EffectState,
    pub reason: Option<String>,
    pub decided_at: gwt_core::timestamp::UtcTimestamp,
}

impl From<&gwt_core::project_execution_policy::Receipt> for ProjectExecutionOperationView {
    fn from(receipt: &gwt_core::project_execution_policy::Receipt) -> Self {
        Self {
            operation_id: receipt.operation_id.clone(),
            before_revision: receipt.before_revision,
            after_revision: receipt.after_revision,
            generation: receipt.generation,
            choice: receipt.choice,
            effect_state: receipt.effect_state,
            reason: receipt.reason.clone(),
            decided_at: receipt.decided_at,
        }
    }
}

/// Client-bound, single-use authority for one incarnation of an open Project.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CloseProjectToken {
    pub project_key: String,
    pub generation: u64,
    pub nonce: String,
}

// SPEC-2013 FR-011: project tab close 確認 modal が表示する running agent の
// 最小情報。`display_name` は `dynamic_title` → `purpose_title` → `title` の
// 優先順で、`branch` は worktree から導出する。frontend はこのリストを
// 集計結果として消費し、tab close 経路の確認ダイアログに反映する。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RunningAgentSummary {
    pub display_name: String,
    pub branch: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RecentProjectView {
    pub path: String,
    pub title: String,
    pub kind: ProjectKind,
    /// When it was opened last, if gwt knows.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opened_at: Option<String>,
    /// Its folder was moved, renamed or deleted.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub folder_gone: bool,
    /// Issue #4538 AC-3: path-free `/p/<key>` link target. `None` until the
    /// runtime has resolved the repository identity off the tao thread.
    #[serde(default)]
    pub project_key: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GitHubRepositorySearchResultView {
    pub full_name: String,
    pub description: Option<String>,
    pub url: String,
    pub default_branch: Option<String>,
    pub visibility: Option<String>,
    pub updated_at: Option<String>,
    /// The project that has it on this computer, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_key: Option<String>,
    /// That project is open now.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub open: bool,
}

/// A folder under Git that could be opened as a project.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FoundFolderView {
    pub name: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    /// The project that it already is, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_key: Option<String>,
    /// That project is open now.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub open: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProfileEnvEntryView {
    pub key: String,
    pub value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProfileEntryView {
    pub name: String,
    pub description: String,
    pub env_vars: Vec<ProfileEnvEntryView>,
    pub disabled_env: Vec<String>,
    pub is_default: bool,
    pub is_active: bool,
    #[serde(default)]
    pub assigned_project_count: usize,
    /// Names of those projects, as far as gwt still lists them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assigned_projects: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProfileSnapshotView {
    pub active_profile: String,
    pub selected_profile: String,
    pub profiles: Vec<ProfileEntryView>,
    #[serde(default)]
    pub os_env: Vec<ProfileEnvEntryView>,
    pub merged_preview: Vec<ProfileEnvEntryView>,
}

/// Health of one authenticated project execution owner, separate from browser connectivity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectOwnerHealthState {
    Connecting,
    Healthy,
    Degraded,
    Wedged,
}

/// Issue #7728: what the one project stop/start controls. The frontend
/// derives Running / Stop pending / Stopped from these inputs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProjectAutonomyView {
    pub monitor_enabled: bool,
    pub pm_paused: bool,
    /// Agents Issues launched that are still finishing their work.
    pub active_agents: u32,
    /// Tasks that wait for their turn; absent until the scheduler told.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queued_tasks: Option<u32>,
    /// The next Start also turns automatic work on; tell the user first.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub start_notice: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drain: Option<crate::scheduler::ProjectDrain>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProjectOwnerHealthView {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recovery_id: Option<String>,
    /// gwt refuses this project's record, and a person can put it right.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub record_repair: Option<crate::agent_registry::RecordRepairView>,
    pub project_key: String,
    pub state: ProjectOwnerHealthState,
    pub detail: Option<String>,
}

/// What the header can tell about the live agents in one project.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ProjectActivity {
    #[default]
    Unavailable,
    Running { count: usize },
    NoTasks,
    Starting,
    Queued,
    ProjectStopping,
    ProjectStopped,
    AutoStartOff,
    UpdateDrain,
    SettingsRequired,
    SignInRequired,
    QuotaHold,
    GithubBudgetHold,
    SlotsFull,
    WaitingForPm,
    SelectionPending,
    ProjectWaiting,
    QueueError,
    TaskError,
}

/// One open project in the navigation on the left of every page
/// (project-per-browser-tab FR-043). It never carries a folder path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SideProjectView {
    pub project_key: String,
    pub title: String,
    /// The mark a person chose; none is made from the title.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mark: Option<String>,
    /// Where the picture a person chose is. The letters stand in for it when
    /// it cannot be shown.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub picture: Option<String>,
    /// Tasks at work, not agents: several agents can share one task.
    pub running: usize,
    pub activity: ProjectActivity,
    /// Agents that take one of the places of this computer: all that have a
    /// process, also one that waits for an answer or reviews a task.
    pub places: usize,
    /// None of its tasks goes on now, because the agents wait for a usage
    /// limit; with the first time that one is back (project-list-screen FR-016).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<crate::pm_limit::PmLimit>,
    /// A task of it failed.
    pub error: bool,
    /// Its own PM could not start or ended with an error.
    pub pm_error: bool,
    /// What its own PM does now; none where a project has no PM.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pm: Option<PmCondition>,
    /// Its backend cannot be reached now.
    pub disconnected: bool,
    /// The first tasks in line, while the project starts tasks by itself.
    pub next: Vec<SideNextView>,
    /// What it built so far (task-site FR-020); none before its first
    /// finished task, and while that is not known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub town: Option<std::sync::Arc<crate::work_results::town::Town>>,
}

/// One task in line, for the list of projects (project-list-screen FR-009).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SideNextView {
    pub issue_number: u64,
    pub title: String,
    /// Its place in this project's line, counted from 1.
    pub position: usize,
}

/// What the PM of the whole computer is doing, beside its entry in the
/// navigation (gui-full-refresh FR-009).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SidePmState {
    Running,
    Starting,
    /// It waits until its account can be used again.
    Limit,
    Stopped,
}

/// How many of something today, over the open projects. A project that could
/// not be read is counted apart, so that nothing unknown reads as zero.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct TodayCount {
    pub count: usize,
    pub unread_projects: usize,
}

/// An answered question of one task, for its conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TaskAnswer {
    pub id: String,
    pub question: String,
    pub answer: String,
    pub by: gwt_core::decision_queue::AnsweredBy,
    pub at: gwt_core::timestamp::UtcTimestamp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PmCondition {
    Running,
    Starting,
    /// It asks in its terminal.
    Waiting,
    /// It waits for its provider's quota.
    Limit,
    /// It could not start.
    Blocked,
    Stopped,
}

/// One PM in Settings > PM (settings-and-profiles FR-039).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PmRow {
    pub project_key: String,
    pub name: String,
    pub state: PmCondition,
    /// What it asks for, or why it could not start.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// What the person can do about a start that failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_step: Option<String>,
    /// What stopped that start.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub block: Option<crate::pm_registry::PmStartBlockKind>,
    /// When its quota is back, if the provider said so.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub returns_at: Option<gwt_core::timestamp::UtcTimestamp>,
}

/// What a task in the navigation is doing, the most pressing first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SideTaskState {
    /// It waits for a person.
    Waiting,
    Error,
    Running,
    /// It cannot move on yet, and nobody was asked: a usage limit, another
    /// account, or a task that gwt gave up.
    Paused,
    Stopped,
    Idle,
}

/// One task in the navigation: an Issue at work, or an agent without one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SideTaskView {
    pub id: String,
    pub project_key: String,
    pub issue_number: Option<u64>,
    pub title: String,
    pub state: SideTaskState,
    /// It is at work, or something happened to it in the last three days. The
    /// pages show the others only where a person looks for them.
    pub recent: bool,
    /// When its newest agent started, in milliseconds.
    pub started_at_ms: Option<u64>,
    /// The agent window that opens it, while there is one.
    pub window_id: Option<String>,
    /// The tool of that window, for its figure on Home.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// The names of the labels of its Issue, for the kind of its building
    /// (task-site FR-021). This and what follows is only there for a recent
    /// task, and where it is known.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    /// The commits of its work that the project's base does not have.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commits: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub record: Option<Box<SideTaskRecord>>,
}

/// What the scheduler recorded of a task, as far as its picture shows it. The
/// fields are named as in [`crate::scheduler::AutonomousIssueSummary`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SideTaskRecord {
    pub phase: crate::AutonomousPhase,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conditions: Option<crate::scheduler::ConditionsMet>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gate_hold: Option<SideGateHold>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_failure: Option<SideReviewFailure>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SideGateHold {
    pub reason: String,
    /// The names of the required checks that failed.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub failed_checks: std::collections::BTreeMap<String, bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SideReviewFailure {
    pub reviewed_sha: String,
}

/// One line of what gwt's own commands printed, or where one starts and ends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CommandOutputLine {
    pub kind: gwt_core::process_console::ProcessKind,
    /// The command it belongs to, counted for each kind.
    pub command: u64,
    pub at: gwt_core::timestamp::UtcTimestamp,
    pub text: String,
    #[serde(flatten)]
    pub part: CommandOutputPart,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "part", rename_all = "snake_case")]
pub enum CommandOutputPart {
    Start,
    Output,
    End {
        exit_code: Option<i32>,
        duration_ms: u64,
    },
    Note,
}

/// One message between agents, as the Logs screen lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LogMessageView {
    pub id: String,
    pub created_at: gwt_core::timestamp::UtcTimestamp,
    pub author: String,
    pub kind: gwt_core::coordination::BoardEntryKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub body: String,
    /// The task it is about, when the message names one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issue: Option<u64>,
}

impl From<&gwt_core::coordination::BoardEntry> for LogMessageView {
    fn from(entry: &gwt_core::coordination::BoardEntry) -> Self {
        // A message written under an agent's name keeps it; the others say the tool.
        let author = match &entry.origin_agent_name {
            Some(name) if !name.trim().is_empty() => format!("{} ({})", name.trim(), entry.author),
            _ => entry.author.clone(),
        };
        Self {
            id: entry.id.clone(),
            created_at: entry.created_at,
            author,
            kind: entry.kind.clone(),
            title: entry.title.clone(),
            body: entry.body.clone(),
            issue: entry
                .related_owners
                .iter()
                .find_map(|owner| owner.trim().trim_start_matches('#').parse().ok()),
        }
    }
}

/// Issue #7654: one open project's waiting decisions, as its queue counts
/// them. `None` when the queue could not be read: unknown, never zero.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DecisionCountView {
    pub project_key: String,
    pub waiting_count: Option<usize>,
    /// Merged tasks with a check that only the person makes.
    pub checks_count: usize,
    /// Agents that wait in their terminal for the person.
    pub asking_count: usize,
}

/// An agent that waits in its terminal for the person's answer, and not for a
/// decision of the queue (decision-queue FR-019).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AskingAgentView {
    pub window_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issue_number: Option<u64>,
    pub title: String,
    /// What it waits for, when its tool says so.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// The session, to tell it from one that waits for a decision.
    #[serde(skip)]
    pub session_id: Option<String>,
}

/// A merged task with checks that only the person makes
/// (issue-completion-settlement FR-034).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OwnChecksView {
    pub issue_number: u64,
    pub title: String,
    pub count: usize,
}

/// Issue #7639: what one open project contributes to the Home conversation.
/// Project work status and counts stay on the project's own
/// page (design item 5). Issue #7742: they are the project's gwtd decision
/// queue, so Home, the header and the Decide screen show the same decisions.
#[derive(Debug, Clone, Serialize)]
pub struct HomeProjectConversationView {
    pub project_key: String,
    pub title: String,
    /// Whether a PM session is registered for this project and can be sent to.
    pub pm_available: bool,
    /// The window with this PM's terminal, while it runs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pm_window_id: Option<String>,
    /// The registered PM session stopped or was interrupted.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub pm_interrupted: bool,
    /// The PM waits for its provider's quota. Messages are kept until then.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pm_limit: Option<crate::pm_limit::PmLimit>,
    /// Why the PM does not answer, when it is not the quota.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pm_hold: Option<crate::pm_hold::PmHold>,
    /// What the PM says it is on. Only a project's own page reads it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pm_present: Option<crate::pm_current::PmPresent>,
    /// When the PM went on without its earlier conversation, and why.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub new_conversations: Vec<crate::pm_registry::PmNewConversation>,
    /// What was said to this PM meanwhile, oldest first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub held: Vec<crate::overall_pm::delivery::Held>,
    /// The PM is in the middle of a turn.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub pm_working: bool,
    /// Which run of gwt knows what was said, see [`crate::pm_words::run`].
    pub run: String,
    /// What the person said to the PM and its conversation does not hold yet.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sent: Vec<crate::pm_words::SentWords>,
    /// What the pages that sent them call messages of the conversation and
    /// words in `held`, by their id.
    #[serde(skip_serializing_if = "std::collections::HashMap::is_empty")]
    pub names: std::collections::HashMap<String, String>,
    /// The queue's own waiting count; Home never recounts the items.
    pub waiting_count: usize,
    pub decisions: Vec<gwt_core::decision_queue::DecisionItem>,
    /// Merged tasks that wait for the person's own checks.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<OwnChecksView>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub asking: Vec<AskingAgentView>,
    /// Cards the PM took back, with when and why. Not waiting.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub withdrawn: Vec<gwt_core::decision_queue::DecisionItem>,
    /// The latest answers. Only a project's own page reads the two lists.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub answered: Vec<gwt_core::decision_queue::AnsweredDecision>,
    pub answered_count: usize,
    pub unrecorded_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation: Option<crate::pm_conversation::HomeConversationPage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The machine's designated PM, shown in the Home conversation and header.
#[derive(Debug, Clone, Serialize)]
pub struct HomePmView {
    pub name: String,
    #[serde(skip_serializing_if = "crate::agent_names::AgentAvatar::is_unset")]
    pub avatar: crate::agent_names::AgentAvatar,
}

impl HomeProjectConversationView {
    pub fn from_queue(
        project_key: String,
        title: String,
        pm_available: bool,
        queue: std::result::Result<gwt_core::decision_queue::QueueSnapshot, String>,
    ) -> Self {
        let (queue, error) = match queue {
            Ok(queue) => (queue, None),
            Err(error) => (Default::default(), Some(error)),
        };
        Self {
            project_key,
            title,
            pm_available,
            pm_window_id: None,
            pm_interrupted: false,
            pm_limit: None,
            pm_hold: None,
            pm_present: None,
            new_conversations: Vec::new(),
            held: Vec::new(),
            pm_working: false,
            run: crate::pm_words::run().to_owned(),
            sent: Vec::new(),
            names: Default::default(),
            waiting_count: queue.waiting_count,
            decisions: queue.items,
            checks: Vec::new(),
            asking: Vec::new(),
            withdrawn: queue.withdrawn,
            answered: queue.answered,
            answered_count: queue.answered_count,
            unrecorded_count: queue.unrecorded_count,
            conversation: None,
            error,
        }
    }

    /// Home reads every open project. It draws no answers, and of what was
    /// taken back only the last day.
    pub fn trim_for_home(&mut self) {
        let now = gwt_core::timestamp::UtcTimestamp::now();
        self.withdrawn.retain(|item| {
            item.withdrawal
                .as_ref()
                .is_some_and(|ended| now.whole_seconds_since(ended.withdrawn_at) < 24 * 60 * 60)
        });
        self.answered = Vec::new();
    }
}

/// How the folder of a project was found when the project did not open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectFolderState {
    /// Moved, renamed or deleted: the place that held it is there without it.
    Gone,
    /// The place that held it is not there either, or is empty, as after a
    /// disk was unplugged.
    Unreachable,
    /// The system does not let gwt read it.
    NoAccess,
    /// It is there without the project's Git repository.
    NoRepository,
    /// It is there, and the project did not open for another reason.
    Failed,
    /// gwt was asked for another project before this one was ready.
    Superseded,
}

/// The folder of a closed project whose page was opened. Only the pages at
/// that project's own address receive it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectFolderView {
    pub title: String,
    pub path: String,
    pub state: ProjectFolderState,
    /// What went wrong, when the folder itself was there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Lightweight project catalog. No workspace, terminal, or agent payloads.
#[derive(Debug, Clone, Serialize)]
pub struct HubProjectView {
    pub execution: Option<ProjectExecutionStatusView>,
    /// Issue #7728: the inputs of the project's autonomy state.
    pub autonomy: Option<ProjectAutonomyView>,
    pub owner_health: Option<ProjectOwnerHealthView>,
    pub id: String,
    pub project_key: String,
    pub title: String,
    pub kind: ProjectKind,
    /// Only for the search of the list, which finds a project by its place.
    /// The page never shows it (project-list-screen FR-004).
    pub path: String,
}

/// Public projection contains no daemon credentials or process identity.
#[derive(Debug, Clone, Serialize)]
pub struct OrphanDaemonView {
    pub project_key: String,
    pub title: String,
    pub detail: String,
    pub observation_token: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct HubStateView {
    pub orphan_daemons: Vec<OrphanDaemonView>,
    pub app_version: String,
    /// The machine this gwt runs on, so pages of several machines open in one
    /// browser can be told apart.
    pub device_name: String,
    pub projects: Vec<HubProjectView>,
    pub recent_projects: Vec<RecentProjectView>,
    /// Set while GitHub refuses this machine's requests, for every project.
    /// The page drops the notice itself once `until` has passed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub github_limit: Option<gwt_core::github_budget::GithubRefusal>,
    /// Set while the person has to sign in to GitHub again, or lacks a
    /// permission, for every project (github-api-budget FR-012).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub github_sign_in: Option<gwt_core::github_sign_in::SignInProblem>,
    /// Set while gwt cannot write with the App of these projects
    /// (github-identity-separation FR-053).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub github_app_stop: Option<crate::github_apps::StoppedApp>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AppStateView {
    pub app_version: String,
    pub tabs: Vec<ProjectTabView>,
    pub active_tab_id: Option<String>,
    pub recent_projects: Vec<RecentProjectView>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ActiveWorkAgentView {
    /// What a blocked agent waits for, as its last `blocked` post says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stuck: Option<gwt_core::stuck_reason::StuckReason>,
    pub session_id: String,
    pub window_id: Option<String>,
    pub agent_id: String,
    /// The tool's own color. The page only shows it (SPEC #2133 FR-001).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_color: Option<gwt_agent::AgentColor>,
    pub display_name: String,
    #[serde(default)]
    pub agent_name: Option<String>,
    pub affiliation_status: String,
    pub workspace_id: Option<String>,
    pub status_category: String,
    pub current_focus: Option<String>,
    pub title_summary: Option<String>,
    pub branch: Option<String>,
    pub worktree_path: Option<String>,
    pub last_board_entry_id: Option<String>,
    pub last_board_entry_kind: Option<String>,
    pub coordination_scope: Option<String>,
    pub updated_at: String,
    /// Sessions (agent-tool conversation UUIDs) observed under this Work, in
    /// arrival order. Drives the Session-centric detail rendering; empty when no
    /// Session history was recorded yet.
    #[serde(default)]
    pub sessions: Vec<WorkspaceHistorySessionView>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkspaceJournalEntryView {
    pub id: String,
    pub updated_at: String,
    pub title: Option<String>,
    pub status_category: Option<String>,
    pub status_text: Option<String>,
    pub summary: Option<String>,
    #[serde(default)]
    pub progress_summary: Option<String>,
    pub owner: Option<String>,
    pub next_action: Option<String>,
    pub agent_session_id: Option<String>,
    pub agent_current_focus: Option<String>,
    pub agent_title_summary: Option<String>,
}

/// One agent-tool conversation session (the Session level of Workspace → Work →
/// Session) shown under a Work. `agent_session_id` is the agent tool's
/// conversation UUID and is distinct from the parent Work's `session_id` (the
/// gwt session / launch id). A single Work (launch) can hold several of these
/// because Claude Code / Codex split conversations on `/clear`, context limit,
/// or resume fork.
fn default_resumable_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkspaceHistorySessionView {
    pub agent_session_id: String,
    pub started_at: String,
    /// True for the Work's current (latest) conversation session.
    pub is_active: bool,
    /// SPEC-2359: whether this conversation can be handed to the agent CLI as a
    /// `--resume` target. When false the surface renders the Session as
    /// history-only (no Resume control) so a button that would silently fail is
    /// never shown. Defaults to true for forward compatibility.
    #[serde(default = "default_resumable_true")]
    pub resumable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkspaceHistoryAgentView {
    pub session_id: String,
    pub agent_id: Option<String>,
    /// The tool's own color. The page only shows it (SPEC #2133 FR-001).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_color: Option<gwt_agent::AgentColor>,
    pub display_name: Option<String>,
    pub updated_at: String,
    /// Sessions (agent-tool conversation UUIDs) observed under this Work, in
    /// arrival order. Empty when no Session history was recorded yet.
    #[serde(default)]
    pub sessions: Vec<WorkspaceHistorySessionView>,
}

pub type WorkAgentView = WorkspaceHistoryAgentView;

/// Read-only execution diagnosis shared by the CLI status operation and the
/// Workspace detail surface. String fields preserve the stable snake_case wire
/// values produced by the execution state machine.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkspaceExecutionDiagnosisView {
    #[serde(default = "default_execution_diagnosis_schema_version")]
    pub schema_version: u32,
    pub ecr_status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_number: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missing_verification: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation_id: Option<String>,
    pub binding_state: String,
    pub binding_cause: String,
    pub verification_state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trivial_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub generated_outputs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability_generation: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continuation: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_update_applicable: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_update_applicability_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub obligation_revival: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding_repair: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repair: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_event_receipt_generation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_event_receipt_matches_current_generation: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settlement: Option<serde_json::Value>,
    pub settlement_severity: String,
    #[serde(default)]
    pub settlement_obligation_open: bool,
    #[serde(default)]
    pub open_obligations: Vec<String>,
    #[serde(default)]
    pub available_recoveries: Vec<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

fn default_execution_diagnosis_schema_version() -> u32 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkspaceExecutionContainerView {
    pub branch: Option<String>,
    pub worktree_path: Option<String>,
    pub pr_number: Option<u64>,
    pub pr_url: Option<String>,
    pub pr_state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnosis: Option<WorkspaceExecutionDiagnosisView>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkspaceHistoryEventView {
    pub id: String,
    pub workspace_id: String,
    pub kind: String,
    pub title: Option<String>,
    pub intent: Option<String>,
    pub summary: Option<String>,
    #[serde(default)]
    pub progress_summary: Option<String>,
    pub status_category: Option<String>,
    pub owner: Option<String>,
    pub next_action: Option<String>,
    pub agent_session_id: Option<String>,
    pub board_entry_id: Option<String>,
    pub related_workspace_id: Option<String>,
    pub updated_at: String,
}

pub type WorkEventView = WorkspaceHistoryEventView;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkspaceHistoryView {
    pub id: String,
    pub title: String,
    pub intent: Option<String>,
    pub summary: Option<String>,
    #[serde(default)]
    pub progress_summary: Option<String>,
    pub status_category: String,
    pub owner: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub completed_at: Option<String>,
    pub agents: Vec<WorkspaceHistoryAgentView>,
    pub execution_containers: Vec<WorkspaceExecutionContainerView>,
    pub board_refs: Vec<String>,
    pub related_workspace_ids: Vec<String>,
    pub events: Vec<WorkspaceHistoryEventView>,
}

pub type WorkItemView = WorkspaceHistoryView;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ActiveWorkCleanupCandidateView {
    pub branch: String,
    pub worktree_path: Option<String>,
    pub reason: String,
    pub default_delete_remote: bool,
    pub remote_delete_available: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ManagedHookPendingDiscussionView {
    pub proposal_label: String,
    pub proposal_title: String,
    pub next_question: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ManagedHookPendingGoalView {
    pub proposal_label: String,
    pub proposal_title: String,
    pub condition: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ManagedHookSlowHandlerView {
    pub event: String,
    pub handler: String,
    pub status: String,
    pub duration_ms: u64,
    pub occurred_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ManagedHookHealthView {
    pub status: String,
    pub last_event: Option<String>,
    pub last_event_at: Option<String>,
    pub pending_discussion: Option<ManagedHookPendingDiscussionView>,
    pub pending_goal: Option<ManagedHookPendingGoalView>,
    #[serde(default)]
    pub slow_handlers: Vec<ManagedHookSlowHandlerView>,
    #[serde(default)]
    pub issues: Vec<String>,
}

/// SPEC-2359 Phase W-12 (FR-349): default wire value for
/// [`ActiveWorkItemView::lifecycle_state`] when deserializing payloads that
/// predate the field. Legacy active Work entries are always live (a group of
/// an assigned, running agent), so the back-compat default is `"active"`.
fn default_work_lifecycle_state() -> String {
    "active".to_string()
}

/// One launch-scoped Work contained by a canonical-branch Workspace row.
///
/// Workspace is a read projection; lifecycle operations target this stable
/// Work identity. The parent row keeps its legacy lifecycle fields only for
/// older consumers and never supplies an implicit close target.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ActiveWorkspaceWorkView {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub work_summary: Option<String>,
    pub status_category: String,
    pub status_text: String,
    #[serde(default)]
    pub owner: Option<String>,
    #[serde(default = "default_work_lifecycle_state")]
    pub lifecycle_state: String,
    #[serde(default)]
    pub closed_at: Option<String>,
    #[serde(default)]
    pub manual_close_allowed: bool,
    #[serde(default)]
    pub close_blocked_reason: Option<String>,
    #[serde(default)]
    pub agents: Vec<ActiveWorkAgentView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_diagnosis: Option<WorkspaceExecutionDiagnosisView>,
    #[serde(default)]
    pub updated_at: String,
}

/// Two findings about a task that cannot both hold
/// (multi-agent-discussion-mode FR-017).
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct TaskDisagreement {
    pub entry_id: String,
    /// Two round trips without new evidence (FR-060).
    pub stalled: bool,
}

/// An agent whose implementation is interrupted until it answered
/// (agent-seat-and-conversation FR-042).
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct PausedAgent {
    pub session_id: String,
    pub asked_by: String,
    /// What the thread is about: its title, or how it begins.
    pub about: String,
}

/// What an agent concluded about a task (multi-agent-discussion-mode FR-061).
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct TaskConclusion {
    pub entry_id: String,
    pub state: gwt_core::coordination::ConclusionState,
    /// Who checked it and agrees, and who found otherwise.
    pub agreed: Vec<String>,
    pub differed: Vec<String>,
    pub open_points: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ActiveWorkItemView {
    /// Complete Issue association, independent of paginated Knowledge results.
    #[serde(default)]
    pub linked_issue_numbers: Vec<u64>,
    pub id: String,
    pub title: String,
    pub status_category: String,
    pub status_text: String,
    pub summary: Option<String>,
    #[serde(default)]
    pub progress_summary: Option<String>,
    /// SPEC-3075: human-readable "what work was running" summary for the rail
    /// row's primary label (the branch becomes the sub-line). Surfaces the
    /// agent-declared `title-summary` purpose (live, then journal-recorded),
    /// then a non-identifier recorded title, then the owner. `None` when nothing
    /// distinct from the branch is known — the UI then labels the row by branch.
    /// Display-only; never the Work identity. Default for legacy payloads.
    #[serde(default)]
    pub work_summary: Option<String>,
    pub owner: Option<String>,
    pub next_action: Option<String>,
    pub active_agents: usize,
    pub blocked_agents: usize,
    pub branch: Option<String>,
    pub worktree_path: Option<String>,
    /// Worktree-specific managed-hook health. Unlike the projection-level
    /// compatibility field, this is audited against this row's exact worktree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed_hook_health: Option<ManagedHookHealthView>,
    pub pr_number: Option<u64>,
    pub pr_url: Option<String>,
    pub pr_state: Option<String>,
    pub board_refs: std::sync::Arc<[String]>,
    pub agents: Vec<ActiveWorkAgentView>,
    /// Launch-scoped Works grouped under this canonical-branch Workspace.
    /// Empty for legacy payloads; consumers must not infer an operation target
    /// from the parent row when no child Work is present.
    #[serde(default)]
    pub works: Vec<ActiveWorkspaceWorkView>,
    /// SPEC-2359 Phase W-12 (FR-349): agent-session Work lifecycle state
    /// (active / paused / done / discarded). Distinct from `status_category`
    /// which tracks runtime agent activity. Back-compat default is `"active"`.
    #[serde(default = "default_work_lifecycle_state")]
    pub lifecycle_state: String,
    /// SPEC-2359 Phase W-12 (FR-349): RFC3339 timestamp of the explicit user
    /// close (Done / Discarded). None while the Work is active / paused.
    #[serde(default)]
    pub closed_at: Option<String>,
    /// SPEC-2359 Phase W-16 (FR-402): total agents known for this Workspace
    /// (record agents plus machine-local ledger sessions for its branch). The
    /// `agents` list is capped on the wire, so the frontend renders
    /// "+N more sessions" from this count. `0` means "not computed" (legacy
    /// payloads) and must not render a label.
    #[serde(default)]
    pub session_agent_total: u32,
    /// SPEC-2359 Phase W-16 (FR-403): RFC3339 timestamp of the Workspace's
    /// last update (record `updated_at`). The list sorts by
    /// `max(updated_at, agents[].updated_at)` descending so the most recently
    /// touched branch is on top. Empty string for legacy payloads.
    #[serde(default)]
    pub updated_at: String,
    /// SPEC-2359 Phase W-15 (FR-386): true when the Workspace's branch is
    /// fully merged into a canonical base on origin (background scan via
    /// `git cherry`) or its PR state is merged — i.e. the worktree/branch is
    /// safe to delete. Display-only; no automatic close (US-61).
    #[serde(default)]
    pub merged_into_base: bool,
    /// SPEC-2359 W16-2 (FR-389): Workspace grouping key — Works sharing a
    /// canonical branch (any spelling) carry the same key and merge into one
    /// Workspace row at view assembly. `None` on legacy payloads.
    #[serde(default)]
    pub workspace_key: Option<String>,
    /// SPEC-2359 W16-3 (FR-390): the branch exists only as a fetched remote
    /// ref — no local worktree. Display-only; launching materializes the
    /// worktree through the existing Launch path. Default false (legacy).
    #[serde(default)]
    pub remote_only: bool,
    /// SPEC-2359 W16-4 (FR-391): derived Done classification — the branch is
    /// merged into a base AND the Workspace has no update after the merge
    /// reference time. Display-only (US-61: never records a close); clears
    /// automatically when the Workspace is updated after the merge.
    #[serde(default)]
    pub done_equivalent: bool,
    /// SPEC-2359 US-78: row-level cleanup candidate generated by the backend
    /// after applying the live-agent guard. The frontend must not infer
    /// cleanup eligibility from `merged_into_base` alone.
    #[serde(default)]
    pub cleanup_candidate: Option<ActiveWorkCleanupCandidateView>,
    /// SPEC-2359 US-84: row-level cleanup was eligible, but actual deletion is
    /// blocked by live use (for example a live agent or process cwd). Display
    /// only; the frontend must keep the action disabled while this is present.
    #[serde(default)]
    pub cleanup_blocked_reason: Option<String>,
}

/// Read-only membership measured from this GUI host's current agent children.
/// This does not grant launch, close, or Issues slot authority.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LocalAgentActivityView {
    pub project_key: String,
    pub host_id: String,
    pub observed_at: String,
    /// `None` is an attempted observation with unknown membership; an empty
    /// vector is an observed zero, not missing census data.
    #[serde(default)]
    pub agents: Option<Vec<LocalAgentActivityAgentView>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LocalAgentActivityAgentView {
    pub window_id: String,
    pub session_id: String,
    pub runtime_incarnation: u64,
    pub issue_number: Option<u64>,
    pub is_pm: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_task: Option<String>,
    /// Present only with a fresh PM report. Without a trigger, action is unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_trigger: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_action: Option<String>,
    /// Issue #7035 AC-1: an independent review window holds an Issues slot
    /// without a roster member, so the Agents surface lists it separately.
    #[serde(default)]
    pub review_dispatch: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_name: Option<String>,
    /// What its newest check is doing. Absent when it never ran one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification: Option<AgentVerificationView>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AgentVerificationState {
    /// It waits for its turn.
    Waiting,
    Running,
    /// Its turn did not come within the limit, so it has to be run again.
    Deferred,
    /// It was cancelled, or whatever ran it is gone.
    Interrupted,
    Passed,
    Failed,
    /// The code changed while it ran, so its result says nothing.
    Outdated,
}

/// Why a check waits. These fixed reasons are all that is shared: who holds the
/// slot stays in the local tool output (FR-7348).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AgentVerificationWaitReason {
    /// Another check runs in the same worktree.
    WorktreeClaim,
    /// Another check or a clean-up uses the same build folder.
    CargoTarget,
    /// Every check slot of this computer is taken.
    HostAdmission,
    /// The disk has no room for what the check builds.
    DiskSpace,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentVerificationView {
    pub state: AgentVerificationState,
    /// When it entered this state, RFC 3339.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_reason: Option<AgentVerificationWaitReason>,
    /// When the wait began. The page counts from it, so nothing is sent while
    /// the wait goes on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_since: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_seconds: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ActiveWorkProjectionView {
    /// Verified Work successor links, independent of the bounded Board references.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub board_predecessors: std::collections::BTreeMap<String, String>,
    pub id: String,
    pub title: String,
    pub status_category: String,
    pub status_text: String,
    pub summary: Option<String>,
    #[serde(default)]
    pub progress_summary: Option<String>,
    pub owner: Option<String>,
    pub next_action: Option<String>,
    pub active_agents: usize,
    pub blocked_agents: usize,
    pub branch: Option<String>,
    pub worktree_path: Option<String>,
    pub pr_number: Option<u64>,
    pub pr_url: Option<String>,
    pub pr_state: Option<String>,
    pub pr_created_at: Option<String>,
    pub board_refs: Vec<String>,
    pub journal_entries: Vec<WorkspaceJournalEntryView>,
    #[serde(default, alias = "workspaces", alias = "work_items")]
    pub works: Vec<WorkspaceHistoryView>,
    pub cleanup_candidate: Option<ActiveWorkCleanupCandidateView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed_hook_health: Option<ManagedHookHealthView>,
    #[serde(default)]
    pub active_work_count: usize,
    #[serde(default)]
    pub active_works: Vec<ActiveWorkItemView>,
    pub agents: Vec<ActiveWorkAgentView>,
    #[serde(default)]
    pub unassigned_agents: Vec<ActiveWorkAgentView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_agent_activity: Option<LocalAgentActivityView>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RuntimeHealthSnapshotView {
    pub generated_at: String,
    pub state: String,
    pub cpu_percent: Option<f32>,
    pub memory_bytes: u64,
    pub process_count: usize,
    pub runner_count: usize,
    pub queue: RuntimeHealthQueueView,
    pub processes: Vec<RuntimeHealthProcessView>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RuntimeHealthQueueView {
    pub client_count: usize,
    pub queued_entries: usize,
    pub dirty_panes: usize,
    pub dropped_lossy: u64,
    pub dropped_lossy_delta: u64,
    pub dead_clients: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct RuntimeHealthProcessView {
    pub pid: u32,
    pub parent_pid: Option<u32>,
    pub role: String,
    pub name: String,
    pub cpu_percent: Option<f32>,
    pub memory_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focus_window_id: Option<String>,
}

/// SPEC-3431 FR-026: one agent the PM may be configured to run as.
///
/// Deliberately a two-field view rather than the Launch Wizard's `AgentOption`:
/// the PM picker offers no version pinning, no custom agents, and no Docker
/// target, because the only agents that can resolve the `$gwt-pm` bootstrap
/// prompt are the ones with a managed skills mirror.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PmAgentOption {
    pub id: String,
    pub name: String,
}

/// SPEC #1921 L3: read-only Settings row, without executable paths or credentials.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SupportedAgentView {
    pub id: String,
    pub name: String,
    pub installed: bool,
    /// None distinguishes an unavailable version from a known one; `installed`
    /// distinguishes a failed version probe from an agent that was not detected.
    pub installed_version: Option<String>,
    pub available_version: Option<String>,
    pub update_check_error: Option<String>,
    pub update_available: bool,
    /// Why the automatic update to `available_version` failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update_failure: Option<String>,
    pub up_to_date: bool,
    /// What was chosen for this tool alone; without it the tool follows the
    /// choice for all tools (tools-and-accounts FR-039).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_update: Option<bool>,
    /// Why gwt never updates it by itself, so there is nothing to choose.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_update_refusal: Option<String>,
    /// The version the agents gwt starts use, whatever is installed
    /// (tools-and-accounts FR-040).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kept_version: Option<String>,
    /// Why gwt cannot keep an earlier version of it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keep_refusal: Option<String>,
    /// Its copies, when there is more than one or the one there did not come
    /// from its maker's own way (tools-and-accounts FR-041).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub copies: Vec<crate::official_install::CopyView>,
    pub install_supported: bool,
    /// What installing it from gwt does, while it is not installed
    /// (tools-and-accounts FR-012).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub install: Option<crate::agent_maintenance::InstallPlan>,
    /// Node.js has to be installed first.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub needs_node: bool,
}

/// Issue #3906 AC-7 / AC-12: phases of the automatic apply announced through
/// [`BackendEvent::UpdateAutoApply`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateAutoApplyPhase {
    Scheduled,
    Postponed,
    Cancelled,
    /// Automatic apply needs an administrator; retain the staged manual action.
    ElevationRequired,
    Applying,
}

/// Server-owned project attention summary. It describes runtime state, not Work completion.
/// SPEC #5016 AC-HS1: the only source of the RUN / BLOCK / IDLE / ERROR counts. The tab
/// title, the status strip and the Works heading render these values and never recount.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectAgentAggregate {
    pub running_count: usize,
    pub block_count: usize,
    /// The part of `block_count` that waits for the operator's input.
    #[serde(default)]
    pub waiting_count: usize,
    #[serde(default)]
    pub idle_count: usize,
    pub error_count: usize,
    pub unread: bool,
    pub revision: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceStateNoticeKind {
    LoadError,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkspaceStateNoticeView {
    pub path: String,
    pub message: String,
    pub kind: WorkspaceStateNoticeKind,
    /// Unix time of the copy the person can go back to, if there is one.
    pub copy_from: Option<u64>,
    /// Why going back to it did not work.
    pub restore_problem: Option<String>,
}

/// Project-scoped, receiver-observed identity used for one fleet plan/apply cycle.
#[derive(Debug, Clone, Serialize)]
pub struct FleetPaneView {
    pub window_id: String,
    pub project_root: String,
    pub session_id: Option<String>,
    pub runtime_present: bool,
    pub child_pid: Option<u32>,
    pub child_started_at: Option<u64>,
    pub title: String,
    pub state: WindowProcessStatus,
    pub agent_name: Option<String>,
    pub preset: WindowPreset,
    pub worktree_path: String,
    pub linked_issue_number: Option<u64>,
    pub is_pm: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentRosterView {
    #[serde(default, skip_deserializing)]
    pub tuning_choices: Option<Vec<crate::launch_wizard::SchedulerAgentChoices>>,
    pub project_key: String,
    /// The project this history belongs to (Issue #4777).
    #[serde(default)]
    pub project_name: String,
    /// Its GitHub repository as `owner/repo`; absent when it cannot be read.
    #[serde(default)]
    pub repository: Option<String>,
    pub revision: u64,
    #[serde(default)]
    pub revision_decimal: String,
    pub members: Vec<AgentRosterMemberView>,
    pub capacity: usize,
    #[serde(default)]
    pub total_enabled: usize,
    pub recommended_capacity: Option<usize>,
    pub past_contributors: Vec<AgentPastContributorView>,
    pub past_complete: bool,
    pub by_session: std::collections::BTreeMap<String, AgentWorkFactsView>,
    pub error: Option<String>,
}

// The view acknowledges inherited settings explicitly; persistence keeps absent
// overrides omitted so existing core revision tokens remain stable.
fn serialize_member_core_view<S: serde::Serializer>(
    core: &Option<crate::agent_registry::AgentProfileCore>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let mut value = serde_json::to_value(core).map_err(serde::ser::Error::custom)?;
    if let Some(value) = value.as_object_mut() {
        value
            .entry("runtime_target")
            .or_insert(serde_json::Value::Null);
    }
    value.serialize(serializer)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentRosterMemberView {
    #[serde(flatten)]
    pub member: crate::agent_names::AgentMember,
    pub provider: Option<String>,
    pub model: Option<String>,
    /// Unreleased assignments across projects, for display and navigation only.
    /// The flattened member assignment remains scoped to the current project.
    #[serde(default)]
    pub active_assignments: Vec<AgentRosterAssignmentView>,
    /// Saved manual candidate input, distinct from Auto tiers and Session facts.
    #[serde(default)]
    pub saved_manual_profile: Option<crate::SchedulerLaunchProfile>,
    /// Content identity of saved manual tuning, not a chronological/CAS counter.
    #[serde(default)]
    pub saved_manual_revision: Option<String>,
    #[serde(default, serialize_with = "serialize_member_core_view")]
    pub saved_implementation_core: Option<crate::agent_registry::AgentProfileCore>,
    #[serde(default)]
    pub saved_implementation_core_revision: Option<String>,
    pub history: Vec<AgentAssignmentHistoryView>,
    pub issue_count: Option<usize>,
    pub landed_count: Option<usize>,
    pub active_seconds: Option<u64>,
    pub tokens: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentRosterAssignmentView {
    pub project_key: String,
    pub project_name: String,
    pub session_id: Option<String>,
    pub issue_number: Option<u64>,
    /// Recorded Session status is not proof of a live process or input authority.
    pub state: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentAssignmentHistoryView {
    pub session_id: String,
    /// Recorded Session facts, independent of the member's current settings.
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub provider: Option<String>,
    /// Recorded role evidence; absent legacy evidence remains unknown.
    #[serde(default)]
    pub role: Option<String>,
    /// Recorded launch configuration. When another model stood in for it, both
    /// are named: `opus (instead of fable)` (Issue #9052).
    #[serde(default)]
    pub model: Option<String>,
    /// Reasoning the launch asked for, as recorded with the Session.
    #[serde(default)]
    pub reasoning: Option<String>,
    /// Name of the execution environment the project runs this tool on.
    /// Resolved from the project's list when the view is built; a tool with
    /// no registered environment stays unknown.
    #[serde(default)]
    pub environment: Option<String>,
    /// Why the Session runs on its account, where gwt recorded it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_choice: Option<gwt_agent::session::AccountChoice>,
    pub issue_number: Option<u64>,
    /// The Session recorded a repository other than the project's, so its
    /// issue number is not one of the project's issues.
    #[serde(default)]
    pub other_repository: bool,
    pub title: Option<String>,
    pub result: Option<String>,
    pub started_at: String,
    pub ended_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentPastContributorView {
    pub session_id: String,
    pub name: String,
    pub kind: String,
    pub issue_numbers: Vec<u64>,
    /// Issues of Sessions recorded in another repository.
    #[serde(default)]
    pub other_repository_issue_numbers: Vec<u64>,
    pub first_posted_at: Option<String>,
    pub last_posted_at: Option<String>,
    pub post_count: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentWorkFactsView {
    pub branch: Option<String>,
    /// Commits the branch has that `base_branch` does not.
    pub ahead_of_base: Option<usize>,
    /// The branch this project's work starts from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_branch: Option<String>,
    pub model: Option<String>,
    pub provider: String,
    pub last_action: Option<String>,
    pub elapsed_seconds: Option<u64>,
    pub warning_count: Option<usize>,
    /// The execution environment the project runs this tool on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
    /// Why the Session runs on its account, where gwt recorded it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_choice: Option<gwt_agent::session::AccountChoice>,
    #[serde(default)]
    pub started_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PoolAccountDirection {
    Up,
    Down,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PoolAccountProviderView {
    pub tool: String,
    pub tool_name: String,
    /// The service the tool signs in to.
    pub service_name: String,
    /// The other way to pay, for a tool that takes an API key.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key: Option<crate::setup_checks::ApiKeyWay>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked_reason: Option<String>,
    /// The tool keeps one account and it is signed in, so a new sign-in takes
    /// its place (tools-and-accounts FR-048).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub one_account_here: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct PoolAccountDeletionImpact {
    pub sessions: Vec<String>,
    pub unknown_sessions: Vec<String>,
    pub agents: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PoolExecutionAccountView {
    pub account_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PoolAccountSessionView {
    pub id: String,
    pub title: String,
    pub is_pm: bool,
    pub execution_account: PoolExecutionAccountView,
    pub account_switches: Vec<gwt_agent::session::AccountSwitch>,
    /// The accounts a person can have it go on with, in the order of use.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub other_account_ids: Vec<String>,
    /// The task it works on, and the project that has it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issue_number: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_key: Option<String>,
}

/// Issue #7841: whether an account's credential home is signed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountSignInView {
    SignedIn,
    SignedOut,
    /// gwt cannot tell without starting a sign-in.
    Unknown,
}

/// Issue #7741: an account an execution environment belongs to. Accounts of
/// one tool form its pool, in priority order (Issue #7841).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExecutionAccountView {
    pub id: String,
    pub name: String,
    pub tool: String,
    pub tool_name: String,
    /// The service the account belongs to.
    pub service_name: String,
    /// The end of the API key it pays by use with, instead of a sign-in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_end: Option<String>,
    /// The name the person gave it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub given_name: Option<String>,
    /// Who is signed in, as an email address.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    pub sign_in: AccountSignInView,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sign_in_identity: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sign_in_blocked_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delete_blocked_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delete_impact: Option<PoolAccountDeletionImpact>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub added_on_phone: Option<crate::execution_environments::AddedOnPhone>,
}

/// A tool that can use a local model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ModelServerToolView {
    pub tool: String,
    pub name: String,
    pub installed: bool,
}

/// A company whose API key gwt can use in place of a tool's own maker
/// (tools-and-accounts FR-034).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OtherCompanyView {
    pub id: String,
    /// Who gives out the keys and bills their use.
    pub name: String,
    /// What its models are called.
    pub product: String,
    pub tools: Vec<ModelServerToolView>,
    /// Why no key can be added on this computer, if so.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refusal: Option<String>,
}

/// A local model or a key of another company among the accounts
/// (tools-and-accounts FR-015 to FR-018 and FR-034).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ModelServerView {
    pub id: String,
    pub name: String,
    /// Empty for a company, whose address the person never needs.
    pub address: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub company: Option<OtherCompanyView>,
    /// The name the person gave it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub given_name: Option<String>,
    /// The end of its key, when it has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_end: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// `None` for a server that lists none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub models: Option<Vec<String>>,
    pub tools: Vec<ModelServerToolView>,
    /// Why no work can start with it, when none can.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not_ready: Option<String>,
    /// The models gwt starts work with by itself, for a key of another company.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub starts_with: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub added_on_phone: Option<crate::execution_environments::AddedOnPhone>,
}

/// What the person is told about a server before adding it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ModelServerLookView {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub models: Option<Vec<String>>,
    pub tools: Vec<ModelServerToolView>,
    /// Another computer, without encryption: a key would be readable on the way.
    pub sends_in_clear: bool,
    /// The models gwt would start work with by itself, for a key of another
    /// company.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub starts_with: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ModelServerAction {
    /// Ask a server or a company what it offers. Nothing is saved.
    Look {
        #[serde(default)]
        address: String,
        /// The id of an [`OtherCompanyView`], in place of the address.
        #[serde(default)]
        company: Option<String>,
        #[serde(default)]
        key: Option<SecretInput>,
    },
    Add {
        #[serde(default)]
        address: String,
        #[serde(default)]
        company: Option<String>,
        #[serde(default)]
        name: String,
        #[serde(default)]
        key: Option<SecretInput>,
        #[serde(default)]
        model: Option<String>,
    },
    ChooseModel {
        id: String,
        model: String,
    },
    /// Read the list of models again.
    Refresh {
        id: String,
    },
    /// Replace the key, or remove it without one.
    SetKey {
        id: String,
        #[serde(default)]
        key: Option<SecretInput>,
    },
    /// An empty name is the address again.
    Rename {
        id: String,
        name: String,
    },
    Delete {
        id: String,
    },
}

/// A project that has an execution environment on its list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExecutionEnvironmentProjectView {
    pub project_root: String,
    pub title: String,
    /// 1-based priority of the environment in that project.
    pub priority: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExecutionEnvironmentView {
    pub id: String,
    pub name: String,
    pub kind: crate::execution_environments::EnvironmentKind,
    pub account_id: String,
    pub account_name: String,
    pub via_tool: String,
    pub via_tool_name: String,
    pub runtime: crate::execution_environments::RuntimeOptions,
    /// Whether the tool sessions start with is installed on this machine.
    pub tool_installed: bool,
    /// Why Delete is disabled, when it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delete_blocked_reason: Option<String>,
    /// Why the runtime options are read-only, when they are.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime_read_only_reason: Option<String>,
    /// What the tool's own settings file says, for a read-only environment.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_settings: Option<crate::execution_environments::ToolSettings>,
    /// The mistake in the tool's own settings file, when it has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settings_problem: Option<crate::execution_environments::ToolSettingsProblem>,
    pub projects: Vec<ExecutionEnvironmentProjectView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delete_impact: Option<PoolAccountDeletionImpact>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProjectExecutionEnvironmentView {
    pub environment_id: String,
    pub tool: String,
    pub tool_name: String,
    /// The environment's name, or `None` when the project launches this tool
    /// without a registered environment.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub docker_service: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub docker_lifecycle_intent: Option<gwt_agent::DockerLifecycleIntent>,
}

/// Which accounts a known project uses (tools-and-accounts FR-031, FR-032).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProjectAccountsView {
    pub project_key: String,
    pub title: String,
    /// It uses this computer's accounts as they are.
    pub same: bool,
    /// The accounts it uses, in this computer's order.
    pub accounts: Vec<String>,
    /// It uses accounts that are added to this computer later.
    pub takes_later: bool,
    /// The project keeps its own environments, so only another sign-in of one
    /// it has is used there.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sign_ins_only: bool,
}

/// The current project's available execution environments, in priority order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProjectExecutionEnvironmentsView {
    pub project_root: String,
    /// `false` while the list is still the one derived from the project's
    /// launch candidates and has never been saved.
    pub saved: bool,
    /// The project uses this computer's accounts as they are. Otherwise it
    /// uses only `accounts`.
    pub same: bool,
    /// The accounts the project uses, in this computer's order, also ones
    /// that cannot be used now.
    pub accounts: Vec<String>,
    /// What is added to this computer later is used here too.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub takes_later: bool,
    /// Where its tasks run, or nothing while its accounts differ in that.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runs_on: Option<gwt_agent::LaunchRuntimeTarget>,
    pub entries: Vec<ProjectExecutionEnvironmentView>,
    /// The services of the project's Docker setup, or none without one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub docker_services: Vec<String>,
}

/// Issue #7732 (SPEC #7007 item 194): this machine's Project Manager
/// execution environments, in priority order.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct PmExecutionEnvironmentsView {
    /// `false` while the list is still the one made from the registered
    /// accounts and has never been saved.
    pub saved: bool,
    pub entries: Vec<ProjectExecutionEnvironmentView>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ExecutionEnvironmentsView {
    pub accounts: Vec<ExecutionAccountView>,
    /// Every account's id in the order of use, the saved model servers among
    /// them.
    pub account_order: Vec<String>,
    /// The tools whose accounts the Project Manager uses, which the order is
    /// for.
    pub pm_tools: Vec<String>,
    /// The ones among them that are turned off on this computer.
    pub accounts_off: std::collections::BTreeSet<String>,
    /// The sign-ins gwt found on a key instead of a plan (tools-and-accounts
    /// FR-008), with the end of the key or nothing. One the user did not turn
    /// on yet is also among `accounts_off`.
    pub accounts_found_on_a_key: std::collections::BTreeMap<String, String>,
    /// The ones that new work uses and running work does not move to.
    pub accounts_only_new_work_takes: std::collections::BTreeSet<String>,
    /// The sign-ins that gwt only found (tools-and-accounts FR-051), which
    /// wait for that yes too.
    pub accounts_found: std::collections::BTreeSet<String>,
    pub model_servers: Vec<ModelServerView>,
    pub pool_providers: Vec<PoolAccountProviderView>,
    /// The companies whose keys can be added beside the makers of the tools.
    pub other_companies: Vec<OtherCompanyView>,
    pub active_sessions: Vec<PoolAccountSessionView>,
    pub environments: Vec<ExecutionEnvironmentView>,
    pub pm: PmExecutionEnvironmentsView,
    pub agent_priorities:
        std::collections::BTreeMap<String, crate::execution_environments::AgentEnvironmentPriority>,
    /// Whether this machine has the shells `windows_shell` names.
    pub windows_shell_supported: bool,
    /// Tools that run without gwt's hooks: nothing gwt forbids is stopped
    /// there.
    pub tools_without_hooks: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectExecutionEnvironmentsView>,
    /// Projects that use what is added to this computer from now on.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub project_accounts: Vec<ProjectAccountsView>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BackendEvent {
    WorkspaceStateNotice {
        notice: Option<WorkspaceStateNoticeView>,
    },
    CloseProjectPreview {
        token: CloseProjectToken,
        title: String,
        running_agents: Vec<RunningAgentSummary>,
        choice_required: bool,
        policy_revision: u64,
        view_set_revision: u64,
        view_count: usize,
        project_wide: bool,
    },
    CloseProjectError {
        project_key: String,
        message: String,
        code: String,
        operation_id: Option<String>,
        retry_same_intent: bool,
    },
    ProjectViewChallenge {
        project_key: String,
        generation: u64,
        nonce: String,
    },
    ProjectViewClosed {
        project_key: String,
    },
    ProjectExecutionStatus {
        status: ProjectExecutionStatusView,
    },
    ProjectClosed {
        project_key: String,
    },
    ProjectOwnerHealth {
        health: ProjectOwnerHealthView,
    },
    ProjectAgentAggregate {
        aggregate: ProjectAgentAggregate,
    },
    ProjectNotification {
        notification: crate::project_notifications::NotificationIntent,
        /// Show it without a sound (notification-toast-center FR-031).
        silent: bool,
    },
    NativeNotificationPermission {
        state: crate::native_notification_permission::NativePermissionState,
    },
    /// The saved settings, with the reason when an update was not saved.
    NotificationSettings {
        settings: gwt_config::NotificationsConfig,
        error: Option<String>,
    },
    OrphanDaemonResult {
        message: String,
    },
    /// Why the project did not start, for the person who pressed Start.
    ProjectStartRefused {
        message: String,
        /// An account has to be added first.
        needs_account: bool,
    },
    HubState {
        hub: HubStateView,
    },
    /// The open projects and their tasks for the navigation of every page:
    /// everything once, then only what changed (project-per-browser-tab FR-044).
    SideList {
        /// This is the whole list and replaces what the page has.
        full: bool,
        projects: Vec<SideProjectView>,
        tasks: Vec<SideTaskView>,
        /// Ids of the tasks that are no longer listed.
        removed: Vec<String>,
        /// The PM of the whole computer; unset while there is none.
        pm: Option<SidePmState>,
    },
    /// How the tasks of this project stand, decided in one place
    /// (work-item-model-unification FR-018): everything once, then only what
    /// changed. A task that is not here is closed or nobody has queued it.
    TaskStandings {
        revision: u64,
        full: bool,
        tasks: std::collections::BTreeMap<u64, crate::task_state::TaskStanding<'static>>,
        /// The tasks that are no longer listed.
        removed: Vec<u64>,
    },
    /// Whether the mark of a project was saved. The mark itself comes with the
    /// list above, to every page.
    ProjectMark {
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    ProjectBaseBranch {
        /// The branch work starts from now; unset while nothing says so.
        #[serde(skip_serializing_if = "Option::is_none")]
        branch: Option<String>,
        /// What gwt takes without a choice.
        #[serde(skip_serializing_if = "Option::is_none")]
        automatic: Option<String>,
        branches: Vec<String>,
        /// While tasks run the branch stays: agents deliver to it. Unset while
        /// gwt cannot tell.
        #[serde(skip_serializing_if = "Option::is_none")]
        tasks_running: Option<bool>,
        /// Why a change was refused; the rest is what holds.
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    ProjectPictures {
        pictures: Vec<crate::project_pictures::RepositoryPicture>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// The notices of the open projects and of this machine, for every page:
    /// everything once, then only what changed (notification-toast-center
    /// FR-034). The newest `latest_at` comes first.
    NoticeList {
        /// This is the whole list and replaces what the page has.
        full: bool,
        notices: Vec<crate::notices::Notice>,
        /// Ids of the rows that are no longer listed.
        removed: Vec<String>,
        /// How many rows were dropped to make room.
        dropped: u64,
    },
    /// Issue #4538 AC-1: a `/p/<hash>` client whose hash resolves to neither
    /// an open Project nor a Recent entry. Carries the hash only, never a path.
    /// A project gwt knows but could not open also carries its `folder`, and
    /// one that now has another address says so in `moved_to`.
    ProjectNotFound {
        project_key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        folder: Option<ProjectFolderView>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        moved_to: Option<String>,
    },
    /// SPEC-2359 US-66 (T-527): canonical Rust name is Work-based; the wire
    /// `kind` stays `workspace_state` as the legacy adapter spelling so no
    /// frontend/client breaks.
    #[serde(rename = "workspace_state")]
    WorkspaceState {
        workspace: AppStateView,
    },
    LocalAgentActivity {
        activity: LocalAgentActivityView,
    },
    ActiveWorkProjection {
        projection: Box<ActiveWorkProjectionView>,
    },
    /// Issue #3783: bounded lifecycle/watcher update. The browser replaces
    /// live membership and scalar fields while preserving its existing Work,
    /// journal, and per-agent Session history for the same projection id.
    ActiveWorkProjectionPatch {
        projection: Box<ActiveWorkProjectionView>,
    },
    WindowList {
        windows: Vec<PersistedWindowState>,
    },
    FleetPaneList {
        project_root: String,
        panes: Vec<FleetPaneView>,
    },
    /// Project-scoped persistent membership and assignment history.
    AgentRoster {
        roster: AgentRosterView,
        #[serde(skip_serializing_if = "Option::is_none")]
        request_id: Option<String>,
    },
    AgentRosterError {
        project_key: String,
        message: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        request_id: Option<String>,
    },
    AgentSchedule {
        schedule: crate::scheduler::AgentScheduleSnapshot,
    },
    AgentScheduleError {
        project_key: String,
        message: String,
    },
    AgentSwitch {
        snapshot: crate::scheduler::AgentSwitchSnapshot,
    },
    AgentSwitchError {
        project_key: String,
        message: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        operation_id: Option<String>,
    },
    /// Provider usage snapshot: account-level windows + per-session usage +
    /// daily/weekly consumption (SPEC-2970 FR-010). Reuses the gwt-core domain
    /// types directly.
    ProviderUsage {
        accounts: Vec<gwt_core::usage::ProviderUsage>,
        sessions: Vec<gwt_core::usage::SessionUsage>,
        consumption: Vec<gwt_core::usage::ProviderConsumption>,
        /// SPEC #7347: every provider to list, in display order.
        #[serde(default)]
        providers: Vec<gwt_core::usage::UsageSourceDescriptor>,
    },
    LandedMetric {
        project_key: String,
        request_id: String,
        count: Option<usize>,
        valid_for_ms: u64,
    },
    RuntimeHealth {
        snapshot: RuntimeHealthSnapshotView,
    },
    TerminalOutput {
        id: String,
        data_base64: String,
    },
    /// Read-only last three screen rows, independent of terminal sizing.
    TerminalPreview {
        id: String,
        text: String,
    },
    TerminalSnapshot {
        id: String,
        data_base64: String,
    },
    /// The columns and rows a phone gave this terminal, or `None` once it is
    /// used on this computer again (mobile-remote-access FR-030).
    TerminalPhoneGrid {
        id: String,
        grid: Option<(u16, u16)>,
    },
    PmConversation {
        id: String,
        session_id: Option<String>,
        snapshot: crate::pm_conversation::PmConversationSnapshot,
    },
    /// Issue #7639: client-scoped reply to [`FrontendEvent::LoadHomeConversation`].
    HomeConversation {
        request_id: u64,
        /// Omitted when the worker never started, null when no PM is designated.
        #[serde(skip_serializing_if = "Option::is_none")]
        pm: Option<Option<HomePmView>>,
        projects: Vec<HomeProjectConversationView>,
        /// The chat with the overall PM. Omitted while it is off (#8152).
        #[serde(skip_serializing_if = "Option::is_none")]
        all: Option<Box<crate::overall_pm::home::HomeOverallView>>,
    },
    /// What became of [`FrontendEvent::HomeMessageMove`] or
    /// [`FrontendEvent::HomeMessageCancel`].
    HomeMessageResult {
        request_id: u64,
        message_id: String,
        ok: bool,
        error: Option<String>,
    },
    /// Reply to [`FrontendEvent::LoadToday`].
    Today {
        request_id: u64,
        /// Tasks whose work landed.
        finished: TodayCount,
        /// Pull requests merged into the branch the project works on.
        landed: TodayCount,
    },
    /// Issue #7654: client-scoped reply to [`FrontendEvent::LoadDecisionCounts`].
    DecisionCounts {
        request_id: u64,
        projects: Vec<DecisionCountView>,
    },
    /// Reply to [`FrontendEvent::LoadPmOverview`].
    PmOverview {
        request_id: u64,
        overall_on: bool,
        /// Omitted while the overall PM is off or has no place to run yet.
        #[serde(skip_serializing_if = "Option::is_none")]
        overall: Option<PmRow>,
        projects: Vec<PmRow>,
    },
    /// Reply to [`FrontendEvent::PmReview`]. A check that was started answers
    /// twice: when it starts and when it ends.
    PmReview {
        request_id: u64,
        enabled: bool,
        projects: Vec<crate::pm_review::ReviewRow>,
        #[serde(skip_serializing_if = "Option::is_none")]
        shown: Option<Box<crate::pm_review::ShownReview>>,
        /// Why what was asked for did not happen.
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Reply to [`FrontendEvent::StartOverallPm`].
    OverallPmStart {
        request_id: u64,
        /// Why it was not started.
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Reply to [`FrontendEvent::StandingInstructions`].
    StandingInstructions {
        request_id: u64,
        lists: Vec<crate::standing_instructions::StandingList>,
        /// Why the change was not made.
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// PM status, request themes and decisions. The report ledger never expires
    /// and no surface lists it, so it is not sent (SPEC #5016 AC-016).
    PmReports {
        id: String,
        session_id: Option<String>,
        request_id: u64,
        version: Option<PmReportsVersion>,
        snapshot: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        current: Option<Box<crate::pm_current::PmCurrentSnapshot>>,
        error: Option<String>,
        /// Current-card failure only; `decisions` remain authoritative.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        current_error: Option<String>,
        /// The gwtd decision queue (Issue #7742). `None` means it could not
        /// be read; the client keeps the queue it last applied.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        decisions: Option<gwt_core::decision_queue::QueueSnapshot>,
    },
    /// Client-scoped reply to `AnswerDecision` / `DeferDecision`, carrying the
    /// queue as it stands after the operation. `id` is the window the request
    /// named; for the Home requests it is the project key.
    DecisionResult {
        id: String,
        request_id: u64,
        decision_id: String,
        action: String,
        ok: bool,
        error: Option<String>,
        /// What to ask the person once more, on a phone alone. Nothing was
        /// recorded; the same answer with `sure` is.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sure: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        decisions: Option<gwt_core::decision_queue::QueueSnapshot>,
    },
    PmRequestTask {
        id: String,
        request_id: u64,
        result: PmRequestTaskResult,
    },
    /// Origin-client completion receipt for one authenticated pane snapshot
    /// sync (Issue #3755). Snapshot frames precede this event; these disjoint
    /// sets explain every authorized pane that produced no frame.
    PaneSyncComplete {
        empty_window_ids: Vec<String>,
        busy_window_ids: Vec<String>,
        unavailable_window_ids: Vec<String>,
        failed_window_ids: Vec<String>,
    },
    TerminalStatus {
        id: String,
        status: WindowProcessStatus,
        detail: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error_code: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        retryable: Option<bool>,
    },
    /// Origin-connection-only result for an authenticated self-naming request.
    PaneNameResult {
        request_id: String,
        ok: bool,
        agent_name: Option<String>,
        error: Option<String>,
    },
    /// Client-scoped reply to [`FrontendEvent::PaneSendInput`]
    /// (SPEC-3050 FR-005: failures must be explicit, never silent).
    PaneSendResult {
        ok: bool,
        window_id: Option<String>,
        error: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        request_id: Option<u64>,
        /// The recorded message, when it went to the overall PM.
        #[serde(skip_serializing_if = "Option::is_none")]
        message_id: Option<String>,
    },
    /// A refused window operation carries no child/PTY lifecycle evidence.
    WindowCommandError {
        id: String,
        operation: String,
        message: String,
    },
    /// Origin-connection-only terminal result for one privileged PM message.
    /// `queued` is reserved for a future durable payload queue; this slice
    /// emits `delivered` after exact acknowledgement, `unverified` when the
    /// prompt reached the pane but no acknowledgement arrived inside the
    /// operation's budget, and `failed` when the input never committed.
    /// `unverified` is deliberately not folded into `failed` (Issue #3608):
    /// the two demand opposite responses from the caller.
    PmMessageSendResult {
        operation_id: String,
        status: String,
        window_id: Option<String>,
        reason: Option<String>,
    },
    /// Origin-client-only acknowledgement for one authenticated Monitor scan
    /// request. `accepted` means one new project worker was enqueued; it does
    /// not claim that a candidate was found or launched.
    #[serde(rename = "issue_monitor_scan_request_result")]
    SchedulerScanRequestResult {
        accepted: bool,
        reason: Option<String>,
    },
    /// Direct, origin-connection-only acceptance for an authenticated
    /// self-close. The internal close ticket never crosses the wire.
    PaneCloseAccepted {
        request_id: String,
        window_id: String,
    },
    /// Client-scoped reply to a peer-pane `close_window` request on the agent
    /// pane route (Issue #3629 AC-10/AC-12): every close outcome — success,
    /// refusal, or a window record that could not be removed — answers
    /// explicitly instead of silently producing no events.
    PaneCloseResult {
        ok: bool,
        window_id: String,
        reason: Option<String>,
    },
    /// Only the stopped placeholder was removed. This is not process-tree
    /// exit evidence for its historical runtime (Issue #4168 AC-7).
    PaneHuskRemoved {
        window_id: String,
    },
    /// Correlated acceptance/refusal of the exact fleet target. `ok` confirms
    /// window removal and finalizer ownership, not completion of detached cleanup.
    FleetPaneCloseResult {
        request_id: String,
        ok: bool,
        window_id: String,
        reason: Option<String>,
    },
    WorkCloseResult {
        work_id: String,
        close_kind: String,
        ok: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        changed: Option<bool>,
        retryable: bool,
        error: Option<String>,
    },
    /// SPEC-3431 FR-026: everything the PM settings panel renders, for the
    /// active project tab.
    ///
    /// `configured_*` is what the NEXT PM start will use; `running_*` is what
    /// the live conversation actually is. They are separate fields on purpose —
    /// the panel's "restart to apply" affordance exists precisely because a
    /// profile change cannot migrate a running conversation.
    PmLaunchProfileResult {
        project_key: String,
        member_id: Option<String>,
        request_id: Option<String>,
        success: bool,
        field: Option<String>,
        message: Option<String>,
        retryable: bool,
        profile_revision: Option<String>,
        profile: Option<crate::pm_registry::PmLaunchProfile>,
    },
    PmRestartRejected {
        project_key: String,
        message: String,
    },
    PmRepair {
        project_key: String,
        #[serde(flatten)]
        state: crate::agent_registry::PmRepairState,
        error: Option<String>,
        saved: bool,
    },
    PmStatus {
        project_key: String,
        configured_member_id: Option<String>,
        configured_member_name: Option<String>,
        running_member_id: Option<String>,
        running_session_id: Option<String>,
        roster_revision_decimal: Option<String>,
        profile_revision: Option<String>,
        /// Whether the active tab is a Git project with PM settings.
        /// `false` clears shared Settings mounts after switching to a
        /// non-project surface or closing the final project tab.
        available: bool,
        auto_start: bool,
        paused: bool,
        /// SPEC-3431 FR-132: effective resident-loop interval after applying
        /// the backend minimum to legacy or manually edited preferences.
        loop_interval_secs: u64,
        /// Lossless decimal mirror for JavaScript clients. JSON numbers above
        /// 2^53 are rounded by `JSON.parse`; the numeric field remains for
        /// backwards compatibility while this field preserves every u64.
        loop_interval_secs_decimal: String,
        configured_agent_id: String,
        configured_model: Option<String>,
        configured_reasoning: Option<String>,
        #[serde(default)]
        configured_codex_speed: Option<gwt_agent::CodexSpeed>,
        #[serde(default)]
        configured_fast_mode: Option<bool>,
        running_agent_id: Option<String>,
        running_model: Option<String>,
        running_reasoning: Option<String>,
        is_running: bool,
        /// A current PM preparation or pane launch, never just a saved registration.
        is_starting: bool,
        agent_options: Vec<PmAgentOption>,
        /// #4486 AC-7: why the PM is not running, when the reason is one a
        /// Restart cannot clear. `None` means Restart is worth offering —
        /// either the PM is fine, or the last refusal was transient.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start_block: Option<Box<crate::pm_registry::PmStartBlock>>,
    },
    #[serde(rename = "issue_monitor_status")]
    SchedulerStatus {
        /// Boxed: the view is by far the largest payload in this enum
        /// (clippy `large_enum_variant`), and every broadcast clones it.
        status: Box<SchedulerStatusView>,
    },
    /// Client-scoped Settings snapshot, in saved launch candidate order.
    #[serde(rename = "issue_monitor_profiles")]
    SchedulerProfiles {
        project_root: String,
        profiles: Vec<crate::SchedulerLaunchProfile>,
        choices: crate::launch_wizard::SchedulerProfileChoices,
        #[serde(skip_serializing_if = "Option::is_none")]
        request_id: Option<u64>,
    },
    /// Issue #7643: client-scoped reply to [`FrontendEvent::LoadThemes`] and
    /// to a [`FrontendEvent::DeleteTheme`] or
    /// [`FrontendEvent::ChangeTheme`] that went through.
    Themes {
        request_id: u64,
        view: Box<crate::themes::ThemesView>,
    },
    /// Issue #7643: a theme request was refused. `message` says why and what
    /// to do instead.
    ThemeError {
        request_id: u64,
        message: String,
    },
    /// Client-scoped reply to [`FrontendEvent::AddTask`]: the task, or why
    /// none was added.
    TaskAdded {
        request_id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        task: Option<Box<crate::task_registration::AddedTask>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Client-scoped reply to [`FrontendEvent::LoadFinishedWork`]. `error` says
    /// why nothing could be read.
    FinishedWork {
        request_id: u64,
        #[serde(flatten)]
        work: Box<crate::work_results::FinishedWork>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Client-scoped replies to [`FrontendEvent::Repository`].
    Repository {
        request_id: u64,
        #[serde(flatten)]
        reply: Box<crate::repository_screen::RepositoryReply>,
    },
    /// Client-scoped reply to [`FrontendEvent::LoadContainers`] and
    /// [`FrontendEvent::ChangeContainer`].
    Containers {
        request_id: u64,
        #[serde(flatten)]
        reply: Box<crate::containers::ContainersReply>,
    },
    /// SPEC specs-screen: client-scoped replies to [`FrontendEvent::LoadSpecs`].
    /// The list, one spec in full, the rules of one Issue, or why it could not
    /// be read.
    Specs {
        request_id: u64,
        view: Box<crate::project_specs::SpecsView>,
    },
    SpecDetail {
        request_id: u64,
        view: Box<crate::project_specs::SpecDetailView>,
    },
    TaskSpecs {
        request_id: u64,
        specs: Vec<crate::project_specs::ClaimedSpec>,
    },
    SpecsError {
        request_id: u64,
        message: String,
        /// The spec that was asked for is not in the commit that was read.
        missing: bool,
    },
    /// The one answer to a [`FrontendEvent::ProjectMemory`]. `forgotten` is
    /// what the change took out, so that the person can put it back.
    ProjectMemory {
        request_id: u64,
        view: Option<gwt_core::project_memory::MemoryView>,
        forgotten: Option<gwt_core::project_memory::ForgottenMemory>,
        change_error: Option<String>,
        error: Option<String>,
    },
    /// Issue #7731: the first-run setup as its screen shows it.
    FirstRunSetup {
        view: Box<crate::first_run_setup::FirstRunSetupView>,
    },
    /// The answer to [`FrontendEvent::InspectProject`]: the inspection, or
    /// why there is none.
    ProjectInspected {
        request_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        inspection: Option<Box<crate::project_inspection::ProjectInspection>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        /// Where a repository from GitHub would be put: where this computer
        /// puts new projects. The person can change it.
        #[serde(skip_serializing_if = "Option::is_none")]
        clone_parent: Option<String>,
        /// Something with the repository's name is already in `clone_parent`.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        clone_exists: bool,
        /// The project already has its own choice of execution environments.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        environments_chosen: bool,
        /// Whether its tasks go on by themselves, for a project that gwt has a
        /// record of from before.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        runs: Option<bool>,
        /// Whether to ask if the person trusts the files of this project.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        asks_trust: bool,
    },
    /// What the first setup found on this machine. `can_continue` is whether
    /// GitHub, Git and at least one agent tool are ready.
    SetupChecks {
        checks: Vec<crate::setup_checks::SetupCheck>,
        can_continue: bool,
    },
    /// gwt's GitHub App after a request. `open` is the page the browser
    /// opens next: a path of gwt itself or a GitHub address.
    GithubApps {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project_key: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        view: Option<Box<crate::github_apps::GithubAppsView>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        open: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// A first-run setup request was refused. `message` says why and what to
    /// do instead.
    FirstRunSetupError {
        message: String,
    },
    /// Issue #7741: the execution environments as the screens show them.
    ExecutionEnvironments {
        view: Box<ExecutionEnvironmentsView>,
    },
    PoolAccountLoginStarted {
        login_id: String,
        account_id: String,
        /// What it said so far, for a page that comes back to it.
        #[serde(skip_serializing_if = "Option::is_none")]
        said_base64: Option<String>,
    },
    PoolAccountLoginOutput {
        login_id: String,
        data_base64: String,
    },
    PoolAccountLoginFinished {
        login_id: String,
        /// The account of the list that this sign-in belongs to. The new one
        /// was not kept.
        #[serde(skip_serializing_if = "Option::is_none")]
        already_added: Option<String>,
    },
    /// What a look at a local model's server found, or why there is nothing.
    ModelServerLook {
        address: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        company: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        look: Option<ModelServerLookView>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// An execution environment request was refused. `message` says why and
    /// what to do instead.
    ExecutionEnvironmentError {
        message: String,
        /// The project whose settings sent the request, when one did.
        #[serde(skip_serializing_if = "Option::is_none")]
        project_root: Option<String>,
    },
    /// Client-scoped failure for the exact Settings candidate save.
    #[serde(rename = "issue_monitor_profiles_write_failed")]
    SchedulerProfilesWriteFailed {
        project_root: String,
        request_id: u64,
        message: String,
    },
    RepositoryLabels {
        project_root: String,
        labels: Vec<crate::issue_cache::RepositoryLabel>,
        loaded: bool,
        error: Option<String>,
    },
    #[serde(rename = "issue_monitor_inbox")]
    SchedulerInbox {
        items: Vec<SchedulerInboxItem>,
    },
    /// Origin-client-only result after queue control commit or refusal.
    #[serde(rename = "issue_monitor_queue_result")]
    SchedulerQueueResult {
        operation: String,
        issue_numbers: Vec<u64>,
        error: Option<String>,
        /// Issues that stayed out of the queue, because another machine has
        /// them. The same push with `force` takes them.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        held: Vec<crate::scheduler::queue_places::QueuedElsewhere>,
    },
    #[serde(rename = "issue_monitor_launch_failed")]
    SchedulerLaunchFailed {
        issue_number: u64,
        message: String,
    },
    /// Serialized with the `notice_category`, so no producer can omit it.
    #[serde(serialize_with = "serialize_scheduler_toast")]
    #[serde(rename = "issue_monitor_toast")]
    SchedulerToast {
        notification_transition_id: Option<String>,
        notification_transition: Option<MonitorNotificationTransition>,
        level: String,
        message: String,
        issue_number: Option<u64>,
        /// Issue #3922: true only for host-wide notices that reach every page;
        /// project pages label every other toast with their own project name.
        host_notice: bool,
    },
    AttachmentProgress {
        id: String,
        operation_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_target: Option<AttachmentExpectedTarget>,
        phase: AttachmentProgressPhase,
        file_index: Option<usize>,
        file_count: usize,
        filename: Option<String>,
        bytes_done: Option<u64>,
        bytes_total: Option<u64>,
        message: Option<String>,
    },
    WindowState {
        window_id: String,
        state: WindowProcessStatus,
        /// Why, as [`Self::TerminalStatus`] says it right after this. A page
        /// that knew the state before the reason would show, for a moment, an
        /// agent at its usage limit as one that waits for the person.
        #[serde(skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    BranchEntries {
        id: String,
        phase: BranchEntriesPhase,
        entries: Vec<BranchListEntry>,
        // SPEC-2009 FR-067: monotonic load id so the frontend can drop a stale
        // (older) in-flight load delivered out of order after an evict/reconnect.
        // `#[serde(default)]` keeps older payloads (load_id absent) deserializing.
        #[serde(default)]
        load_id: u64,
    },
    /// SPEC-2359 US-83: eligible existing remote branches for the Workspace
    /// "Open a branch…" picker. `id` echoes the requesting Workspace window id;
    /// `branches` are remote ref names (e.g. `origin/feature-foo`).
    RemoteStartWorkBranches {
        id: String,
        branches: Vec<String>,
    },
    BoardEntries {
        id: String,
        #[serde(serialize_with = "serialize_board_entries")]
        entries: Vec<BoardEntry>,
        #[serde(default)]
        has_more_before: bool,
    },
    /// Follows [`Self::BoardEntries`] when the Board has open questions or
    /// disagreements, or is shared on GitHub Discussions.
    BoardDiscussionState {
        id: String,
        #[serde(flatten)]
        state: crate::board_discussion_view::BoardDiscussionState,
    },
    BoardHistoryPage {
        id: String,
        #[serde(serialize_with = "serialize_board_entries")]
        entries: Vec<BoardEntry>,
        has_more_before: bool,
    },
    ProfileSnapshot {
        id: String,
        snapshot: ProfileSnapshotView,
    },
    ProjectEnvironmentSet {
        project_root: String,
        names: Vec<String>,
        assigned: Option<String>,
        error: Option<String>,
    },
    LogEntries {
        id: String,
        entries: Vec<LogEvent>,
    },
    LogEntryAppended {
        entry: LogEvent,
    },
    /// What the agents of this project wrote to each other, shown among its
    /// log records (logs-window FR-025). `error` says that the
    /// messages could not be read; the ones already shown stay.
    LogMessages {
        id: String,
        /// The project they were read from, when it is not the page's own.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project_key: Option<String>,
        messages: Vec<LogMessageView>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Client-scoped reply to [`FrontendEvent::LoadCommandOutput`]: the lines
    /// after `after`, oldest first. An `after` of 0 replaces what the page has.
    CommandOutput {
        id: String,
        after: u64,
        /// What to ask for next.
        last: u64,
        lines: Vec<CommandOutputLine>,
        /// The kinds of which lines after `after` are gone.
        cut: Vec<gwt_core::process_console::ProcessKind>,
    },
    /// Client-scoped reply to [`FrontendEvent::ExportLogs`]: what the file
    /// holds, for the page to show and to save, or why there is none.
    LogsExport {
        id: String,
        request_id: u64,
        file_name: String,
        text: String,
        records: usize,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Issue #5016 AC-14: this client's queue dropped one or more
    /// `log_entry_appended` under pressure. The live Logs slice now has a hole,
    /// so the receiver re-reads it. Produced only by the client queue.
    LogStreamGap {},
    KnowledgeRevision {
        id: String,
        knowledge_kind: KnowledgeKind,
        revision: Option<String>,
    },
    KnowledgeEntries {
        id: String,
        knowledge_kind: KnowledgeKind,
        request_id: Option<u64>,
        /// Content revision of the enriched list, independent of selection.
        #[serde(default)]
        revision: String,
        entries: Vec<KnowledgeListItem>,
        selected_number: Option<u64>,
        empty_message: Option<String>,
        refresh_enabled: bool,
        #[serde(default)]
        cache_revision: Option<String>,
    },
    KnowledgeSearchResults {
        id: String,
        knowledge_kind: KnowledgeKind,
        query: String,
        request_id: u64,
        entries: Vec<KnowledgeListItem>,
        selected_number: Option<u64>,
        empty_message: Option<String>,
        refresh_enabled: bool,
    },
    ProjectIndexSearchResults {
        id: String,
        query: String,
        request_id: u64,
        results: Vec<IndexSearchResult>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        suggestions: Vec<IndexSearchResult>,
        /// Requested scopes this search could not read, so an empty result is
        /// told apart from a missing index (search-window FR-007).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        unavailable_scopes: Vec<String>,
    },
    ProjectIndexSearchError {
        id: String,
        query: String,
        request_id: u64,
        message: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        unavailable_scopes: Vec<String>,
    },
    /// SPEC-2359 US-80: result of a Start Work duplicate-work advisory query.
    /// An empty `results` vector means "no strong match" — the advisory panel
    /// stays quiet. This is advisory only and never blocks the launch.
    WorkAdvisoryResult {
        id: String,
        query: String,
        request_id: u64,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        results: Vec<IndexSearchResult>,
    },
    KnowledgeDetail {
        id: String,
        knowledge_kind: KnowledgeKind,
        request_id: Option<u64>,
        detail: KnowledgeDetailView,
    },
    BranchCleanupResult {
        id: String,
        /// Issue #4433: identifies the cleanup run this result belongs to so a
        /// reconnected client can drop a result from a superseded run.
        operation_id: String,
        results: Vec<BranchCleanupResultEntry>,
    },
    BranchCleanupProgress {
        id: String,
        /// Issue #4433: see [`BackendEvent::BranchCleanupResult::operation_id`].
        operation_id: String,
        branch: String,
        execution_branch: Option<String>,
        index: usize,
        total: usize,
        phase: BranchCleanupProgressPhase,
        message: String,
    },
    BranchError {
        id: String,
        message: String,
    },
    BoardError {
        id: String,
        message: String,
    },
    ProfileError {
        id: String,
        message: String,
    },
    LogError {
        id: String,
        message: String,
    },
    KnowledgeError {
        id: String,
        knowledge_kind: KnowledgeKind,
        request_id: Option<u64>,
        query: Option<String>,
        message: String,
    },
    ProjectOpenError {
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<String>,
    },
    ProjectOpened {
        project_key: String,
        title: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<String>,
    },
    PickerStarted {
        request_id: u64,
        purpose: String,
    },
    PickerSelected {
        request_id: u64,
        purpose: String,
        path: String,
    },
    PickerCancelled {
        request_id: u64,
        purpose: String,
    },
    PickerError {
        request_id: u64,
        purpose: String,
        message: String,
    },
    PickerBusy {
        purpose: String,
        message: String,
    },
    CloneProjectParentSelected {
        path: String,
    },
    /// The answer to [`FrontendEvent::FindProjectFolders`].
    ProjectFolders {
        folders: Vec<FoundFolderView>,
    },
    /// How far reading a project has come, out of the steps of
    /// [`crate::project_inspection::InspectionStep`].
    ProjectInspectionStep {
        request_id: String,
        step: crate::project_inspection::InspectionStep,
    },
    GithubRepositorySearchResults {
        query: String,
        repositories: Vec<GitHubRepositorySearchResultView>,
    },
    GithubRepositorySearchError {
        query: String,
        message: String,
    },
    CloneProjectProgress {
        message: String,
    },
    CloneProjectDone {
        project_key: String,
        workspace_home: String,
    },
    CloneProjectError {
        message: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        existing_project_key: Option<String>,
    },
    LaunchWizardOpenError {
        title: String,
        message: String,
    },
    LaunchWizardState {
        wizard: Option<Box<LaunchWizardView>>,
    },
    /// SPEC-2359 US-42: response to [`FrontendEvent::ListResumableAgents`].
    /// `agents` is empty when the active Workspace has no resumable
    /// agents (no `is_assigned()` entry with a recoverable session id),
    /// so the picker modal can render an explicit "Nothing to resume"
    /// notice instead of silently leaving the user without feedback.
    WorkspaceResumableAgents {
        #[serde(default, skip_serializing_if = "String::is_empty")]
        operation_id: String,
        agents: Vec<crate::launch_wizard::ResumableAgentView>,
        #[serde(skip_serializing_if = "Option::is_none")]
        workspace_id: Option<String>,
    },
    /// SPEC-2359 US-42: spawn failure for [`FrontendEvent::ResumeWorkspaceAgent`].
    /// Client-scoped reply so the picker modal can keep itself open and
    /// re-enable the selected entry with the user-facing reason.
    WorkspaceResumeAgentError {
        #[serde(default, skip_serializing_if = "String::is_empty")]
        operation_id: String,
        session_id: String,
        message: String,
    },
    /// SPEC-2359 W-17 (FR-398): client-scoped ack that a Resume request was
    /// accepted — a window spawn is underway or an existing live window was
    /// focused. Lets the frontend settle its pending Resume UI
    /// deterministically instead of guessing from broadcasts.
    WorkspaceResumeAgentStarted {
        #[serde(default, skip_serializing_if = "String::is_empty")]
        operation_id: String,
        session_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        branch: Option<String>,
    },
    /// Client-scoped reply to [`FrontendEvent::LoadSessionHistory`].
    SessionHistory {
        request_id: u64,
        session_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        history: Option<Box<crate::session_history::SessionHistoryView>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Client-scoped reply to [`FrontendEvent::LoadSessionWork`].
    SessionWork {
        request_id: u64,
        session_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        work: Option<crate::pm_conversation::SessionWorkPage>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Client-scoped reply to [`FrontendEvent::LoadTaskTokens`].
    TaskTokens {
        request_id: u64,
        issue_number: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        tokens: Option<Box<crate::task_tokens::TaskTokens>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Client-scoped reply to [`FrontendEvent::LoadTaskNotes`]: the threads
    /// that name the task, oldest first, and the question it waits with.
    TaskNotes {
        request_id: u64,
        issue_number: u64,
        #[serde(serialize_with = "serialize_board_entries")]
        entries: Vec<BoardEntry>,
        /// What waits for the user's answer about this task.
        #[serde(skip_serializing_if = "Option::is_none")]
        question: Option<Box<gwt_core::decision_queue::DecisionItem>>,
        /// What was asked about this task before and how it was answered.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        answers: Vec<TaskAnswer>,
        /// The ones of `entries` that opened a disagreement nobody has ended.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        disagreements: Vec<TaskDisagreement>,
        /// The ones of `entries` that state a conclusion.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        conclusions: Vec<TaskConclusion>,
        /// Agents of the project that answer a discussion before they go on.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        paused: Vec<PausedAgent>,
        /// The ones of `entries` that are not on GitHub, while the Board is
        /// shared there.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        unsent: Vec<crate::board_discussions::WaitingPost>,
        /// What its agents decided without asking. Unset when that could not
        /// be read.
        #[serde(skip_serializing_if = "Option::is_none")]
        own_decisions: Option<Box<crate::own_decisions::OwnDecisions>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Client-scoped reply to [`FrontendEvent::AddFollowUpTask`]. Without
    /// `created` no task was made and `message` says why; with it, `message`
    /// says what of the new task could not be done.
    FollowUpTaskResult {
        request_id: u64,
        issue_number: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        created: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    /// Client-scoped reply to [`FrontendEvent::StopTask`]. Without an error the
    /// stop was taken; `task_stops` of the status says how far it is.
    StopTaskResult {
        request_id: u64,
        issue_number: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// The project's messages changed: a task on the screen reads its own again.
    TaskNotesChanged {},
    /// Client-scoped reply to [`FrontendEvent::ReplyToTaskNote`]. The answer is
    /// on record unless there is an `error`.
    TaskNoteReply {
        request_id: u64,
        issue_number: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Client-scoped reply to [`FrontendEvent::LoadStartByHand`].
    StartByHandChoices {
        request_id: u64,
        #[serde(flatten)]
        choices: crate::start_by_hand::StartByHandChoices,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Client-scoped reply to [`FrontendEvent::LoadStartNote`] and
    /// [`FrontendEvent::SaveStartNote`]: the note as it is kept now.
    StartNote {
        request_id: u64,
        issue_number: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        note: Option<crate::start_note::StartNote>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Client-scoped reply to [`FrontendEvent::LoadMergedChecks`].
    MergedChecks {
        request_id: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        issue_number: Option<u64>,
        tasks: Vec<crate::merged_checks::MergedTaskView>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Client-scoped reply to [`FrontendEvent::StageSessionFiles`].
    SessionFiles {
        request_id: u64,
        session_id: String,
        /// Goes after the words of the message.
        #[serde(skip_serializing_if = "Option::is_none")]
        prompt: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Client-scoped reply to [`FrontendEvent::ContinueSession`]. The text was
    /// taken unless the outcome is `refused`.
    SessionContinueResult {
        operation_id: String,
        session_id: String,
        outcome: crate::session_history::SessionContinueOutcome,
        /// The window the agent comes back in, when it is already known.
        #[serde(skip_serializing_if = "Option::is_none")]
        window_id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    /// Strong, exactly-correlated result for [`FrontendEvent::ContinueWork`].
    /// Success variants are emitted only after their required Host/ledger/Work
    /// readback; scheduling or PTY allocation is never success.
    ContinueWorkOutcome {
        operation_id: String,
        work_id: String,
        outcome: ContinueWorkOutcomeKind,
        #[serde(skip_serializing_if = "Option::is_none")]
        message: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error_code: Option<String>,
        retryable: bool,
    },
    LaunchProgress {
        id: String,
        message: String,
        /// Absent for a note that belongs to no stage. The workspace state
        /// carries the same launch for a screen that opens later.
        #[serde(skip_serializing_if = "Option::is_none")]
        stage: Option<crate::launch_stage::LaunchStage>,
        #[serde(skip_serializing_if = "Option::is_none")]
        stage_started_at_ms: Option<u64>,
    },
    ProjectIndexStatus {
        project_root: String,
        status: Box<crate::ProjectIndexStatusView>,
        /// Set while the search tools of this computer are still to be installed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        missing_tools: Option<gwt_core::runtime::MissingSearchTools>,
    },
    RuntimeHookEvent {
        event: RuntimeHookEvent,
    },
    UpdateState(gwt_core::update::UpdateState),
    /// Shared outcome of an explicit header check. Discovery does not stage an update.
    UpdateCheckResult {
        checking: bool,
        /// False while a download owns the active CTA and candidate.
        offer_update: bool,
        result: Option<gwt_core::update::UpdateState>,
        previous_failure: Option<gwt_core::update::UpdateApplyResult>,
    },
    /// SPEC-2041 Phase 19 (FR-054): download progress for the current update.
    /// Emitted from `Backend` while a download is active; the `#update-modal`
    /// uses these to drive the progress bar and byte counter.
    UpdateProgress {
        /// Bytes already received.
        downloaded: u64,
        /// Expected total bytes (when the server advertises Content-Length).
        total: Option<u64>,
        /// Asset filename (e.g. `gwt-macos-arm64.tar.gz`).
        asset: Option<String>,
        /// Target version (without the `v` prefix).
        version: Option<String>,
    },
    /// SPEC-2041 Phase 19 (FR-056): download completed and the prepared payload
    /// lives on disk. Frontend transitions the modal to the `ready` state.
    UpdateReady {
        version: String,
        /// On-disk path to the prepared payload (extracted binary or installer).
        asset_path: String,
    },
    /// A transfer was admitted or its cancellation was processed.
    UpdateDownloadStatus {
        version: String,
        cancelled: bool,
    },
    /// SPEC-2041 Phase 19 (FR-059): `Later` was confirmed. The downloaded
    /// binary is preserved (in-memory today; persistent across restarts once
    /// the bootstrap path lands in T-133). Frontend morphs the CTA to ready.
    UpdateApplyPendingPersisted {
        version: String,
    },
    /// Issue #3906 AC-7 / AC-12 (#4076 AC-2 / AC-5): the automatic apply of
    /// a staged update moved phase. `Scheduled` carries the cancel grace the
    /// CTA offers to cancel; `Postponed` withdraws it because a blocker
    /// reappeared; `Cancelled` follows [`FrontendEvent::CancelUpdateAutoApply`]
    /// or a lost payload; `Applying` precedes the graceful restart.
    UpdateAutoApply {
        version: String,
        phase: UpdateAutoApplyPhase,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        grace_secs: Option<u64>,
    },
    UpdateApplyError {
        /// Phase 14 free-form message. Still emitted for backward compat.
        #[serde(skip_serializing_if = "Option::is_none")]
        message: Option<String>,
        /// Phase 19 (FR-063): structured failure stage
        /// (e.g. `"Download asset"`, `"Replace binary"`).
        #[serde(skip_serializing_if = "Option::is_none")]
        stage: Option<String>,
        /// Phase 19 (FR-063): human-readable reason.
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        /// Phase 19 (FR-065): path to the per-day update log so the modal can
        /// surface `[Open log]`.
        #[serde(skip_serializing_if = "Option::is_none")]
        log_path: Option<String>,
    },
    /// Response to [`FrontendEvent::ListCustomAgents`].
    CustomAgentList {
        agents: Vec<CustomCodingAgent>,
    },
    /// Response to [`FrontendEvent::ListSupportedAgents`].
    SupportedAgentList {
        agents: Vec<SupportedAgentView>,
        auto_update: bool,
        maintenance_pending: bool,
    },
    /// Response to [`FrontendEvent::ListAgentVersions`]: the newest first.
    AgentVersions {
        agent_id: String,
        versions: Vec<crate::agent_maintenance::AgentVersion>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    SupportedAgentMaintenance {
        agent_id: String,
        pending: bool,
        success: Option<bool>,
        message: String,
        before_version: Option<String>,
        after_version: Option<String>,
    },
    /// Response to [`FrontendEvent::ListCustomAgentPresets`].
    CustomAgentPresetList {
        presets: Vec<PresetDefinition>,
    },
    /// Response to [`FrontendEvent::AddCustomAgentFromPreset`] /
    /// [`FrontendEvent::UpdateCustomAgent`] (save success).
    CustomAgentSaved {
        agent: Box<CustomCodingAgent>,
    },
    /// Response to [`FrontendEvent::DeleteCustomAgent`].
    CustomAgentDeleted {
        agent_id: String,
    },
    /// Response to [`FrontendEvent::TestBackendConnection`] (success).
    BackendConnectionResult {
        models: Vec<String>,
    },
    /// Error reply for any custom-agent mutation or probe request.
    /// `code` is a stable machine-readable tag; `message` is human-readable.
    CustomAgentError {
        code: CustomAgentErrorCode,
        message: String,
    },
    /// Response to [`FrontendEvent::ListAgentBackends`].
    AgentBackendList {
        agent: gwt_agent::BuiltinAgentId,
        backends: Vec<gwt_agent::AgentBackendProfile>,
    },
    /// Response to [`FrontendEvent::AddAgentBackend`] /
    /// [`FrontendEvent::UpdateAgentBackend`] (save success).
    AgentBackendSaved {
        agent: gwt_agent::BuiltinAgentId,
        profile: Box<gwt_agent::AgentBackendProfile>,
    },
    /// Response to [`FrontendEvent::DeleteAgentBackend`].
    AgentBackendDeleted {
        agent: gwt_agent::BuiltinAgentId,
        id: String,
    },
    /// Error reply for any agent-backend mutation or probe request.
    AgentBackendError {
        agent: gwt_agent::BuiltinAgentId,
        code: CustomAgentErrorCode,
        message: String,
    },
    /// SPEC-1934 US-6.1: a project tab was opened on a Normal Git layout.
    /// The frontend should present the migration confirmation modal.
    MigrationDetected {
        tab_id: String,
        project_root: String,
        branch: Option<String>,
        has_dirty: bool,
        /// The folders to unlock first. The migration cannot run before.
        locked_worktrees: Vec<String>,
        has_submodules: bool,
    },
    /// SPEC-1934 FR-029: incremental progress while
    /// `gwt::migration::execute_migration` runs. `phase` is the snake_case key
    /// from `MigrationPhase::as_str()`.
    MigrationProgress {
        tab_id: String,
        phase: String,
        percent: u8,
    },
    /// SPEC-1934 US-6.9: migration completed successfully.
    /// `branch_worktree_path` is where the GUI should reload the project tab.
    MigrationDone {
        tab_id: String,
        branch_worktree_path: String,
    },
    /// SPEC-1934 US-6.6: migration failed; `recovery` is one of
    /// `untouched`, `rolled_back`, or `partial`. The frontend uses this to
    /// decide whether to offer Retry / Restore / Quit.
    MigrationError {
        tab_id: String,
        phase: String,
        message: String,
        recovery: String,
    },
    /// Update-domain preference and current-project drain snapshot.
    UpdateSettings {
        project_root: Option<String>,
        status: crate::update_settings::Status,
    },
    UpdateRestartImpact {
        request_id: String,
        blocking: Vec<crate::update_drain::UpdateBlocker>,
        issue_numbers: Vec<u64>,
        /// How many of the running agents have a seat host, and so go on
        /// while gwt restarts (SPEC core/seat-host FR-024).
        continuing_agents: usize,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Correlated Hook Center result, never a trust or session-upgrade grant.
    HookDoctor {
        project_root: String,
        request_id: u64,
        report: Option<serde_json::Value>,
        error: Option<String>,
    },
    /// The one answer to a [`FrontendEvent::BugReport`].
    BugReport {
        request_id: u64,
        #[serde(flatten)]
        reply: crate::cli::user_report::BugReportReply,
    },
    /// The one answer to a [`FrontendEvent::Team`].
    Team {
        request_id: u64,
        #[serde(flatten)]
        reply: Box<crate::request_task_sharing::panel::Reply>,
    },
    /// The one answer to a [`FrontendEvent::OwnMachines`].
    OwnMachines {
        request_id: u64,
        #[serde(flatten)]
        reply: Box<crate::request_task_sharing::own_machines::Reply>,
    },
    /// The one answer to a [`FrontendEvent::DeveloperMode`].
    DeveloperMode {
        request_id: u64,
        #[serde(flatten)]
        reply: Box<crate::perf::developer::Reply>,
    },
    /// SPEC-1933 US-4: response to [`FrontendEvent::GetSystemSettings`].
    /// Carries the raw global `[ai].language` value from `~/.gwt/config.toml`
    /// (`auto` / `en` / `ja`). The frontend mirrors this value into the
    /// Settings > System > Language select.
    SystemSettings {
        language: String,
        auto_apply_updates: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        codex_trust_managed_hooks: Option<bool>,
        /// SPEC-2959: current Board provider (`local` / `slack` / `teams`).
        #[serde(skip_serializing_if = "Option::is_none")]
        board_provider: Option<String>,
        /// SPEC #1921 Phase 86 (#3813): authoritative agent resource policy.
        #[serde(skip_serializing_if = "Option::is_none")]
        agent_resource: Option<AgentResourceSettings>,
    },
    /// Reply to [`FrontendEvent::LookAtProjectsFolder`], for `folder` as asked.
    ProjectsFolderLook {
        folder: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        note: Option<String>,
        /// Why it cannot be used.
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// The account whose Claude Code notice waits for the person's answer, or
    /// none any more (agent-management FR-261).
    BypassNotice {
        question: Option<crate::bypass_notice::BypassQuestion>,
    },
    /// Saved terminal and measurement settings of this computer. `error` holds
    /// the reason of a change that was not saved.
    MachineSettings {
        /// It tells how much runs at once, and nothing else changed.
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        only_tasks_at_once: bool,
        /// Where gwt keeps its settings, with the home directory as `~`.
        settings_directory: String,
        /// Where a new project is put now.
        #[serde(skip_serializing_if = "Option::is_none")]
        projects_folder: Option<String>,
        /// What to know about that folder, when it can cause trouble later.
        #[serde(skip_serializing_if = "Option::is_none")]
        projects_folder_note: Option<String>,
        /// What gwt shows when it is opened.
        open_screen: gwt_config::OpenScreen,
        /// None is Automatic: the login shell.
        terminal_shell: Option<String>,
        terminal_shells: Vec<String>,
        measurement_enabled: bool,
        /// Zero keeps every record.
        measurement_retention_days: u32,
        /// What happens to the worktree of a completed task.
        worktree_cleanup: gwt_config::WorktreeCleanupMode,
        /// The amount of tokens a day the person is told about, in millions.
        #[serde(skip_serializing_if = "Option::is_none")]
        daily_tokens_millions: Option<u32>,
        /// How many tasks run at once, once gwt has decided the first number.
        #[serde(skip_serializing_if = "Option::is_none")]
        worker_count: Option<usize>,
        lower_when_busy: bool,
        /// The one speed of the Project Manager and of every task.
        speed: crate::agent_names::TraitSpeed,
        paid_speed_allowed: bool,
        /// Say once that agents are no longer registered.
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        registration_notice: bool,
        /// Say once what the overall Project Manager changes.
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        overall_pm_notice: bool,
        /// The account whose Claude Code notice waits for the person's answer.
        #[serde(skip_serializing_if = "Option::is_none")]
        bypass_question: Option<crate::bypass_notice::BypassQuestion>,
        /// How agents registered earlier were told to work. New work does not
        /// get it; the person can copy it.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        earlier_personalities: Vec<crate::earlier_agents::Personality>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// SPEC-2963: remote Board provider sign-in state, the editable provider
    /// configuration (non-secret), and an optional status message. The settings
    /// UI uses the `*_client_id` / `*_default_channel` / `*_tenant_id` fields to
    /// prefill its inputs and the `*_has_secret` flags to show "configured"
    /// without ever echoing the secret.
    BoardAuthStatus {
        slack: bool,
        teams: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        message: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        slack_client_id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        slack_default_channel: Option<String>,
        #[serde(default)]
        slack_has_secret: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        teams_client_id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        teams_tenant_id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        teams_default_channel: Option<String>,
        /// Fixed loopback port for the OAuth callback. The settings UI shows the
        /// redirect URL `http://127.0.0.1:<port>/oauth/callback` to register.
        #[serde(default)]
        oauth_redirect_port: u16,
        /// Canonical Board on GitHub Discussions, for every project.
        discussions: gwt_config::BoardDiscussionsConfig,
    },
    /// SPEC-2963 FR-030: a repo's per-project Board config (the raw
    /// `board.toml` override) plus its resolved effective routing, for the
    /// Settings Board tab's per-project section. The `provider` / `channel` /
    /// `tenant` fields are the project override (`None` = inherit global) used
    /// to prefill inputs; the `resolved_*` fields show the effective routing.
    ProjectBoardConfig {
        project_root: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        provider: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        channel: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        tenant: Option<String>,
        /// Resolved effective provider (`local` / `slack` / `teams`).
        resolved_provider: String,
        /// Where the resolved provider came from (`project` / `global`).
        resolved_source: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        resolved_channel: Option<String>,
        /// Whether a usable token exists for the resolved provider + tenant.
        signed_in: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        message: Option<String>,
        /// Sharing the Board of every project on GitHub Discussions, and what
        /// it means for this one.
        sharing: crate::board_discussions::BoardSharingSettings,
    },
    /// SPEC-1933 US-4: confirmation that
    /// [`FrontendEvent::UpdateSystemSettings`] persisted successfully.
    /// `language` echoes the saved value so the frontend can reconcile
    /// optimistic UI with the authoritative config state.
    SystemSettingsUpdated {
        language: String,
        auto_apply_updates: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        codex_trust_managed_hooks: Option<bool>,
        /// SPEC-2959: persisted Board provider echoed back for reconciliation.
        #[serde(skip_serializing_if = "Option::is_none")]
        board_provider: Option<String>,
        /// SPEC #1921 Phase 86 (#3813): persisted agent resource policy echoed
        /// back so every open Settings window reconciles to the same values.
        #[serde(skip_serializing_if = "Option::is_none")]
        agent_resource: Option<AgentResourceSettings>,
    },
    /// SPEC-1933 US-4: error reply for [`FrontendEvent::GetSystemSettings`]
    /// or [`FrontendEvent::UpdateSystemSettings`]. `message` is
    /// human-readable; the frontend surfaces it as an inline status row in
    /// the System tab.
    SystemSettingsError {
        message: String,
    },
    /// SPEC #2920 Phase 11: response to
    /// [`FrontendEvent::GetAutostartStatus`] or
    /// [`FrontendEvent::UpdateAutostart`]. Carries the authoritative
    /// per-user OS autostart registration state.
    AutostartStatus {
        enabled: bool,
        mechanism: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        install_path: Option<String>,
    },
    /// SPEC #2920 Phase 11: error reply for autostart status/update. The
    /// frontend surfaces this inline in Settings > System.
    AutostartError {
        message: String,
    },
    /// Diagnostics trace artifact was written to the project log directory.
    UiTraceSaved {
        path: String,
        entries: usize,
    },
    /// Diagnostics trace artifact could not be written or the payload was
    /// malformed.
    UiTraceError {
        message: String,
    },
    /// SPEC #2780 Release Notes window payload. Carries the parsed entries
    /// from the bundled `CHANGELOG.md` so the frontend can render the
    /// sidebar + content pane without further round-trips.
    ///
    /// `current_version` (SPEC #2780 v2 Amendment / FR-013) lets the frontend
    /// label the Update / Downgrade / Current action button without a second
    /// round-trip. The value is the running binary's `CARGO_PKG_VERSION`.
    ReleaseNotesPayload {
        id: String,
        #[serde(serialize_with = "serialize_release_notes_entries")]
        entries: Vec<gwt_core::release_notes::ReleaseEntry>,
        #[serde(skip_serializing_if = "Option::is_none")]
        focus_version: Option<String>,
        current_version: String,
    },
    /// SPEC #2780 Release Notes window error. Emitted only when the bundled
    /// changelog yielded no entries; the UI renders an error pane pointing
    /// to the canonical CHANGELOG location.
    ReleaseNotesError {
        id: String,
        message: String,
    },
}

/// Issue #8522: the wire form of `BackendEvent::SchedulerToast`.
fn serialize_scheduler_toast<S: serde::Serializer>(
    notification_transition_id: &Option<String>,
    notification_transition: &Option<MonitorNotificationTransition>,
    level: &str,
    message: &str,
    issue_number: &Option<u64>,
    host_notice: &bool,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    #[derive(Serialize)]
    struct Wire<'a> {
        #[serde(skip_serializing_if = "Option::is_none")]
        notification_transition_id: &'a Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        notification_transition: &'a Option<MonitorNotificationTransition>,
        notice_category: NotificationCategory,
        level: &'a str,
        message: &'a str,
        issue_number: &'a Option<u64>,
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        host_notice: bool,
    }
    Wire {
        notification_transition_id,
        notification_transition,
        notice_category: NotificationCategory::for_monitor_notice(level, *notification_transition),
        level,
        message,
        issue_number,
        host_notice: *host_notice,
    }
    .serialize(serializer)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendEventDeliveryClass {
    Streamed,
    IdempotentLatest,
    Snapshot,
    EphemeralStatus,
    Error,
    BestEffortDaemon,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendEventBackpressurePolicy {
    PreserveOrder,
    LatestWins,
    ClientScopedSnapshot,
    BestEffort,
    FailOpenError,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackendEventPolicy {
    pub kind: &'static str,
    pub delivery: BackendEventDeliveryClass,
    pub backpressure: BackendEventBackpressurePolicy,
}

impl BackendEventPolicy {
    const fn new(
        kind: &'static str,
        delivery: BackendEventDeliveryClass,
        backpressure: BackendEventBackpressurePolicy,
    ) -> Self {
        Self {
            kind,
            delivery,
            backpressure,
        }
    }

    pub fn coalesces_on_frontend(self) -> bool {
        matches!(self.delivery, BackendEventDeliveryClass::IdempotentLatest)
    }
}

pub const BACKEND_EVENT_POLICIES: &[BackendEventPolicy] = &[
    BackendEventPolicy::new(
        "pm_request_task",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::PreserveOrder,
    ),
    BackendEventPolicy::new(
        "decision_result",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::PreserveOrder,
    ),
    BackendEventPolicy::new(
        "pm_reports",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "pm_conversation",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "home_conversation",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "decision_counts",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "pm_overview",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "pm_review",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "projects_folder_look",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "bypass_notice",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "overall_pm_start",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "standing_instructions",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "themes",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "finished_work",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "theme_error",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    // One request to check a cleanup is answered once per branch.
    BackendEventPolicy::new(
        "repository",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::PreserveOrder,
    ),
    BackendEventPolicy::new(
        "specs",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "spec_detail",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "containers",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "specs_error",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    // Issue #5016 AC-14: a request reply must survive a lossy flood.
    BackendEventPolicy::new(
        "project_memory",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    BackendEventPolicy::new(
        "first_run_setup",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "project_inspected",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::PreserveOrder,
    ),
    BackendEventPolicy::new(
        "setup_checks",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "github_apps",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::PreserveOrder,
    ),
    BackendEventPolicy::new(
        "first_run_setup_error",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    BackendEventPolicy::new(
        "workspace_state_notice",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::PreserveOrder,
    ),
    BackendEventPolicy::new(
        "close_project_preview",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "close_project_error",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    // Issue #5016 AC-14: ends the pending Close Project intent; dropping it
    // left the dialog waiting until the next reconnect.
    BackendEventPolicy::new(
        "project_closed",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    BackendEventPolicy::new(
        "project_view_challenge",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "project_view_closed",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::PreserveOrder,
    ),
    BackendEventPolicy::new(
        "project_execution_status",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "project_owner_health",
        BackendEventDeliveryClass::IdempotentLatest,
        BackendEventBackpressurePolicy::LatestWins,
    ),
    BackendEventPolicy::new(
        "project_agent_aggregate",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::PreserveOrder,
    ),
    // Each one builds on the one before it, so none may be dropped.
    BackendEventPolicy::new(
        "side_list",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::PreserveOrder,
    ),
    BackendEventPolicy::new(
        "task_standings",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::PreserveOrder,
    ),
    BackendEventPolicy::new(
        "notice_list",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::PreserveOrder,
    ),
    BackendEventPolicy::new(
        "native_notification_permission",
        BackendEventDeliveryClass::EphemeralStatus,
        BackendEventBackpressurePolicy::PreserveOrder,
    ),
    BackendEventPolicy::new(
        "notification_settings",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    BackendEventPolicy::new(
        "project_notification",
        BackendEventDeliveryClass::EphemeralStatus,
        BackendEventBackpressurePolicy::PreserveOrder,
    ),
    // Issue #5016 AC-14: the only reply to a refresh/reap request; when the
    // worker cannot start, dropping it leaves Retry disabled.
    BackendEventPolicy::new(
        "orphan_daemon_result",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    BackendEventPolicy::new(
        "project_start_refused",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    BackendEventPolicy::new(
        "hub_state",
        BackendEventDeliveryClass::IdempotentLatest,
        BackendEventBackpressurePolicy::LatestWins,
    ),
    BackendEventPolicy::new(
        "workspace_state",
        BackendEventDeliveryClass::IdempotentLatest,
        BackendEventBackpressurePolicy::LatestWins,
    ),
    BackendEventPolicy::new(
        "local_agent_activity",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::PreserveOrder,
    ),
    BackendEventPolicy::new(
        "active_work_projection",
        BackendEventDeliveryClass::IdempotentLatest,
        BackendEventBackpressurePolicy::LatestWins,
    ),
    BackendEventPolicy::new(
        "active_work_projection_patch",
        BackendEventDeliveryClass::IdempotentLatest,
        BackendEventBackpressurePolicy::LatestWins,
    ),
    BackendEventPolicy::new(
        "window_list",
        BackendEventDeliveryClass::IdempotentLatest,
        BackendEventBackpressurePolicy::LatestWins,
    ),
    BackendEventPolicy::new(
        "fleet_pane_list",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "agent_roster",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "agent_roster_error",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    BackendEventPolicy::new(
        "agent_schedule",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "agent_schedule_error",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    BackendEventPolicy::new(
        "agent_switch",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "agent_switch_error",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    BackendEventPolicy::new(
        "provider_usage",
        BackendEventDeliveryClass::IdempotentLatest,
        BackendEventBackpressurePolicy::LatestWins,
    ),
    BackendEventPolicy::new(
        "landed_metric",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::PreserveOrder,
    ),
    BackendEventPolicy::new(
        "runtime_health",
        BackendEventDeliveryClass::IdempotentLatest,
        BackendEventBackpressurePolicy::LatestWins,
    ),
    BackendEventPolicy::new(
        "terminal_output",
        BackendEventDeliveryClass::Streamed,
        BackendEventBackpressurePolicy::PreserveOrder,
    ),
    BackendEventPolicy::new(
        "terminal_preview",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "terminal_snapshot",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "pane_sync_complete",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "terminal_status",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "pane_name_result",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "pane_send_result",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "window_command_error",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    BackendEventPolicy::new(
        "pm_message_send_result",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "issue_monitor_scan_request_result",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "pane_close_accepted",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    BackendEventPolicy::new(
        "pane_close_result",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "pane_husk_removed",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "fleet_pane_close_result",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "work_close_result",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    // SPEC-3431 FR-026: the PM settings snapshot is a whole-state view; only
    // the newest one matters.
    BackendEventPolicy::new(
        "pm_status",
        BackendEventDeliveryClass::IdempotentLatest,
        BackendEventBackpressurePolicy::LatestWins,
    ),
    BackendEventPolicy::new(
        "pm_restart_rejected",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "pm_repair",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "issue_monitor_profiles",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "issue_monitor_profiles_write_failed",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "issue_monitor_status",
        BackendEventDeliveryClass::IdempotentLatest,
        BackendEventBackpressurePolicy::LatestWins,
    ),
    BackendEventPolicy::new(
        "repository_labels",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "issue_monitor_inbox",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "issue_monitor_queue_result",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    // Said once: a dropped one is never repaired.
    BackendEventPolicy::new(
        "issue_monitor_toast",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    // Issue #3315: attachment progress is a lossless latest-state snapshot
    // coalesced per operation (`operation_id`), not a droppable ephemeral
    // status. This guarantees the terminal `Attached` / `Failed` phase reaches
    // the client even under a lossy terminal-output flood, so the frontend
    // surface never gets stuck at `Queued · 100%`.
    BackendEventPolicy::new(
        "attachment_progress",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "window_state",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "branch_entries",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "board_entries",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "board_history_page",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "profile_snapshot",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "log_entries",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "log_messages",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "command_output",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "log_entry_appended",
        BackendEventDeliveryClass::Streamed,
        BackendEventBackpressurePolicy::PreserveOrder,
    ),
    // Issue #5016 AC-14: one pending gap notice per client is enough; it only
    // asks the receiver to re-read the Logs slice.
    BackendEventPolicy::new(
        "log_stream_gap",
        BackendEventDeliveryClass::IdempotentLatest,
        BackendEventBackpressurePolicy::LatestWins,
    ),
    BackendEventPolicy::new(
        "knowledge_entries",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "knowledge_revision",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "knowledge_search_results",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "project_index_search_results",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "project_index_search_error",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    BackendEventPolicy::new(
        "knowledge_detail",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    // Issue #5016 AC-14: a request reply must survive a lossy flood.
    BackendEventPolicy::new(
        "branch_cleanup_result",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    BackendEventPolicy::new(
        "branch_cleanup_progress",
        BackendEventDeliveryClass::Streamed,
        BackendEventBackpressurePolicy::PreserveOrder,
    ),
    BackendEventPolicy::new(
        "branch_error",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    BackendEventPolicy::new(
        "board_error",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    BackendEventPolicy::new(
        "profile_error",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    BackendEventPolicy::new(
        "log_error",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    BackendEventPolicy::new(
        "knowledge_error",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    BackendEventPolicy::new(
        "project_open_error",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    // Issue #5016 AC-14: a request reply must survive a lossy flood.
    BackendEventPolicy::new(
        "clone_project_parent_selected",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    // Issue #5016 AC-14: a request reply must survive a lossy flood.
    BackendEventPolicy::new(
        "project_folders",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "project_inspection_step",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::PreserveOrder,
    ),
    BackendEventPolicy::new(
        "github_repository_search_results",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    BackendEventPolicy::new(
        "github_repository_search_error",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    BackendEventPolicy::new(
        "clone_project_progress",
        BackendEventDeliveryClass::Streamed,
        BackendEventBackpressurePolicy::PreserveOrder,
    ),
    // Issue #5016 AC-14: a request reply must survive a lossy flood.
    BackendEventPolicy::new(
        "clone_project_done",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    BackendEventPolicy::new(
        "clone_project_error",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    BackendEventPolicy::new(
        "launch_wizard_open_error",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    BackendEventPolicy::new(
        "launch_wizard_state",
        BackendEventDeliveryClass::IdempotentLatest,
        BackendEventBackpressurePolicy::LatestWins,
    ),
    BackendEventPolicy::new(
        "workspace_resumable_agents",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "workspace_resume_agent_error",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    BackendEventPolicy::new(
        "session_history",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "session_work",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "task_tokens",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "task_notes",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "start_by_hand_choices",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "start_note",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "merged_checks",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "task_notes_changed",
        BackendEventDeliveryClass::IdempotentLatest,
        BackendEventBackpressurePolicy::LatestWins,
    ),
    BackendEventPolicy::new(
        "task_note_reply",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    BackendEventPolicy::new(
        "session_files",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    BackendEventPolicy::new(
        "session_continue_result",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    // SPEC-2359 W-17 (FR-398): Resume started ack — one-shot, client-scoped,
    // always-deliver (same transport guarantee as errors).
    BackendEventPolicy::new(
        "workspace_resume_agent_started",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    BackendEventPolicy::new(
        "continue_work_outcome",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    BackendEventPolicy::new(
        "launch_progress",
        BackendEventDeliveryClass::Streamed,
        BackendEventBackpressurePolicy::PreserveOrder,
    ),
    BackendEventPolicy::new(
        "project_index_status",
        BackendEventDeliveryClass::IdempotentLatest,
        BackendEventBackpressurePolicy::LatestWins,
    ),
    BackendEventPolicy::new(
        "runtime_hook_event",
        BackendEventDeliveryClass::BestEffortDaemon,
        BackendEventBackpressurePolicy::BestEffort,
    ),
    BackendEventPolicy::new(
        "update_state",
        BackendEventDeliveryClass::IdempotentLatest,
        BackendEventBackpressurePolicy::LatestWins,
    ),
    BackendEventPolicy::new(
        "update_progress",
        BackendEventDeliveryClass::Streamed,
        BackendEventBackpressurePolicy::PreserveOrder,
    ),
    // Said once: a dropped one is never repaired.
    BackendEventPolicy::new(
        "update_ready",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    BackendEventPolicy::new(
        "update_download_status",
        // Like other critical lifecycle outcomes, admission and cancellation
        // must reach the client in order even under stream backpressure.
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    // Said once: a dropped one is never repaired.
    BackendEventPolicy::new(
        "update_auto_apply",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    // Said once: a dropped one is never repaired.
    BackendEventPolicy::new(
        "update_apply_pending_persisted",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    BackendEventPolicy::new(
        "update_apply_error",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    BackendEventPolicy::new(
        "custom_agent_list",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "custom_agent_preset_list",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    // Issue #5016 AC-14: a request reply must survive a lossy flood.
    BackendEventPolicy::new(
        "custom_agent_saved",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    // Issue #5016 AC-14: a request reply must survive a lossy flood.
    BackendEventPolicy::new(
        "custom_agent_deleted",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    BackendEventPolicy::new(
        "backend_connection_result",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "custom_agent_error",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    BackendEventPolicy::new(
        "agent_backend_list",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "supported_agent_list",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "supported_agent_maintenance",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    // Issue #5016 AC-14: a request reply must survive a lossy flood.
    BackendEventPolicy::new(
        "agent_backend_saved",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    // Issue #5016 AC-14: a request reply must survive a lossy flood.
    BackendEventPolicy::new(
        "agent_backend_deleted",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    BackendEventPolicy::new(
        "agent_backend_error",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    // Said once: a dropped one is never repaired.
    BackendEventPolicy::new(
        "migration_detected",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    BackendEventPolicy::new(
        "migration_progress",
        BackendEventDeliveryClass::Streamed,
        BackendEventBackpressurePolicy::PreserveOrder,
    ),
    // Issue #5016 AC-14: a request reply must survive a lossy flood.
    BackendEventPolicy::new(
        "migration_done",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    BackendEventPolicy::new(
        "migration_error",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    BackendEventPolicy::new(
        "update_settings",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    // Issue #5016 AC-14: a request reply must survive a lossy flood.
    BackendEventPolicy::new(
        "hook_doctor",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    BackendEventPolicy::new(
        "bug_report",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    BackendEventPolicy::new(
        "system_settings",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    // Issue #5016 AC-14: a request reply must survive a lossy flood.
    BackendEventPolicy::new(
        "system_settings_updated",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    BackendEventPolicy::new(
        "system_settings_error",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    BackendEventPolicy::new(
        "autostart_status",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "autostart_error",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    // Issue #5016 AC-14: a request reply must survive a lossy flood.
    BackendEventPolicy::new(
        "ui_trace_saved",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    BackendEventPolicy::new(
        "ui_trace_error",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
    BackendEventPolicy::new(
        "release_notes_payload",
        BackendEventDeliveryClass::Snapshot,
        BackendEventBackpressurePolicy::ClientScopedSnapshot,
    ),
    BackendEventPolicy::new(
        "release_notes_error",
        BackendEventDeliveryClass::Error,
        BackendEventBackpressurePolicy::FailOpenError,
    ),
];

pub fn backend_event_policy(kind: &str) -> Option<BackendEventPolicy> {
    BACKEND_EVENT_POLICIES
        .iter()
        .find(|policy| policy.kind == kind)
        .copied()
}

impl BackendEvent {
    pub fn event_kind(&self) -> &'static str {
        match self {
            BackendEvent::WorkspaceStateNotice { .. } => "workspace_state_notice",
            BackendEvent::CloseProjectPreview { .. } => "close_project_preview",
            BackendEvent::CloseProjectError { .. } => "close_project_error",
            BackendEvent::ProjectViewChallenge { .. } => "project_view_challenge",
            BackendEvent::ProjectViewClosed { .. } => "project_view_closed",
            BackendEvent::ProjectExecutionStatus { .. } => "project_execution_status",
            BackendEvent::ProjectClosed { .. } => "project_closed",
            BackendEvent::ProjectOwnerHealth { .. } => "project_owner_health",
            BackendEvent::ProjectAgentAggregate { .. } => "project_agent_aggregate",
            BackendEvent::ProjectNotification { .. } => "project_notification",
            BackendEvent::NativeNotificationPermission { .. } => "native_notification_permission",
            BackendEvent::NotificationSettings { .. } => "notification_settings",
            BackendEvent::OrphanDaemonResult { .. } => "orphan_daemon_result",
            BackendEvent::ProjectStartRefused { .. } => "project_start_refused",
            BackendEvent::HubState { .. } => "hub_state",
            BackendEvent::SideList { .. } => "side_list",
            BackendEvent::TaskStandings { .. } => "task_standings",
            BackendEvent::NoticeList { .. } => "notice_list",
            BackendEvent::ProjectNotFound { .. } => "project_not_found",
            BackendEvent::WorkspaceState { .. } => "workspace_state",
            BackendEvent::LocalAgentActivity { .. } => "local_agent_activity",
            BackendEvent::ActiveWorkProjection { .. } => "active_work_projection",
            BackendEvent::ActiveWorkProjectionPatch { .. } => "active_work_projection_patch",
            BackendEvent::WindowList { .. } => "window_list",
            BackendEvent::FleetPaneList { .. } => "fleet_pane_list",
            BackendEvent::AgentRoster { .. } => "agent_roster",
            BackendEvent::AgentRosterError { .. } => "agent_roster_error",
            BackendEvent::AgentSchedule { .. } => "agent_schedule",
            BackendEvent::AgentScheduleError { .. } => "agent_schedule_error",
            BackendEvent::AgentSwitch { .. } => "agent_switch",
            BackendEvent::AgentSwitchError { .. } => "agent_switch_error",
            BackendEvent::ProviderUsage { .. } => "provider_usage",
            BackendEvent::LandedMetric { .. } => "landed_metric",
            BackendEvent::RuntimeHealth { .. } => "runtime_health",
            BackendEvent::TerminalOutput { .. } => "terminal_output",
            BackendEvent::TerminalPreview { .. } => "terminal_preview",
            BackendEvent::TerminalSnapshot { .. } => "terminal_snapshot",
            BackendEvent::TerminalPhoneGrid { .. } => "terminal_phone_grid",
            BackendEvent::PmConversation { .. } => "pm_conversation",
            BackendEvent::PmReports { .. } => "pm_reports",
            BackendEvent::HomeConversation { .. } => "home_conversation",
            BackendEvent::HomeMessageResult { .. } => "home_message_result",
            BackendEvent::Today { .. } => "today",
            BackendEvent::DecisionCounts { .. } => "decision_counts",
            BackendEvent::PmOverview { .. } => "pm_overview",
            BackendEvent::PmReview { .. } => "pm_review",
            BackendEvent::OverallPmStart { .. } => "overall_pm_start",
            BackendEvent::StandingInstructions { .. } => "standing_instructions",
            BackendEvent::PmRequestTask { .. } => "pm_request_task",
            BackendEvent::DecisionResult { .. } => "decision_result",
            BackendEvent::PaneSyncComplete { .. } => "pane_sync_complete",
            BackendEvent::TerminalStatus { .. } => "terminal_status",
            BackendEvent::PaneSendResult { .. } => "pane_send_result",
            BackendEvent::WindowCommandError { .. } => "window_command_error",
            BackendEvent::PaneNameResult { .. } => "pane_name_result",
            BackendEvent::PmMessageSendResult { .. } => "pm_message_send_result",
            BackendEvent::SchedulerScanRequestResult { .. } => "issue_monitor_scan_request_result",
            BackendEvent::PaneCloseAccepted { .. } => "pane_close_accepted",
            BackendEvent::PaneCloseResult { .. } => "pane_close_result",
            BackendEvent::PaneHuskRemoved { .. } => "pane_husk_removed",
            BackendEvent::FleetPaneCloseResult { .. } => "fleet_pane_close_result",
            BackendEvent::WorkCloseResult { .. } => "work_close_result",
            BackendEvent::PmStatus { .. } => "pm_status",
            BackendEvent::PmRestartRejected { .. } => "pm_restart_rejected",
            BackendEvent::PmRepair { .. } => "pm_repair",
            BackendEvent::PmLaunchProfileResult { .. } => "pm_launch_profile_result",
            BackendEvent::SchedulerStatus { .. } => "issue_monitor_status",
            BackendEvent::SchedulerProfiles { .. } => "issue_monitor_profiles",
            BackendEvent::Themes { .. } => "themes",
            BackendEvent::TaskAdded { .. } => "task_added",
            BackendEvent::FinishedWork { .. } => "finished_work",
            BackendEvent::ThemeError { .. } => "theme_error",
            BackendEvent::Repository { .. } => "repository",
            BackendEvent::Containers { .. } => "containers",
            BackendEvent::Specs { .. } => "specs",
            BackendEvent::SpecDetail { .. } => "spec_detail",
            BackendEvent::TaskSpecs { .. } => "task_specs",
            BackendEvent::SpecsError { .. } => "specs_error",
            BackendEvent::ProjectMemory { .. } => "project_memory",
            BackendEvent::FirstRunSetup { .. } => "first_run_setup",
            BackendEvent::ProjectInspected { .. } => "project_inspected",
            BackendEvent::ProjectInspectionStep { .. } => "project_inspection_step",
            BackendEvent::ProjectFolders { .. } => "project_folders",
            BackendEvent::SetupChecks { .. } => "setup_checks",
            BackendEvent::GithubApps { .. } => "github_apps",
            BackendEvent::FirstRunSetupError { .. } => "first_run_setup_error",
            BackendEvent::ExecutionEnvironments { .. } => "execution_environments",
            BackendEvent::PoolAccountLoginStarted { .. } => "pool_account_login_started",
            BackendEvent::PoolAccountLoginOutput { .. } => "pool_account_login_output",
            BackendEvent::PoolAccountLoginFinished { .. } => "pool_account_login_finished",
            BackendEvent::ModelServerLook { .. } => "model_server_look",
            BackendEvent::ExecutionEnvironmentError { .. } => "execution_environment_error",
            BackendEvent::SchedulerProfilesWriteFailed { .. } => {
                "issue_monitor_profiles_write_failed"
            }
            BackendEvent::RepositoryLabels { .. } => "repository_labels",
            BackendEvent::SchedulerInbox { .. } => "issue_monitor_inbox",
            BackendEvent::SchedulerQueueResult { .. } => "issue_monitor_queue_result",
            BackendEvent::SchedulerLaunchFailed { .. } => "issue_monitor_launch_failed",
            BackendEvent::SchedulerToast { .. } => "issue_monitor_toast",
            BackendEvent::AttachmentProgress { .. } => "attachment_progress",
            BackendEvent::WindowState { .. } => "window_state",
            BackendEvent::BranchEntries { .. } => "branch_entries",
            BackendEvent::RemoteStartWorkBranches { .. } => "remote_start_work_branches",
            BackendEvent::BoardEntries { .. } => "board_entries",
            BackendEvent::BoardDiscussionState { .. } => "board_discussion_state",
            BackendEvent::BoardHistoryPage { .. } => "board_history_page",
            BackendEvent::ProfileSnapshot { .. } => "profile_snapshot",
            BackendEvent::ProjectEnvironmentSet { .. } => "project_environment_set",
            BackendEvent::LogEntries { .. } => "log_entries",
            BackendEvent::LogEntryAppended { .. } => "log_entry_appended",
            BackendEvent::LogMessages { .. } => "log_messages",
            BackendEvent::LogsExport { .. } => "logs_export",
            BackendEvent::CommandOutput { .. } => "command_output",
            BackendEvent::LogStreamGap {} => "log_stream_gap",
            BackendEvent::KnowledgeEntries { .. } => "knowledge_entries",
            BackendEvent::KnowledgeRevision { .. } => "knowledge_revision",
            BackendEvent::KnowledgeSearchResults { .. } => "knowledge_search_results",
            BackendEvent::ProjectIndexSearchResults { .. } => "project_index_search_results",
            BackendEvent::ProjectIndexSearchError { .. } => "project_index_search_error",
            BackendEvent::WorkAdvisoryResult { .. } => "work_advisory_result",
            BackendEvent::KnowledgeDetail { .. } => "knowledge_detail",
            BackendEvent::BranchCleanupResult { .. } => "branch_cleanup_result",
            BackendEvent::BranchCleanupProgress { .. } => "branch_cleanup_progress",
            BackendEvent::BranchError { .. } => "branch_error",
            BackendEvent::BoardError { .. } => "board_error",
            BackendEvent::ProfileError { .. } => "profile_error",
            BackendEvent::LogError { .. } => "log_error",
            BackendEvent::KnowledgeError { .. } => "knowledge_error",
            BackendEvent::ProjectOpenError { .. } => "project_open_error",
            BackendEvent::ProjectOpened { .. } => "project_opened",
            BackendEvent::PickerStarted { .. } => "picker_started",
            BackendEvent::PickerSelected { .. } => "picker_selected",
            BackendEvent::PickerCancelled { .. } => "picker_cancelled",
            BackendEvent::PickerError { .. } => "picker_error",
            BackendEvent::PickerBusy { .. } => "picker_busy",
            BackendEvent::CloneProjectParentSelected { .. } => "clone_project_parent_selected",
            BackendEvent::GithubRepositorySearchResults { .. } => {
                "github_repository_search_results"
            }
            BackendEvent::GithubRepositorySearchError { .. } => "github_repository_search_error",
            BackendEvent::CloneProjectProgress { .. } => "clone_project_progress",
            BackendEvent::CloneProjectDone { .. } => "clone_project_done",
            BackendEvent::CloneProjectError { .. } => "clone_project_error",
            BackendEvent::LaunchWizardOpenError { .. } => "launch_wizard_open_error",
            BackendEvent::LaunchWizardState { .. } => "launch_wizard_state",
            BackendEvent::WorkspaceResumableAgents { .. } => "workspace_resumable_agents",
            BackendEvent::WorkspaceResumeAgentError { .. } => "workspace_resume_agent_error",
            BackendEvent::SessionHistory { .. } => "session_history",
            BackendEvent::SessionWork { .. } => "session_work",
            BackendEvent::TaskTokens { .. } => "task_tokens",
            BackendEvent::TaskNotes { .. } => "task_notes",
            BackendEvent::TaskNotesChanged {} => "task_notes_changed",
            BackendEvent::TaskNoteReply { .. } => "task_note_reply",
            BackendEvent::StartByHandChoices { .. } => "start_by_hand_choices",
            BackendEvent::StartNote { .. } => "start_note",
            BackendEvent::MergedChecks { .. } => "merged_checks",
            BackendEvent::SessionFiles { .. } => "session_files",
            BackendEvent::FollowUpTaskResult { .. } => "follow_up_task_result",
            BackendEvent::StopTaskResult { .. } => "stop_task_result",
            BackendEvent::SessionContinueResult { .. } => "session_continue_result",
            BackendEvent::WorkspaceResumeAgentStarted { .. } => "workspace_resume_agent_started",
            BackendEvent::ContinueWorkOutcome { .. } => "continue_work_outcome",
            BackendEvent::LaunchProgress { .. } => "launch_progress",
            BackendEvent::ProjectIndexStatus { .. } => "project_index_status",
            BackendEvent::RuntimeHookEvent { .. } => "runtime_hook_event",
            BackendEvent::UpdateState(_) => "update_state",
            BackendEvent::UpdateCheckResult { .. } => "update_check_result",
            BackendEvent::UpdateProgress { .. } => "update_progress",
            BackendEvent::UpdateReady { .. } => "update_ready",
            BackendEvent::UpdateDownloadStatus { .. } => "update_download_status",
            BackendEvent::UpdateAutoApply { .. } => "update_auto_apply",
            BackendEvent::UpdateApplyPendingPersisted { .. } => "update_apply_pending_persisted",
            BackendEvent::UpdateApplyError { .. } => "update_apply_error",
            BackendEvent::CustomAgentList { .. } => "custom_agent_list",
            BackendEvent::SupportedAgentList { .. } => "supported_agent_list",
            BackendEvent::AgentVersions { .. } => "agent_versions",
            BackendEvent::SupportedAgentMaintenance { .. } => "supported_agent_maintenance",
            BackendEvent::CustomAgentPresetList { .. } => "custom_agent_preset_list",
            BackendEvent::CustomAgentSaved { .. } => "custom_agent_saved",
            BackendEvent::CustomAgentDeleted { .. } => "custom_agent_deleted",
            BackendEvent::BackendConnectionResult { .. } => "backend_connection_result",
            BackendEvent::CustomAgentError { .. } => "custom_agent_error",
            BackendEvent::AgentBackendList { .. } => "agent_backend_list",
            BackendEvent::AgentBackendSaved { .. } => "agent_backend_saved",
            BackendEvent::AgentBackendDeleted { .. } => "agent_backend_deleted",
            BackendEvent::AgentBackendError { .. } => "agent_backend_error",
            BackendEvent::MigrationDetected { .. } => "migration_detected",
            BackendEvent::MigrationProgress { .. } => "migration_progress",
            BackendEvent::MigrationDone { .. } => "migration_done",
            BackendEvent::MigrationError { .. } => "migration_error",
            BackendEvent::UpdateSettings { .. } => "update_settings",
            BackendEvent::HookDoctor { .. } => "hook_doctor",
            BackendEvent::BugReport { .. } => "bug_report",
            BackendEvent::DeveloperMode { .. } => "developer_mode",
            BackendEvent::Team { .. } => "team",
            BackendEvent::OwnMachines { .. } => "own_machines",
            BackendEvent::UpdateRestartImpact { .. } => "update_restart_impact",
            BackendEvent::SystemSettings { .. } => "system_settings",
            BackendEvent::MachineSettings { .. } => "machine_settings",
            BackendEvent::BypassNotice { .. } => "bypass_notice",
            BackendEvent::ProjectsFolderLook { .. } => "projects_folder_look",
            BackendEvent::ProjectMark { .. } => "project_mark",
            BackendEvent::ProjectPictures { .. } => "project_pictures",
            BackendEvent::ProjectBaseBranch { .. } => "project_base_branch",
            BackendEvent::BoardAuthStatus { .. } => "board_auth_status",
            BackendEvent::ProjectBoardConfig { .. } => "project_board_config",
            BackendEvent::SystemSettingsUpdated { .. } => "system_settings_updated",
            BackendEvent::SystemSettingsError { .. } => "system_settings_error",
            BackendEvent::AutostartStatus { .. } => "autostart_status",
            BackendEvent::AutostartError { .. } => "autostart_error",
            BackendEvent::UiTraceSaved { .. } => "ui_trace_saved",
            BackendEvent::UiTraceError { .. } => "ui_trace_error",
            BackendEvent::ReleaseNotesPayload { .. } => "release_notes_payload",
            BackendEvent::ReleaseNotesError { .. } => "release_notes_error",
        }
    }

    pub fn delivery_policy(&self) -> BackendEventPolicy {
        backend_event_policy(self.event_kind())
            .expect("BackendEvent variant must be present in BACKEND_EVENT_POLICIES")
    }
}

/// Stable machine-readable error code on [`BackendEvent::CustomAgentError`].
/// Serializes as `snake_case` string so the frontend can compare against
/// literal values without string-matching the human-readable message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CustomAgentErrorCode {
    Storage,
    Duplicate,
    InvalidInput,
    NotFound,
    Probe,
}

#[cfg(test)]
mod tests {
    #[test]
    fn project_client_attention_accepts_only_known_permissions() {
        let wire = serde_json::json!({
            "kind": "project_client_attention", "visible": false, "focused": true,
            "notification_permission": "granted"
        });
        assert!(serde_json::from_value::<super::FrontendEvent>(wire.clone()).is_ok());
        let mut invalid = wire;
        invalid["notification_permission"] = serde_json::json!("allow");
        assert!(serde_json::from_value::<super::FrontendEvent>(invalid).is_err());
    }

    use gwt_core::{
        coordination::{
            AuthorKind, BoardEntry, BoardEntryKind, BoardMention, BoardMentionTargetKind,
        },
        logging::{LogEvent, LogLevel},
    };
    use serde_json::Value;

    use crate::{
        branch_list::{
            BranchCleanupAvailability, BranchCleanupInfo, BranchCleanupRisk, BranchListEntry,
            BranchResumeInfo, BranchScope,
        },
        persistence::WindowState,
    };

    use super::{
        backend_event_policy, AttachmentProgressPhase, BackendEvent,
        BackendEventBackpressurePolicy, BackendEventDeliveryClass, BranchEntriesPhase,
        ContinueWorkOutcomeKind, FrontendEvent, IndexSearchMatchMode, IndexSearchResult,
        IndexSearchScope, IndexSearchTarget, LogScopeSelection, ProfileEntryView,
        ProfileEnvEntryView, ProfileSnapshotView, UiTracePayload, BACKEND_EVENT_POLICIES,
    };

    #[test]
    fn create_window_surface_owner_accepts_legacy_requests_and_validates_owners() {
        let legacy = serde_json::json!({
            "kind": "create_window",
            "preset": "settings",
            "bounds": {"x": 0.0, "y": 0.0, "width": 1000.0, "height": 800.0}
        });
        let _: FrontendEvent = serde_json::from_value(legacy.clone()).expect("legacy request");
        for owner in ["pm", "agents"] {
            let mut owned = legacy.clone();
            owned["surface_owner"] = serde_json::json!(owner);
            let _: FrontendEvent = serde_json::from_value(owned).expect("owned request");
        }
        let mut invalid = legacy;
        invalid["surface_owner"] = serde_json::json!("unknown");
        assert!(serde_json::from_value::<FrontendEvent>(invalid).is_err());
    }

    #[test]
    fn pm_request_task_user_wire_accepts_reads_and_rejects_forged_actors() {
        let read = serde_json::json!({"kind":"load_pm_request_task", "id":"pm",
            "request_id":1,"task_id":"task","receipt_operation_id":"reopen"});
        let _: FrontendEvent = serde_json::from_value(read).expect("selected task read");
        let reopen = serde_json::json!({"kind":"reopen_pm_request_task", "id":"pm",
            "request_id":2,"request":{"operation_id":"reopen","expected_revision":3,
                "reason":"Needs a fresh assessment","task_id":"task"}});
        let _: FrontendEvent = serde_json::from_value(reopen.clone()).expect("user reopen");
        let mut keyed = reopen.clone();
        keyed["task_key"] = serde_json::json!("opaque-task-key");
        keyed["request"]["task_id"] = serde_json::json!("");
        let parsed: FrontendEvent =
            serde_json::from_value(keyed.clone()).expect("keyed user reopen");
        assert!(
            matches!(parsed, FrontendEvent::ReopenPmRequestTask { task_key: Some(key), .. }
            if key == "opaque-task-key")
        );
        keyed["request"]["actor"] = serde_json::json!({"kind":"pm","id":"claimed"});
        assert!(serde_json::from_value::<FrontendEvent>(keyed).is_err());
        let mut forged = reopen;
        forged["request"]["actor"] = serde_json::json!({"kind":"pm","id":"claimed"});
        assert!(serde_json::from_value::<FrontendEvent>(forged).is_err());
        let cancel = serde_json::json!({"kind":"cancel_pm_request_task", "id":"pm",
            "request_id":3,"request":{"operation_id":"cancel","expected_revision":3,
                "reason":"Withdraw this request","task_id":"task"}});
        let _: FrontendEvent = serde_json::from_value(cancel.clone()).expect("user cancel");
        let mut forged = cancel;
        forged["request"]["actor"] = serde_json::json!({"kind":"pm","id":"claimed"});
        assert!(serde_json::from_value::<FrontendEvent>(forged).is_err());
        let update = serde_json::json!({"kind":"update_pm_request_task", "id":"pm",
            "request_id":4,"request":{"operation_id":"update","expected_revision":3,
                "reason":"Correct the original outcome","task":{"id":"task","title":"Corrected task",
                    "purpose":"The original purpose","completion_conditions":["Verified outcome"],
                    "issue_numbers":[],"goal_ids":[],"assignee":null}}});
        let _: FrontendEvent = serde_json::from_value(update.clone()).expect("user update");
        for field in ["actor", "source", "project_key", "task_id"] {
            let mut forged = update.clone();
            forged["request"][field] = serde_json::json!("claimed");
            assert!(serde_json::from_value::<FrontendEvent>(forged).is_err());
        }
        let mut forged = update;
        forged["request"]["task"]["source_id"] = serde_json::json!("claimed");
        assert!(serde_json::from_value::<FrontendEvent>(forged).is_err());
        let complete = serde_json::json!({"kind":"complete_pm_request_task", "id":"pm",
            "request_id":5,"request":{"operation_id":"complete","expected_revision":3,
                "reason":"Verified the original outcome","task_id":"task",
                "condition_revision":1,"review_generation":1,"evidence":["fixture:outcome"]}});
        let _: FrontendEvent = serde_json::from_value(complete.clone()).expect("user complete");
        let mut keyed = complete.clone();
        keyed["task_key"] = serde_json::json!("opaque-task-key");
        keyed["request"]["task_id"] = serde_json::json!("");
        let parsed: FrontendEvent =
            serde_json::from_value(keyed.clone()).expect("keyed user complete");
        assert!(
            matches!(parsed, FrontendEvent::CompletePmRequestTask { task_key: Some(key), .. }
            if key == "opaque-task-key")
        );
        keyed["request"]["actor"] = serde_json::json!({"kind":"pm","id":"claimed"});
        assert!(serde_json::from_value::<FrontendEvent>(keyed).is_err());
        for field in ["actor", "source", "project_key", "authority"] {
            let mut forged = complete.clone();
            forged["request"][field] = serde_json::json!("claimed");
            assert!(serde_json::from_value::<FrontendEvent>(forged).is_err());
        }
    }

    #[test]
    fn pm_reports_wire_is_client_scoped_and_omits_the_report_ledger() {
        let request: FrontendEvent = serde_json::from_value(serde_json::json!({
            "kind": "load_pm_reports", "id": "pm"
        }))
        .unwrap();
        assert!(
            matches!(request, FrontendEvent::LoadPmReports { id, request_id: 0, version: None } if id == "pm")
        );
        let version = super::PmReportsVersion {
            epoch: "reader-epoch".into(),
            revision: 3,
        };
        let request: FrontendEvent = serde_json::from_value(serde_json::json!({
            "kind": "load_pm_reports", "id": "pm", "request_id": 7, "version": version,
        }))
        .unwrap();
        assert!(
            matches!(request, FrontendEvent::LoadPmReports { request_id: 7, version: Some(cursor), .. } if cursor == version)
        );
        let event = BackendEvent::PmReports {
            id: "pm".into(),
            session_id: Some("session".into()),
            error: None,
            current_error: None,
            decisions: None,
            request_id: 7,
            version: Some(version.clone()),
            snapshot: false,
            current: None,
        };
        let value = serde_json::to_value(&event).unwrap();
        assert_eq!(value["request_id"], 7);
        assert_eq!(value["version"], serde_json::to_value(version).unwrap());
        assert_eq!(value["snapshot"], false);
        // SPEC #5016 AC-016: the ledger never expires and no surface lists it.
        assert!(
            value.get("reports").is_none(),
            "the report ledger is not sent"
        );
        assert_eq!(
            event.delivery_policy().delivery,
            BackendEventDeliveryClass::Snapshot
        );
        assert_eq!(
            event.delivery_policy().backpressure,
            BackendEventBackpressurePolicy::ClientScopedSnapshot
        );
    }

    /// Issue #7742: the decision queue travels with the reports snapshot, and
    /// answering or deferring is a typed request with its own reply.
    #[test]
    fn decision_queue_wire_carries_the_queue_and_typed_answer_and_defer() {
        let answer: FrontendEvent = serde_json::from_value(serde_json::json!({
            "kind": "answer_decision", "id": "pm", "request_id": 3,
            "decision_id": "d-1", "answer": "1. Keep JSON",
        }))
        .unwrap();
        assert!(matches!(
            answer,
            FrontendEvent::AnswerDecision { request_id: 3, decision_id, answer, .. }
                if decision_id == "d-1" && answer == "1. Keep JSON"
        ));
        let defer: FrontendEvent = serde_json::from_value(serde_json::json!({
            "kind": "defer_decision", "id": "pm", "request_id": 4, "decision_id": "d-1",
        }))
        .unwrap();
        assert!(matches!(
            defer,
            FrontendEvent::DeferDecision { request_id: 4, decision_id, .. } if decision_id == "d-1"
        ));
        // An answer without its text is not a request.
        assert!(serde_json::from_value::<FrontendEvent>(serde_json::json!({
            "kind": "answer_decision", "id": "pm", "request_id": 3, "decision_id": "d-1",
        }))
        .is_err());

        let queue = gwt_core::decision_queue::QueueSnapshot::default();
        let reports = BackendEvent::PmReports {
            id: "pm".into(),
            session_id: Some("session".into()),
            request_id: 1,
            version: None,
            snapshot: true,
            current: None,
            error: None,
            current_error: None,
            decisions: Some(queue.clone()),
        };
        let value = serde_json::to_value(&reports).unwrap();
        assert_eq!(value["decisions"]["waiting_count"], 0);
        assert_eq!(value["decisions"]["items"], serde_json::json!([]));

        let result = BackendEvent::DecisionResult {
            id: "pm".into(),
            request_id: 4,
            decision_id: "d-1".into(),
            action: "defer".into(),
            ok: true,
            error: None,
            sure: None,
            decisions: Some(queue),
        };
        let value = serde_json::to_value(&result).unwrap();
        assert_eq!(value["kind"], "decision_result");
        assert_eq!(value["action"], "defer");
        assert_eq!(value["decisions"]["waiting_count"], 0);
        assert_eq!(result.event_kind(), "decision_result");
        assert_eq!(
            result.delivery_policy().backpressure,
            BackendEventBackpressurePolicy::PreserveOrder
        );
    }

    #[test]
    fn release_notes_wire_sends_a_typed_markdown_tree_preserving_literal_html() {
        let event = BackendEvent::ReleaseNotesPayload {
            id: "notes".into(),
            focus_version: None,
            current_version: "1.0.0".into(),
            entries: vec![gwt_core::release_notes::ReleaseEntry {
                version: "1.0.0".into(),
                date: "2026-10-11".into(),
                sections: vec![gwt_core::release_notes::Section {
                    heading: "Fixed".into(),
                    items: vec!["**Ready** and `code` <script>literal</script>".into()],
                }],
            }],
        };
        let value = serde_json::to_value(event).unwrap();
        let section = &value["entries"][0]["sections"][0];
        assert_eq!(section["heading"], "Fixed");
        // SPEC #5016 AC-019 (T-HTML-3): a typed node tree, never HTML.
        assert!(section.get("body_html").is_none(), "{section}");
        let item = &section["body_tree"][0]["items"][0]["children"][0]["children"];
        assert_eq!(section["body_tree"][0]["type"], "list");
        assert_eq!(item[0]["type"], "strong");
        assert_eq!(item[0]["children"][0]["text"], "Ready");
        assert_eq!(item[2]["type"], "code");
        assert_eq!(item[2]["text"], "code");
        assert_eq!(item[3]["text"], " <script>literal</script>");
        assert!(!value.to_string().contains("_html"), "{value}");
    }

    #[test]
    fn close_project_protocol_rejects_legacy_tab_operations_and_preserves_delivery() {
        for kind in ["select_project_tab", "close_project_tab"] {
            assert!(
                serde_json::from_value::<super::FrontendEvent>(serde_json::json!({
                    "kind": kind, "tab_id": "a"
                }))
                .is_err()
            );
        }
        let token = super::CloseProjectToken {
            project_key: "a".into(),
            generation: 7,
            nonce: "opaque".into(),
        };
        for event in [
            super::BackendEvent::CloseProjectPreview {
                token,
                title: "A".into(),
                running_agents: Vec::new(),
                choice_required: true,
                policy_revision: 0,
                view_set_revision: 0,
                view_count: 1,
                project_wide: false,
            },
            super::BackendEvent::CloseProjectError {
                project_key: "a".into(),
                message: "expired".into(),
                code: "StaleCloseRequest".into(),
                operation_id: None,
                retry_same_intent: false,
            },
            super::BackendEvent::ProjectClosed {
                project_key: "a".into(),
            },
        ] {
            assert_eq!(event.delivery_policy().kind, event.event_kind());
            assert!(!event.delivery_policy().coalesces_on_frontend());
        }
    }

    #[test]
    fn scheduler_control_errors_never_fall_back_to_global_delivery() {
        let runtime = include_str!("app_runtime/mod.rs");
        let errors = runtime
            .split("fn scheduler_control_error_events(")
            .nth(1)
            .unwrap()
            .split("fn local_scheduler_events_with_policy(")
            .next()
            .unwrap();
        assert!(
            !errors.contains("OutboundEvent::broadcast("),
            "project control errors must never reach unrelated clients"
        );
        assert!(
            errors.contains("project_context_for_root"),
            "control errors must resolve their explicit project owner"
        );
    }

    #[test]
    fn update_auto_apply_elevation_required_serializes_without_a_grace() {
        let phase: super::UpdateAutoApplyPhase =
            serde_json::from_value(serde_json::json!("elevation_required"))
                .expect("administrator-required phase is part of the update protocol");
        let event = BackendEvent::UpdateAutoApply {
            version: "9.106.0".into(),
            phase,
            grace_secs: None,
        };
        assert_eq!(
            serde_json::to_value(event).unwrap(),
            serde_json::json!({
                "kind": "update_auto_apply",
                "version": "9.106.0",
                "phase": "elevation_required",
            })
        );
    }

    #[test]
    fn update_auto_apply_uses_project_context_instead_of_active_tab() {
        let runtime = include_str!("app_runtime/mod.rs");
        let update = runtime
            .split("pub(crate) fn update_staged_events(")
            .nth(1)
            .unwrap()
            .split("pub(crate) fn register_agent_backend_connection_probe(")
            .next()
            .unwrap();
        for forbidden in [
            "active_project_root(",
            "active_auto_update_drain(",
            "self.update_auto_apply",
        ] {
            assert!(
                !update.contains(forbidden),
                "update lifecycle must use each project's context, found {forbidden}"
            );
        }
    }

    #[test]
    fn knowledge_search_results_retains_the_baseline_rust_shape() {
        // SPEC #1939 FR-407 — the public Rust event remains source-compatible
        // with legacy clients. Optional retry metadata belongs to the private
        // outbound wire envelope, not this public enum variant.
        let event = BackendEvent::KnowledgeSearchResults {
            id: "tab-1::issue-1".to_string(),
            knowledge_kind: crate::knowledge_bridge::KnowledgeKind::Issue,
            query: "silent recovery".to_string(),
            request_id: 7,
            entries: Vec::new(),
            selected_number: None,
            empty_message: None,
            refresh_enabled: true,
        };
        let value = serde_json::to_value(&event).expect("serialize baseline event");
        assert!(
            value.get("semantic_retry").is_none(),
            "direct event serialization must retain the baseline wire shape: {value}"
        );
    }

    #[test]
    fn pane_send_input_deserializes_session_scoped_injection_contract() {
        let event = serde_json::from_value::<FrontendEvent>(serde_json::json!({
            "kind": "pane_send_input",
            "session_id": "session-1",
            "text": "/goal all tests pass\r"
        }))
        .expect("deserialize pane_send_input");

        assert!(matches!(
            event,
            FrontendEvent::PaneSendInput { session_id, text, request_id: None }
                if session_id == "session-1" && text == "/goal all tests pass\r"
        ));
        let correlated: FrontendEvent = serde_json::from_value(serde_json::json!({
            "kind": "pane_send_input", "session_id": "session-1", "text": "hello\r", "request_id": 17
        })).unwrap();
        assert!(matches!(
            correlated,
            FrontendEvent::PaneSendInput {
                request_id: Some(17),
                ..
            }
        ));
    }

    #[test]
    fn set_pm_loop_interval_deserializes_seconds_contract() {
        let event = serde_json::from_value::<FrontendEvent>(serde_json::json!({
            "kind": "set_pm_loop_interval",
            "loop_interval_secs": 10
        }))
        .expect("deserialize PM loop interval setting");

        assert!(matches!(
            event,
            FrontendEvent::SetPmLoopInterval {
                loop_interval_secs: 10
            }
        ));
    }

    #[test]
    fn set_pm_loop_interval_accepts_u64_max_exactly() {
        let event = serde_json::from_value::<FrontendEvent>(serde_json::json!({
            "kind": "set_pm_loop_interval",
            "loop_interval_secs": u64::MAX
        }))
        .expect("deserialize maximum u64 PM loop interval");

        assert!(matches!(
            event,
            FrontendEvent::SetPmLoopInterval { loop_interval_secs }
                if loop_interval_secs == u64::MAX
        ));
    }

    #[test]
    fn set_pm_loop_interval_accepts_lossless_decimal_string() {
        let event = serde_json::from_value::<FrontendEvent>(serde_json::json!({
            "kind": "set_pm_loop_interval",
            "loop_interval_secs": u64::MAX.to_string()
        }))
        .expect("deserialize maximum u64 PM loop interval from browser-safe decimal text");

        assert!(matches!(
            event,
            FrontendEvent::SetPmLoopInterval { loop_interval_secs }
                if loop_interval_secs == u64::MAX
        ));
    }

    #[test]
    fn set_pm_loop_interval_rejects_negative_and_fractional_numbers() {
        for invalid in [serde_json::json!(-1), serde_json::json!(10.5)] {
            let result = serde_json::from_value::<FrontendEvent>(serde_json::json!({
                "kind": "set_pm_loop_interval",
                "loop_interval_secs": invalid
            }));

            assert!(
                result.is_err(),
                "loop_interval_secs must preserve the u64 wire contract"
            );
        }
    }

    #[test]
    fn pm_status_serializes_effective_loop_interval() {
        let event = BackendEvent::PmStatus {
            project_key: String::new(),
            configured_member_id: None,
            configured_member_name: None,
            running_member_id: None,
            running_session_id: None,
            roster_revision_decimal: None,
            profile_revision: None,
            available: true,
            auto_start: true,
            paused: false,
            loop_interval_secs: u64::MAX,
            loop_interval_secs_decimal: u64::MAX.to_string(),
            configured_agent_id: "claude".to_string(),
            configured_model: None,
            configured_reasoning: None,
            configured_codex_speed: None,
            configured_fast_mode: None,
            running_agent_id: None,
            running_model: None,
            running_reasoning: None,
            is_running: false,
            is_starting: false,
            agent_options: Vec::new(),
            start_block: None,
        };

        let value = serde_json::to_value(&event).expect("serialize PM status");
        assert_eq!(value.get("kind").and_then(Value::as_str), Some("pm_status"));
        assert_eq!(value.get("available").and_then(Value::as_bool), Some(true));
        assert_eq!(
            value.get("loop_interval_secs").and_then(Value::as_u64),
            Some(u64::MAX)
        );
        assert_eq!(
            value
                .get("loop_interval_secs_decimal")
                .and_then(Value::as_str),
            Some("18446744073709551615")
        );
    }

    #[test]
    fn agent_switch_actions_require_typed_project_bound_requests() {
        let request = serde_json::json!({"kind":"request", "operation_id":"aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa", "member_id":"member", "expected_roster_revision":3, "target_issue_number":42});
        for action in [
            serde_json::json!({"kind":"read"}),
            request.clone(),
            serde_json::json!({"kind":"cancel", "operation_id":"aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"}),
        ] {
            let _: FrontendEvent =
                serde_json::from_value(serde_json::json!({"kind":"agent_switch", "action":action}))
                    .expect("typed switch action");
        }
        for field in [
            "operation_id",
            "member_id",
            "expected_roster_revision",
            "target_issue_number",
        ] {
            let mut incomplete = request.clone();
            incomplete.as_object_mut().unwrap().remove(field);
            assert!(serde_json::from_value::<FrontendEvent>(
                serde_json::json!({"kind":"agent_switch", "action":incomplete})
            )
            .is_err());
        }
        let mut forged = request;
        forged["session_id"] = serde_json::json!("another-session");
        assert!(serde_json::from_value::<FrontendEvent>(
            serde_json::json!({"kind":"agent_switch", "action":forged})
        )
        .is_err());
        let snapshot = backend_event_policy("agent_switch").expect("switch snapshot policy");
        assert_eq!(snapshot.delivery, BackendEventDeliveryClass::Snapshot);
        assert_eq!(
            snapshot.backpressure,
            BackendEventBackpressurePolicy::ClientScopedSnapshot
        );
        assert_eq!(
            backend_event_policy("agent_switch_error").unwrap().delivery,
            BackendEventDeliveryClass::Error
        );
        let event = BackendEvent::AgentSwitch {
            snapshot: crate::scheduler::AgentSwitchSnapshot {
                project_key: "project".into(),
                intents: vec![],
                request_id: None,
            },
        };
        assert_eq!(
            serde_json::to_value(&event).unwrap(),
            serde_json::json!({"kind":"agent_switch", "snapshot":{"project_key":"project", "intents":[]}})
        );
        assert_eq!(event.delivery_policy(), snapshot);
        let error = BackendEvent::AgentSwitchError {
            project_key: "project".into(),
            message: "refused".into(),
            operation_id: Some("operation".into()),
        };
        assert_eq!(
            serde_json::to_value(error).unwrap()["operation_id"],
            "operation"
        );
    }

    #[test]
    fn agent_schedule_actions_and_snapshot_use_project_scoped_wire_contract() {
        for action in [
            serde_json::json!({"kind": "read"}),
            serde_json::json!({
                "kind": "reassign", "issue_number": 42,
                "source_member_id": "member-a", "target_member_id": "member-b",
                "expected_roster_revision": 3, "expected_queue_revision": "queue-3",
                "expected_schedule_revision": 2,
            }),
        ] {
            let wire = serde_json::json!({"kind": "agent_schedule", "action": action});
            let _: FrontendEvent = serde_json::from_value(wire).unwrap();
        }
        let policy = backend_event_policy("agent_schedule").unwrap();
        assert_eq!(policy.delivery, BackendEventDeliveryClass::Snapshot);
        assert_eq!(
            policy.backpressure,
            BackendEventBackpressurePolicy::ClientScopedSnapshot,
        );
        let schedule = serde_json::json!({
            "project_key": "0123456789abcdef",
            "roster_revision": 3, "queue_revision": "queue-3", "schedule_revision": 2,
            "members": [{
                "agent_member_id": "member-a",
                "issues": [{"issue_number": 42, "reason": "queue_order"}],
                "empty_reason": null,
            }],
        });
        let event = BackendEvent::AgentSchedule {
            schedule: serde_json::from_value(schedule.clone()).unwrap(),
        };
        assert_eq!(
            serde_json::to_value(&event).unwrap(),
            serde_json::json!({"kind": "agent_schedule", "schedule": schedule}),
        );
        assert_eq!(event.delivery_policy(), policy);
    }

    #[test]
    fn scheduler_queue_result_has_client_scoped_snapshot_policy() {
        let event = BackendEvent::SchedulerQueueResult {
            operation: "move".into(),
            issue_numbers: vec![42],
            error: None,
            held: Vec::new(),
        };
        assert_eq!(
            serde_json::to_value(&event).expect("queue result wire shape"),
            serde_json::json!({
                "kind": "issue_monitor_queue_result", "operation": "move",
                "issue_numbers": [42], "error": null,
            })
        );
        let policy = event.delivery_policy();
        assert_eq!(policy.delivery, BackendEventDeliveryClass::Snapshot);
        assert_eq!(
            policy.backpressure,
            BackendEventBackpressurePolicy::ClientScopedSnapshot
        );
    }

    #[test]
    fn pane_send_result_serializes_kind_and_has_delivery_policy() {
        let event = BackendEvent::PaneSendResult {
            ok: false,
            window_id: None,
            error: Some("no pane bound to session session-1".to_string()),
            request_id: None,
            message_id: None,
        };

        let value = serde_json::to_value(&event).expect("serialize pane_send_result");
        assert!(
            value.get("request_id").is_none(),
            "legacy reply shape is unchanged"
        );
        assert_eq!(
            value.get("kind").and_then(Value::as_str),
            Some("pane_send_result")
        );
        assert_eq!(event.event_kind(), "pane_send_result");

        let policy = backend_event_policy("pane_send_result").expect("pane_send_result policy");
        assert_eq!(policy.delivery, BackendEventDeliveryClass::Snapshot);
        assert_eq!(
            policy.backpressure,
            BackendEventBackpressurePolicy::ClientScopedSnapshot
        );
    }

    /// Issue #4249 AC-19: the close result reaches its origin client reliably.
    #[test]
    fn work_close_result_has_client_scoped_snapshot_policy() {
        let event = BackendEvent::WorkCloseResult {
            work_id: "work-1".into(),
            close_kind: "done".into(),
            ok: false,
            changed: None,
            retryable: true,
            error: Some("refresh and retry".into()),
        };
        let value = serde_json::to_value(&event).unwrap();
        assert_eq!(value["kind"], "work_close_result");
        assert!(value.get("changed").is_none());
        let policy = event.delivery_policy();
        assert_eq!(policy.delivery, BackendEventDeliveryClass::Snapshot);
        assert_eq!(
            policy.backpressure,
            BackendEventBackpressurePolicy::ClientScopedSnapshot
        );
    }

    /// Issue #3755 AC-2: the final availability receipt is origin-client
    /// state and must survive outbound pressure like the pane snapshot itself.
    #[test]
    fn pane_sync_completion_has_client_scoped_snapshot_policy() {
        let policy =
            backend_event_policy("pane_sync_complete").expect("pane_sync_complete delivery policy");

        assert_eq!(policy.delivery, BackendEventDeliveryClass::Snapshot);
        assert_eq!(
            policy.backpressure,
            BackendEventBackpressurePolicy::ClientScopedSnapshot
        );
    }

    #[test]
    fn fleet_pane_inventory_request_is_distinct_from_legacy_listing() {
        serde_json::from_value::<FrontendEvent>(serde_json::json!({
            "kind": "list_fleet_panes"
        }))
        .expect("fleet inventory has a dedicated generation-aware request");
    }

    #[test]
    fn fleet_pane_close_request_requires_correlated_generation() {
        let request = serde_json::json!({
            "kind": "close_fleet_pane",
            "request_id": "84ef22cc-44ef-415d-b4c4-06a6d4cc7416",
            "id": "tab-1::agent-1",
            "session_id": "expected-session",
            "child_pid": 123,
            "child_started_at": 456
        });
        serde_json::from_value::<FrontendEvent>(request.clone())
            .expect("fleet close carries the observed Session and runtime generation");
        let mut stopped = request.clone();
        stopped["child_pid"] = serde_json::Value::Null;
        stopped["child_started_at"] = serde_json::Value::Null;
        serde_json::from_value::<FrontendEvent>(stopped)
            .expect("a stopped pane has an explicitly absent runtime generation");
        for field in ["request_id", "session_id"] {
            let mut incomplete = request.clone();
            incomplete.as_object_mut().unwrap().remove(field);
            assert!(
                serde_json::from_value::<FrontendEvent>(incomplete).is_err(),
                "fleet close requires {field}"
            );
        }
    }

    #[test]
    fn recover_restored_window_request_preserves_expected_session() {
        let value = serde_json::json!({
            "kind": "recover_restored_window",
            "id": "tab-1::agent-1",
            "session_id": "restored-session",
            "child_pid": 123,
            "child_started_at": 456
        });
        serde_json::from_value::<FrontendEvent>(value).expect("restored-window recovery request");
        assert!(
            serde_json::from_value::<FrontendEvent>(serde_json::json!({
                "kind": "recover_restored_window", "id": "tab-1::agent-1"
            }))
            .is_err(),
            "recovery requires an expected Session identity"
        );
    }

    #[test]
    fn pane_close_request_preserves_optional_correlation_for_agent_clients() {
        let correlated = serde_json::json!({
            "kind": "close_window",
            "id": "tab-1::agent-1",
            "request_id": "018f6f10-4e0e-7f5d-9c6f-5f7edaa557d2"
        });
        let event = serde_json::from_value::<FrontendEvent>(correlated).expect("close request");
        assert!(matches!(
            event,
            FrontendEvent::CloseWindow {
                id,
                request_id: Some(request_id),
            } if id == "tab-1::agent-1"
                && request_id == "018f6f10-4e0e-7f5d-9c6f-5f7edaa557d2"
        ));

        let legacy = serde_json::json!({
            "kind": "close_window",
            "id": "tab-1::agent-1"
        });
        let event =
            serde_json::from_value::<FrontendEvent>(legacy).expect("legacy browser close request");
        assert!(matches!(
            event,
            FrontendEvent::CloseWindow {
                id,
                request_id: None,
            } if id == "tab-1::agent-1"
        ));
    }

    #[test]
    fn pane_close_acceptance_is_explicitly_lossless() {
        let policy =
            backend_event_policy("pane_close_accepted").expect("pane_close_accepted policy");

        assert_eq!(policy.delivery, BackendEventDeliveryClass::Error);
        assert_eq!(
            policy.backpressure,
            BackendEventBackpressurePolicy::FailOpenError
        );
    }

    #[test]
    fn hook_center_request_defaults_to_read_only() {
        let event = serde_json::from_value::<FrontendEvent>(serde_json::json!({
            "kind": "get_hook_doctor", "request_id": 1935
        }))
        .expect("Hook Center accepts a project-scoped audit request");
        assert!(matches!(
            event,
            FrontendEvent::GetHookDoctor {
                request_id: 1935,
                repair: false
            }
        ));
        assert!(
            serde_json::from_value::<FrontendEvent>(serde_json::json!({
                "kind": "get_hook_doctor", "repair": true
            }))
            .is_err(),
            "a correlated request ID is required even for repair"
        );
    }

    #[test]
    fn frontend_event_startup_auto_resume_ready_ignores_legacy_bounds() {
        let event = serde_json::from_value::<FrontendEvent>(serde_json::json!({
            "kind": "startup_auto_resume_ready",
            "bounds": { "x": 8.0, "y": 16.0, "width": 1200.0, "height": 800.0 }
        }))
        .expect("deserialize startup auto-resume readiness");

        assert!(matches!(
            event,
            FrontendEvent::StartupAutoResumeReady {
                navigation_ms: None
            }
        ));
    }

    #[test]
    fn frontend_event_startup_auto_resume_ready_carries_navigation_time() {
        let event = serde_json::from_value::<FrontendEvent>(serde_json::json!({
            "kind": "startup_auto_resume_ready",
            "navigation_ms": 887.5
        }))
        .expect("deserialize startup auto-resume readiness");

        assert!(matches!(
            event,
            FrontendEvent::StartupAutoResumeReady {
                navigation_ms: Some(ms)
            } if ms == 887.5
        ));
    }

    #[test]
    fn branch_entries_serializes_explicit_phase_contract() {
        let event = BackendEvent::BranchEntries {
            id: "branches-1".to_string(),
            phase: BranchEntriesPhase::Inventory,
            entries: Vec::new(),
            load_id: 7,
        };

        let value = serde_json::to_value(&event).expect("serialize branch entries");
        assert_eq!(
            value.get("kind"),
            Some(&Value::String("branch_entries".to_string()))
        );
        assert_eq!(
            value.get("phase"),
            Some(&Value::String("inventory".to_string()))
        );
        // SPEC-2009 FR-067: load_id rides the wire so the frontend can drop a
        // stale (older) load delivered out of order after an evict/reconnect.
        assert_eq!(value.get("load_id"), Some(&Value::from(7u64)));
    }

    #[test]
    fn branch_entries_serializes_actual_merge_target_reference_contract() {
        let event = BackendEvent::BranchEntries {
            id: "branches-1".to_string(),
            phase: BranchEntriesPhase::Hydrated,
            entries: vec![BranchListEntry {
                name: "feature/demo".to_string(),
                scope: BranchScope::Local,
                is_head: false,
                upstream: Some("origin/feature/demo".to_string()),
                ahead: 0,
                behind: 0,
                last_commit_date: None,
                cleanup_ready: true,
                cleanup: BranchCleanupInfo {
                    availability: BranchCleanupAvailability::Safe,
                    execution_branch: Some("feature/demo".to_string()),
                    merge_target: Some(gwt_git::MergeTargetRef {
                        kind: gwt_git::MergeTarget::Develop,
                        reference: "origin/develop".to_string(),
                    }),
                    upstream: Some("origin/feature/demo".to_string()),
                    blocked_reason: None,
                    risks: vec![BranchCleanupRisk::RemoteTracking],
                },
                resume: BranchResumeInfo {
                    available: true,
                    reason: None,
                },
                start_work_eligibility: None,
            }],
            load_id: 0,
        };

        let value = serde_json::to_value(&event).expect("serialize branch entries");
        let cleanup = &value["entries"][0]["cleanup"]["merge_target"];
        assert_eq!(
            cleanup["kind"],
            Value::String("develop".to_string()),
            "expected merge target kind to remain machine-readable",
        );
        assert_eq!(
            cleanup["reference"],
            Value::String("origin/develop".to_string()),
            "expected branch entries payload to expose the actual merge target ref",
        );
    }

    #[test]
    fn branch_entries_resume_availability_serializes_and_defaults() {
        let legacy_entry = serde_json::from_value::<BranchListEntry>(serde_json::json!({
            "name": "feature/no-session",
            "scope": "local",
            "is_head": false,
            "upstream": null,
            "ahead": 0,
            "behind": 0,
            "last_commit_date": null,
            "cleanup_ready": false,
            "cleanup": {
                "availability": "blocked",
                "execution_branch": null,
                "merge_target": null,
                "upstream": null,
                "blocked_reason": "unknown",
                "risks": []
            }
        }))
        .expect("deserialize legacy branch entry without resume metadata");

        assert_eq!(
            legacy_entry.resume,
            BranchResumeInfo {
                available: false,
                reason: Some("No resumable session".to_string()),
            },
            "legacy branch entries should default to a disabled Resume action",
        );

        let event = BackendEvent::BranchEntries {
            id: "branches-1".to_string(),
            phase: BranchEntriesPhase::Hydrated,
            entries: vec![BranchListEntry {
                name: "feature/with-session".to_string(),
                scope: BranchScope::Local,
                is_head: false,
                upstream: None,
                ahead: 0,
                behind: 0,
                last_commit_date: None,
                cleanup_ready: false,
                cleanup: BranchCleanupInfo::default(),
                resume: BranchResumeInfo {
                    available: true,
                    reason: None,
                },
                start_work_eligibility: None,
            }],
            load_id: 0,
        };

        let value = serde_json::to_value(&event).expect("serialize branch entries");
        assert_eq!(
            value["entries"][0]["resume"]["available"],
            Value::Bool(true)
        );
        assert_eq!(value["entries"][0]["resume"]["reason"], Value::Null);
    }

    #[test]
    fn terminal_snapshot_serializes_explicit_kind_contract() {
        let event = BackendEvent::TerminalSnapshot {
            id: "tab-1::shell-1".to_string(),
            data_base64: "aGVsbG8=".to_string(),
        };

        let value = serde_json::to_value(&event).expect("serialize terminal snapshot");
        assert_eq!(
            value.get("kind"),
            Some(&Value::String("terminal_snapshot".to_string()))
        );
        assert_eq!(
            value.get("id"),
            Some(&Value::String("tab-1::shell-1".to_string()))
        );
        assert_eq!(
            value.get("data_base64"),
            Some(&Value::String("aGVsbG8=".to_string()))
        );
    }

    // SPEC-2359 W-17 (FR-398): the Resume started ack must be registered in
    // BACKEND_EVENT_POLICIES with an always-deliver class so the transport
    // can never drop it under queue pressure.
    #[test]
    fn workspace_resume_agent_started_policy_guarantees_delivery() {
        let policy = backend_event_policy("workspace_resume_agent_started")
            .expect("workspace_resume_agent_started registered in BACKEND_EVENT_POLICIES");
        assert_eq!(policy.delivery, BackendEventDeliveryClass::Error);
        assert_eq!(
            policy.backpressure,
            BackendEventBackpressurePolicy::FailOpenError
        );
    }

    #[test]
    fn workspace_resume_agent_wire_contract_echoes_operation_correlation() {
        let list_request: FrontendEvent = serde_json::from_value(serde_json::json!({
            "kind": "list_resumable_agents",
            "operation_id": "list-operation-1",
            "workspace_id": "workspace-1"
        }))
        .expect("deserialize correlated list request");
        assert!(matches!(
            list_request,
            FrontendEvent::ListResumableAgents { operation_id, .. }
                if operation_id == "list-operation-1"
        ));

        let list = serde_json::to_value(BackendEvent::WorkspaceResumableAgents {
            operation_id: "list-operation-1".to_string(),
            agents: Vec::new(),
            workspace_id: Some("workspace-1".to_string()),
        })
        .expect("serialize correlated list response");
        assert_eq!(list["operation_id"], "list-operation-1");

        let request: FrontendEvent = serde_json::from_value(serde_json::json!({
            "kind": "resume_workspace_agent",
            "operation_id": "resume-operation-1",
            "session_id": "session-1",
            "bounds": { "x": 0.0, "y": 0.0, "width": 800.0, "height": 600.0 }
        }))
        .expect("deserialize correlated Resume request");
        assert!(matches!(
            request,
            FrontendEvent::ResumeWorkspaceAgent { operation_id, .. }
                if operation_id == "resume-operation-1"
        ));

        let started = serde_json::to_value(BackendEvent::WorkspaceResumeAgentStarted {
            operation_id: "resume-operation-1".to_string(),
            session_id: "session-1".to_string(),
            branch: None,
        })
        .expect("serialize correlated Resume ack");
        assert_eq!(started["operation_id"], "resume-operation-1");
    }

    #[test]
    fn continue_work_wire_contract_carries_only_correlated_intent_and_typed_outcome() {
        let request = serde_json::json!({
            "kind": "continue_work",
            "operation_id": "continue-work-operation-1",
            "work_id": "work-session-opaque",
            "bounds": {
                "x": 12.0,
                "y": 24.0,
                "width": 960.0,
                "height": 640.0
            }
        });
        let parsed: FrontendEvent =
            serde_json::from_value(request).expect("parse Continue work request");
        assert!(matches!(
            parsed,
            FrontendEvent::ContinueWork {
                operation_id,
                work_id,
                ..
            } if operation_id == "continue-work-operation-1"
                && work_id == "work-session-opaque"
        ));

        let event = BackendEvent::ContinueWorkOutcome {
            operation_id: "continue-work-operation-1".to_string(),
            work_id: "work-session-opaque".to_string(),
            outcome: ContinueWorkOutcomeKind::ContinuedConversation,
            message: None,
            error_code: None,
            retryable: false,
        };
        let value = serde_json::to_value(event).expect("serialize Continue work outcome");
        assert_eq!(value["kind"], "continue_work_outcome");
        assert_eq!(value["operation_id"], "continue-work-operation-1");
        assert_eq!(value["work_id"], "work-session-opaque");
        assert_eq!(value["outcome"], "continued_conversation");
        assert_eq!(value["retryable"], false);
        for forbidden in [
            "session_id",
            "conversation_id",
            "generation_id",
            "binding_id",
            "host_route",
            "token",
        ] {
            assert!(
                value.get(forbidden).is_none(),
                "public outcome must not expose {forbidden}"
            );
        }
    }

    #[test]
    fn continue_work_outcome_policy_guarantees_delivery() {
        let policy = backend_event_policy("continue_work_outcome")
            .expect("continue_work_outcome registered in BACKEND_EVENT_POLICIES");
        assert_eq!(policy.delivery, BackendEventDeliveryClass::Error);
        assert_eq!(
            policy.backpressure,
            BackendEventBackpressurePolicy::FailOpenError
        );
    }

    #[test]
    fn backend_event_policy_classifies_high_risk_delivery_contract() {
        let terminal_output =
            backend_event_policy("terminal_output").expect("terminal_output policy");
        assert_eq!(terminal_output.kind, "terminal_output");
        assert_eq!(
            terminal_output.delivery,
            BackendEventDeliveryClass::Streamed
        );
        assert_eq!(
            terminal_output.backpressure,
            BackendEventBackpressurePolicy::PreserveOrder
        );

        let workspace_state =
            backend_event_policy("workspace_state").expect("workspace_state policy");
        assert_eq!(
            workspace_state.delivery,
            BackendEventDeliveryClass::IdempotentLatest
        );
        assert_eq!(
            workspace_state.backpressure,
            BackendEventBackpressurePolicy::LatestWins
        );
        assert!(workspace_state.coalesces_on_frontend());

        let projection = backend_event_policy("active_work_projection").expect("projection policy");
        assert_eq!(
            projection.delivery,
            BackendEventDeliveryClass::IdempotentLatest
        );
        assert_eq!(
            projection.backpressure,
            BackendEventBackpressurePolicy::LatestWins
        );

        let activity = backend_event_policy("local_agent_activity").expect("local activity policy");
        assert_eq!(activity.delivery, BackendEventDeliveryClass::Snapshot);
        assert_eq!(
            activity.backpressure,
            BackendEventBackpressurePolicy::PreserveOrder
        );
        assert!(!activity.coalesces_on_frontend());

        let runtime_health = backend_event_policy("runtime_health").expect("runtime_health policy");
        assert_eq!(
            runtime_health.delivery,
            BackendEventDeliveryClass::IdempotentLatest
        );
        assert_eq!(
            runtime_health.backpressure,
            BackendEventBackpressurePolicy::LatestWins
        );
        assert!(runtime_health.coalesces_on_frontend());

        let terminal_snapshot =
            backend_event_policy("terminal_snapshot").expect("terminal_snapshot policy");
        assert_eq!(
            terminal_snapshot.delivery,
            BackendEventDeliveryClass::Snapshot
        );
        assert_eq!(
            terminal_snapshot.backpressure,
            BackendEventBackpressurePolicy::ClientScopedSnapshot
        );
        assert!(!terminal_snapshot.coalesces_on_frontend());

        let runtime_hook_event =
            backend_event_policy("runtime_hook_event").expect("runtime_hook_event policy");
        assert_eq!(
            runtime_hook_event.delivery,
            BackendEventDeliveryClass::BestEffortDaemon
        );
        assert_eq!(
            runtime_hook_event.backpressure,
            BackendEventBackpressurePolicy::BestEffort
        );
    }

    #[test]
    fn frontend_coalescing_contract_matches_backend_latest_wins_policy() {
        let frontend_dispatcher = include_str!("../web/socket-receive-dispatcher.js");
        let coalesce_kinds_source = frontend_dispatcher
            .split_once("export const DEFAULT_COALESCE_KINDS")
            .and_then(|(_, suffix)| {
                suffix.split_once("export function createSocketReceiveDispatcher")
            })
            .map(|(source, _)| source)
            .expect("DEFAULT_COALESCE_KINDS source block");

        for policy in BACKEND_EVENT_POLICIES {
            assert_eq!(
                coalesce_kinds_source.contains(&format!("\"{}\"", policy.kind)),
                policy.coalesces_on_frontend(),
                "{} backend policy disagrees with DEFAULT_COALESCE_KINDS",
                policy.kind
            );
        }

        let event = BackendEvent::TerminalOutput {
            id: "tab-1::shell-1".to_string(),
            data_base64: "ZWNobw==".to_string(),
        };
        assert_eq!(event.delivery_policy().kind, "terminal_output");

        let refusal = BackendEvent::PmRestartRejected {
            project_key: "project".into(),
            message: "Restart request declined.".into(),
        };
        assert_eq!(
            refusal.delivery_policy().backpressure,
            BackendEventBackpressurePolicy::ClientScopedSnapshot
        );
        assert_eq!(
            serde_json::to_value(refusal).unwrap()["kind"],
            "pm_restart_rejected"
        );

        let repair = BackendEvent::PmRepair {
            project_key: "project".into(),
            state: Default::default(),
            error: None,
            saved: true,
        };
        assert_eq!(
            repair.delivery_policy().backpressure,
            BackendEventBackpressurePolicy::ClientScopedSnapshot
        );
    }

    /// Issue #7731: the first-run setup's requests and its reply on the wire.
    #[test]
    fn project_inspection_request_and_reply_keep_their_wire_shape() {
        let request: FrontendEvent = serde_json::from_value(serde_json::json!({
            "kind": "inspect_project", "request_id": "1", "repository": "example/app",
        }))
        .unwrap();
        assert!(matches!(
            request,
            FrontendEvent::InspectProject { path: None, repository: Some(name), .. } if name == "example/app"
        ));
        let reply = BackendEvent::ProjectInspected {
            request_id: "1".into(),
            inspection: Some(Box::default()),
            error: None,
            clone_parent: None,
            clone_exists: false,
            environments_chosen: false,
            runs: None,
            asks_trust: false,
        };
        assert_eq!(reply.delivery_policy().kind, "project_inspected");
        assert_eq!(
            serde_json::to_value(reply).unwrap(),
            serde_json::json!({ "kind": "project_inspected", "request_id": "1", "inspection": {} })
        );
    }

    #[test]
    fn setup_check_requests_and_reply_keep_their_wire_shape() {
        use crate::setup_checks::{CheckReason, CheckState, SetupCheck};
        let parse = |value| serde_json::from_value::<FrontendEvent>(value).unwrap();
        assert!(matches!(
            parse(serde_json::json!({ "kind": "get_setup_checks" })),
            FrontendEvent::GetSetupChecks
        ));
        assert!(matches!(
            parse(serde_json::json!({ "kind": "save_git_identity", "name": "Me", "email": "me@example.com" })),
            FrontendEvent::SaveGitIdentity { name, email } if name == "Me" && email == "me@example.com"
        ));
        assert!(matches!(
            parse(serde_json::json!({ "kind": "start_github_sign_in" })),
            FrontendEvent::StartGithubSignIn {
                add_permission: false
            }
        ));
        assert!(matches!(
            parse(serde_json::json!({ "kind": "start_tool_sign_in", "tool": "claude" })),
            FrontendEvent::StartToolSignIn { tool } if tool == "claude"
        ));
        assert!(matches!(
            parse(serde_json::json!({
                "kind": "start_first_run_setup",
                "crew": { "pm": { "name": "Mio" }, "agents": [{ "name": "Ren", "avatar": { "color": 2 } }] },
            })),
            FrontendEvent::StartFirstRunSetup { crew }
                if crew.pm.name == "Mio" && crew.agents[0].avatar.color == Some(2)
        ));
        let reply = BackendEvent::SetupChecks {
            checks: vec![SetupCheck {
                id: "github".into(),
                state: CheckState::Missing,
                reason: Some(CheckReason::PermissionNeeded),
                account: Some("octo".into()),
                email: None,
                missing: vec!["workflow".into()],
                install_command: None,
                needs_first: None,
                versions: None,
                found: Vec::new(),
                tool: None,
            }],
            can_continue: false,
        };
        assert_eq!(reply.delivery_policy().kind, "setup_checks");
        assert_eq!(
            serde_json::to_value(reply).unwrap(),
            serde_json::json!({
                "kind": "setup_checks",
                "can_continue": false,
                "checks": [{
                    "id": "github",
                    "state": "missing",
                    "reason": "permission_needed",
                    "account": "octo",
                    "missing": ["workflow"],
                }],
            })
        );
    }

    #[test]
    fn first_run_setup_requests_and_reply_keep_their_wire_shape() {
        let read: FrontendEvent =
            serde_json::from_value(serde_json::json!({ "kind": "get_first_run_setup" })).unwrap();
        assert!(matches!(
            read,
            FrontendEvent::GetFirstRunSetup { refresh: false }
        ));
        let recheck: FrontendEvent = serde_json::from_value(
            serde_json::json!({ "kind": "get_first_run_setup", "refresh": true }),
        )
        .unwrap();
        assert!(matches!(
            recheck,
            FrontendEvent::GetFirstRunSetup { refresh: true }
        ));
        let save: FrontendEvent = serde_json::from_value(
            serde_json::json!({ "kind": "save_first_run_setup", "pm_name": "Aoi" }),
        )
        .unwrap();
        assert!(matches!(
            save,
            FrontendEvent::SaveFirstRunSetup { pm_member_id: None, pm_name: Some(name) } if name == "Aoi"
        ));

        let event = BackendEvent::FirstRunSetup {
            view: Box::new(crate::first_run_setup::view(
                vec![crate::first_run_setup::SetupToolView {
                    name: "Claude Code 1".into(),
                    tool: "claude".into(),
                    installed: true,
                }],
                Vec::new(),
                None,
                false,
            )),
        };
        assert_eq!(event.delivery_policy().kind, "first_run_setup");
        let value = serde_json::to_value(&event).unwrap();
        assert_eq!(value["kind"], "first_run_setup");
        assert_eq!(value["view"]["needs_setup"], true);
        assert_eq!(value["view"]["pm"], serde_json::Value::Null);
        assert_eq!(value["view"]["tools"][0]["installed"], true);
        let refusal = BackendEvent::FirstRunSetupError {
            message: "Choose one Project Manager.".into(),
        };
        assert_eq!(refusal.delivery_policy().kind, "first_run_setup_error");
    }

    #[test]
    fn home_conversation_requests_name_a_project_and_never_a_session() {
        let load: FrontendEvent = serde_json::from_value(serde_json::json!({
            "kind": "load_home_conversation",
            "request_id": 3
        }))
        .expect("Home reads every open project's decisions with one request");
        assert!(matches!(
            load,
            FrontendEvent::LoadHomeConversation { request_id: 3, history, all_before: None, .. }
                if history.is_empty()
        ));
        let send: FrontendEvent = serde_json::from_value(serde_json::json!({
            "kind": "home_pm_send",
            "project_key": "0123456789abcdef",
            "text": "Approve it\r",
            "request_id": 4
        }))
        .expect("Home addresses a PM by its project");
        assert!(matches!(
            send,
            FrontendEvent::HomePmSend { ref project_key, request_id: 4, .. }
                if project_key == "0123456789abcdef"
        ));
    }

    #[test]
    fn home_conversation_carries_pm_identity_and_decisions() {
        use super::HomePmView;
        use crate::HomeProjectConversationView;
        let item: gwt_core::decision_queue::DecisionItem =
            serde_json::from_value(serde_json::json!({
                "id": "decision-1", "issue": 7742, "kind": "product", "target": "storage",
                "question": "Which storage?", "materials": "Both pass.", "status": "open",
                "created_at": gwt_core::timestamp::UtcTimestamp::now(),
            }))
            .expect("queue item");
        let view = HomeProjectConversationView::from_queue(
            "0123456789abcdef".to_string(),
            "Alpha".to_string(),
            true,
            Ok(gwt_core::decision_queue::QueueSnapshot {
                waiting_count: 1,
                items: vec![item],
                withdrawn: Vec::new(),
                answered: Vec::new(),
                ..Default::default()
            }),
        );
        let event = BackendEvent::HomeConversation {
            request_id: 3,
            pm: Some(Some(HomePmView {
                name: "Cedar".into(),
                avatar: crate::agent_names::AgentAvatar {
                    kind: crate::agent_names::AgentAvatarKind::Preset,
                    preset_id: Some("fox".into()),
                    image: None,
                    ..Default::default()
                },
            })),
            projects: vec![
                view,
                HomeProjectConversationView::from_queue(
                    "fedcba9876543210".to_string(),
                    "Beta".to_string(),
                    false,
                    Err("The decision queue is unreadable.".to_string()),
                ),
            ],
            all: None,
        };
        assert_eq!(event.delivery_policy().kind, "home_conversation");
        let value = serde_json::to_value(event).expect("serialize");
        assert_eq!(value["kind"], "home_conversation");
        assert_eq!(value["request_id"], 3);
        assert_eq!(value["pm"]["name"], "Cedar");
        assert_eq!(value["pm"]["avatar"]["preset_id"], "fox");
        let alpha = &value["projects"][0];
        assert_eq!(alpha["title"], "Alpha");
        assert_eq!(alpha["pm_available"], true);
        assert_eq!(alpha["decisions"].as_array().expect("decisions").len(), 1);
        assert_eq!(alpha["decisions"][0]["id"], "decision-1");
        assert_eq!(alpha["waiting_count"], 1);
        assert!(alpha.get("error").is_none());
        let beta = &value["projects"][1];
        assert_eq!(beta["pm_available"], false);
        assert_eq!(beta["decisions"].as_array().expect("decisions").len(), 0);
        assert_eq!(beta["waiting_count"], 0);
        assert_eq!(beta["error"], "The decision queue is unreadable.");
    }

    #[test]
    fn pm_conversation_request_addresses_a_window() {
        let request: FrontendEvent = serde_json::from_value(serde_json::json!({
            "kind": "load_pm_conversation",
            "id": "tab-1::pm"
        }))
        .expect("PM conversation is requested through the authenticated window");
        assert!(format!("{request:?}").contains("tab-1::pm"));
    }

    #[test]
    fn pm_conversation_sends_durable_text_without_host_html() {
        use crate::pm_conversation::{
            PmConversationAvailability, PmConversationMessage, PmConversationRole,
            PmConversationSnapshot,
        };
        let snapshot = PmConversationSnapshot {
            conversation_id: Some("conversation".to_owned()),
            availability: PmConversationAvailability::Ready,
            messages: vec![
                PmConversationMessage {
                    id: "u1".to_owned(),
                    role: PmConversationRole::User,
                    text: "# not a heading <b>raw</b>".to_owned(),
                    timestamp: None,
                    source_key: Some("b".repeat(64)),
                    author: None,
                },
                PmConversationMessage {
                    id: "a1".to_owned(),
                    role: PmConversationRole::Assistant,
                    text: "# Plan\n\n- **one** `code`\n\n1. ordered\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n```sh\ncargo test\n```\n\n<script>alert(1)</script>".to_owned(),
                    timestamp: None,
                    source_key: None,
                    author: None,
                },
            ],
            detail: None,
        };
        let value = serde_json::to_value(BackendEvent::PmConversation {
            id: "pm".to_owned(),
            session_id: Some("session".to_owned()),
            snapshot: snapshot.clone(),
        })
        .unwrap();
        let messages = value["snapshot"]["messages"].as_array().unwrap();
        assert_eq!(messages[0]["text"], snapshot.messages[0].text);
        assert_eq!(messages[0]["source_key"], "b".repeat(64));
        assert!(messages[0].get("text_html").is_none());
        assert_eq!(messages[1]["text"], snapshot.messages[1].text);
        assert!(messages[1].get("source_key").is_none());
        // SPEC #5016 AC-019: the host sends durable text and typed nodes, never
        // render-only HTML assembled for a view.
        assert!(messages[1].get("text_html").is_none());
        assert_eq!(value["snapshot"], serde_json::to_value(&snapshot).unwrap());
        let page = crate::pm_conversation::HomeConversationPage {
            latest: snapshot.clone(),
            older_messages: snapshot.messages.clone(),
            has_older: false,
            work: Vec::new(),
            asking: None,
        };
        let home = serde_json::to_value(page).unwrap();
        for rows in [
            &value["snapshot"]["messages"],
            &home["messages"],
            &home["older_messages"],
        ] {
            assert!(rows[0].get("text_tree").is_none());
            let tree = &rows[1]["text_tree"];
            assert_eq!(tree[0]["type"], "heading");
            let list = &tree[1]["items"][0]["children"][0]["children"];
            assert_eq!(list[0]["type"], "strong");
            assert_eq!(list[2]["type"], "code");
            assert_eq!(tree[2]["ordered"], true);
            assert_eq!(tree[3]["type"], "table");
            assert_eq!(tree[4]["type"], "code_block");
            assert_eq!(tree[5]["children"][0]["type"], "text");
        }
        assert_eq!(value["snapshot"]["availability"], "ready");
    }

    #[test]
    fn workspace_execution_diagnosis_serializes_and_legacy_container_remains_compatible() {
        let legacy: super::WorkspaceExecutionContainerView =
            serde_json::from_value(serde_json::json!({
                "branch": "work/3393",
                "worktree_path": "/repo/work/3393",
                "pr_number": null,
                "pr_url": null,
                "pr_state": null
            }))
            .expect("deserialize legacy execution container");
        assert_eq!(legacy.diagnosis, None);

        let diagnosed: super::WorkspaceExecutionContainerView =
            serde_json::from_value(serde_json::json!({
                "branch": "work/3393",
                "worktree_path": "/repo/work/3393",
                "pr_number": null,
                "pr_url": null,
                "pr_state": null,
                "diagnosis": {
                    "ecr_status": "blocked",
                    "owner_kind": "spec",
                    "owner_number": 3393,
                    "blocked_reason": "verification evidence is stale",
                    "missing_verification": "user confirmation",
                    "generation_id": "generation-2",
                    "binding_state": "stale",
                    "binding_cause": "current_session_not_authorized",
                    "verification_state": "stale_fingerprint",
                    "settlement": {"blocked": "missing_upstream"},
                    "settlement_severity": "warning",
                    "settlement_obligation_open": true,
                    "open_obligations": ["user_verification"],
                    "available_recoveries": ["verify.run", "execution.reopen"],
                    "warnings": ["Host status is temporarily unavailable"]
                }
            }))
            .expect("deserialize diagnosed execution container");

        let diagnosis = diagnosed.diagnosis.expect("diagnosis");
        assert_eq!(diagnosis.ecr_status, "blocked");
        assert_eq!(diagnosis.binding_state, "stale");
        assert_eq!(diagnosis.settlement_severity, "warning");
        assert_eq!(
            diagnosis.available_recoveries,
            vec!["verify.run", "execution.reopen"]
        );

        let serialized = serde_json::to_value(diagnosis).expect("serialize diagnosis");
        assert_eq!(
            serialized["blocked_reason"],
            "verification evidence is stale"
        );
        assert_eq!(serialized["verification_state"], "stale_fingerprint");
        assert_eq!(serialized["settlement_severity"], "warning");
    }

    #[test]
    fn active_work_projection_uses_distinct_wire_event_from_canvas_workspace_state() {
        let event = BackendEvent::ActiveWorkProjection {
            projection: Box::new(super::ActiveWorkProjectionView {
                board_predecessors: Default::default(),
                id: "work-1".to_string(),
                title: "Implement Start Work".to_string(),
                status_category: "active".to_string(),
                status_text: "Launching from Project Bar".to_string(),
                summary: Some("Launching from Project Bar".to_string()),
                progress_summary: Some(
                    "Created the workspace and started launch validation.".to_string(),
                ),
                owner: Some("SPEC-2359".to_string()),
                next_action: Some("Run launch tests".to_string()),
                active_agents: 1,
                blocked_agents: 0,
                branch: Some("work/20260504-1200".to_string()),
                worktree_path: Some("/tmp/repo/work/20260504-1200".to_string()),
                pr_number: Some(2538),
                pr_url: Some("https://github.com/akiojin/gwt/pull/2538".to_string()),
                pr_state: Some("OPEN".to_string()),
                pr_created_at: Some("2026-05-07T08:20:00+00:00".to_string()),
                board_refs: vec!["board-1".to_string()],
                journal_entries: vec![super::WorkspaceJournalEntryView {
                    id: "journal-1".to_string(),
                    updated_at: "2026-05-04T12:01:00Z".to_string(),
                    title: Some("Implement Start Work".to_string()),
                    status_category: Some("active".to_string()),
                    status_text: Some("Launching from Project Bar".to_string()),
                    summary: Some("Launching from Project Bar".to_string()),
                    progress_summary: Some(
                        "Created the workspace and started launch validation.".to_string(),
                    ),
                    owner: Some("SPEC-2359".to_string()),
                    next_action: Some("Run launch tests".to_string()),
                    agent_session_id: Some("session-1".to_string()),
                    agent_current_focus: Some("Run launch tests".to_string()),
                    agent_title_summary: Some("Launch tests".to_string()),
                }],
                works: Vec::new(),
                cleanup_candidate: Some(super::ActiveWorkCleanupCandidateView {
                    branch: "work/20260504-1200".to_string(),
                    worktree_path: Some("/tmp/repo/work/20260504-1200".to_string()),
                    reason: "workspace_done".to_string(),
                    default_delete_remote: false,
                    remote_delete_available: true,
                }),
                managed_hook_health: None,
                local_agent_activity: None,
                active_work_count: 1,
                active_works: vec![super::ActiveWorkItemView {
                    linked_issue_numbers: Vec::new(),
                    id: "work-1".to_string(),
                    title: "Implement Start Work".to_string(),
                    status_category: "active".to_string(),
                    status_text: "Launching from Project Bar".to_string(),
                    summary: Some("Launching from Project Bar".to_string()),
                    progress_summary: Some(
                        "Created the workspace and started launch validation.".to_string(),
                    ),
                    work_summary: Some("Implement Start Work".to_string()),
                    owner: Some("SPEC-2359".to_string()),
                    next_action: Some("Run launch tests".to_string()),
                    active_agents: 1,
                    blocked_agents: 0,
                    branch: Some("work/20260504-1200".to_string()),
                    worktree_path: Some("/tmp/repo/work/20260504-1200".to_string()),
                    managed_hook_health: None,
                    pr_number: Some(2538),
                    pr_url: Some("https://github.com/akiojin/gwt/pull/2538".to_string()),
                    pr_state: Some("OPEN".to_string()),
                    board_refs: vec!["board-1".to_string()].into(),
                    agents: Vec::new(),
                    works: Vec::new(),
                    lifecycle_state: "active".to_string(),
                    closed_at: None,
                    session_agent_total: 0,
                    merged_into_base: false,
                    workspace_key: None,
                    remote_only: false,
                    done_equivalent: false,
                    cleanup_candidate: None,
                    cleanup_blocked_reason: None,
                    updated_at: "2026-01-01T00:00:00Z".to_string(),
                }],
                agents: vec![super::ActiveWorkAgentView {
                    stuck: None,
                    session_id: "session-1".to_string(),
                    window_id: Some("tab-1::agent-1".to_string()),
                    agent_color: None,
                    agent_id: "codex".to_string(),
                    display_name: "Codex".to_string(),
                    agent_name: None,
                    affiliation_status: "assigned".to_string(),
                    workspace_id: Some("work-1".to_string()),
                    status_category: "active".to_string(),
                    current_focus: Some("Run launch tests".to_string()),
                    title_summary: Some("Launch tests".to_string()),
                    branch: Some("work/20260504-1200".to_string()),
                    worktree_path: Some("/tmp/repo/work/20260504-1200".to_string()),
                    last_board_entry_id: Some("board-1".to_string()),
                    last_board_entry_kind: Some("handoff".to_string()),
                    coordination_scope: Some("SPEC-2359 / start-work".to_string()),
                    updated_at: "2026-05-04T12:00:00Z".to_string(),
                    sessions: Vec::new(),
                }],
                unassigned_agents: Vec::new(),
            }),
        };

        let value = serde_json::to_value(&event).expect("serialize active work projection");

        let mut legacy_agent = value.pointer("/projection/agents/0").unwrap().clone();
        legacy_agent.as_object_mut().unwrap().remove("agent_name");
        let legacy: super::ActiveWorkAgentView = serde_json::from_value(legacy_agent.clone())
            .expect("legacy Active Work agent without an assigned name");
        assert!(serde_json::to_value(legacy).unwrap()["agent_name"].is_null());
        let mut named_agent = legacy_agent;
        named_agent["agent_name"] = Value::String("Aster".to_string());
        let named: super::ActiveWorkAgentView =
            serde_json::from_value(named_agent).expect("named Active Work agent");
        assert_eq!(serde_json::to_value(named).unwrap()["agent_name"], "Aster");

        assert_eq!(
            value.get("kind"),
            Some(&Value::String("active_work_projection".to_string())),
            "active work projection must not reuse canvas workspace_state"
        );
        assert_eq!(
            value
                .pointer("/projection/agents/0/display_name")
                .and_then(Value::as_str),
            Some("Codex"),
            "active work projection must expose per-agent summaries for Work UI"
        );
        assert!(value.pointer("/projection/works").is_some());
        assert!(value.pointer("/projection/workspaces").is_none());
        assert_eq!(
            value
                .pointer("/projection/agents/0/last_board_entry_id")
                .and_then(Value::as_str),
            Some("board-1")
        );
        assert_eq!(
            value
                .pointer("/projection/agents/0/last_board_entry_kind")
                .and_then(Value::as_str),
            Some("handoff")
        );
        assert_eq!(
            value
                .pointer("/projection/agents/0/coordination_scope")
                .and_then(Value::as_str),
            Some("SPEC-2359 / start-work")
        );
        assert_eq!(
            value.pointer("/projection/pr_url").and_then(Value::as_str),
            Some("https://github.com/akiojin/gwt/pull/2538")
        );
        assert_eq!(
            value
                .pointer("/projection/pr_state")
                .and_then(Value::as_str),
            Some("OPEN")
        );
        assert_eq!(
            value
                .pointer("/projection/journal_entries/0/summary")
                .and_then(Value::as_str),
            Some("Launching from Project Bar"),
            "Work Overview should receive recent summary journal entries without replaying Board history"
        );
        assert_eq!(
            value
                .pointer("/projection/cleanup_candidate/default_delete_remote")
                .and_then(Value::as_bool),
            Some(false),
            "Work cleanup must default to local-only deletion"
        );
        let BackendEvent::ActiveWorkProjection { mut projection } = event else {
            unreachable!("constructed full projection")
        };
        assert!(
            serde_json::to_value(&projection)
                .unwrap()
                .get("local_agent_activity")
                .is_none(),
            "non-observing producers omit the census"
        );
        projection.local_agent_activity = Some(
            serde_json::from_value(serde_json::json!({
                "project_key": "0123456789abcdef",
                "host_id": "123:unknown",
                "observed_at": "2026-10-24T00:00:00Z",
                "agents": null
            }))
            .expect("an Unknown observation retains its metadata"),
        );
        let unknown = serde_json::to_value(&projection).unwrap();
        assert_eq!(
            unknown.pointer("/local_agent_activity/agents"),
            Some(&Value::Null)
        );
        assert_eq!(
            unknown
                .pointer("/local_agent_activity/host_id")
                .and_then(Value::as_str),
            Some("123:unknown")
        );
        projection.local_agent_activity = Some(
            serde_json::from_value(serde_json::json!({
                "project_key": "0123456789abcdef",
                "host_id": "123:456",
                "observed_at": "2026-10-24T00:00:01Z",
                "agents": []
            }))
            .expect("an observed zero remains distinct from Unknown"),
        );
        let zero = serde_json::to_value(&projection).unwrap();
        assert_eq!(
            zero.pointer("/local_agent_activity/agents"),
            Some(&serde_json::json!([]))
        );
        let patch = serde_json::to_value(BackendEvent::ActiveWorkProjectionPatch { projection })
            .expect("serialize bounded active work projection patch");
        assert_eq!(
            patch.get("kind"),
            Some(&Value::String("active_work_projection_patch".to_string())),
            "bounded lifecycle updates need merge semantics on the frontend"
        );
    }

    // SPEC-3245 Stage E: the Intake-only product route is retired. Legacy
    // frontend bundles must not be able to reopen it through the wire protocol.
    #[test]
    fn frontend_event_rejects_legacy_open_intake_session_command() {
        let event = serde_json::from_value::<FrontendEvent>(serde_json::json!({
            "kind": "open_intake_session"
        }));

        assert!(
            event.is_err(),
            "legacy open_intake_session payload must be rejected"
        );
    }

    #[test]
    fn remote_start_work_branches_wire_contract_is_stable() {
        // SPEC-2359 US-83: the Workspace "Open a branch…" picker depends on
        // these exact wire `kind` strings, so lock them.
        let request: FrontendEvent = serde_json::from_value(serde_json::json!({
            "kind": "request_remote_start_work_branches",
            "id": "tab-1::work-1",
        }))
        .expect("deserialize request_remote_start_work_branches");
        assert!(matches!(
            request,
            FrontendEvent::RequestRemoteStartWorkBranches { id } if id == "tab-1::work-1"
        ));

        let value = serde_json::to_value(BackendEvent::RemoteStartWorkBranches {
            id: "tab-1::work-1".to_string(),
            branches: vec!["origin/feature-foo".to_string()],
        })
        .expect("serialize RemoteStartWorkBranches");
        assert_eq!(
            value.pointer("/kind").and_then(Value::as_str),
            Some("remote_start_work_branches")
        );
        assert_eq!(
            value.pointer("/branches/0").and_then(Value::as_str),
            Some("origin/feature-foo")
        );
    }

    #[test]
    fn frontend_event_accepts_agent_kanban_launch_wizard_command() {
        let event: FrontendEvent = serde_json::from_value(serde_json::json!({
            "kind": "open_agent_kanban_launch_wizard",
            "board_id": "tab-1::agent-kanban-1",
            "lane_id": "active",
        }))
        .expect("deserialize open_agent_kanban_launch_wizard");

        assert!(matches!(
            event,
            FrontendEvent::OpenAgentKanbanLaunchWizard {
                ref board_id,
                lane_id: crate::AgentKanbanLane::Active,
            } if board_id == "tab-1::agent-kanban-1"
        ));
    }

    // SPEC-2785 US-1 AS-1 / FR-C: frontend → backend WS payload contract for
    // opening the server URL in the OS default browser.
    #[test]
    fn frontend_event_accepts_open_server_url() {
        let event: FrontendEvent = serde_json::from_value(serde_json::json!({
            "kind": "open_server_url",
            "url": "http://127.0.0.1:54321/"
        }))
        .expect("deserialize open_server_url");

        assert!(matches!(
            event,
            FrontendEvent::OpenServerUrl { ref url } if url == "http://127.0.0.1:54321/"
        ));
    }

    #[test]
    fn frontend_event_accepts_project_index_full_refresh_request() {
        let event: FrontendEvent = serde_json::from_value(serde_json::json!({
            "kind": "refresh_index_status",
            "project_root": "/repo/worktree"
        }))
        .expect("deserialize refresh_index_status");

        assert!(matches!(
            event,
            FrontendEvent::RefreshIndexStatus { project_root }
                if project_root == "/repo/worktree"
        ));
    }

    #[test]
    fn frontend_event_accepts_project_roster_actions() {
        for action in [
            serde_json::json!({"kind":"read"}),
            serde_json::json!({"kind":"add"}),
            serde_json::json!({"kind":"rename","member_id":"member-1","name":"Maple"}),
            serde_json::json!({"kind":"move","member_id":"member-1","direction":"up"}),
            serde_json::json!({"kind":"move","member_id":"member-1","direction":"down"}),
            serde_json::json!({"kind":"remove","member_id":"member-1"}),
            serde_json::json!({"kind":"set_traits","member_id":"member-1","traits":{}}),
            serde_json::json!({"kind":"set_traits","member_id":"member-1","traits":{
                "reasoning_level":"max","speed":"fastest","personality":"Verify before changing."
            }}),
            serde_json::json!({"kind":"set_avatar","member_id":"member-1","avatar":{"kind":"default"}}),
            serde_json::json!({"kind":"set_avatar","member_id":"member-1","avatar":{
                "kind":"preset","preset_id":"fox"
            }}),
            serde_json::json!({"kind":"set_avatar","member_id":"member-1","avatar":{
                "kind":"upload","image":"data:image/png;base64,iVBORw0KGgo="
            }}),
        ] {
            let parsed = serde_json::from_value::<FrontendEvent>(serde_json::json!({
                "kind":"agent_roster", "action":action, "expected_revision":3
            }));
            assert!(parsed.is_ok(), "roster action was rejected: {parsed:?}");
        }
        for kind in ["rest", "activate"] {
            let parsed = serde_json::from_value::<FrontendEvent>(serde_json::json!({
                "kind":"agent_roster", "action":{"kind":kind,"member_id":"member-1"}
            }));
            assert!(
                parsed.is_err(),
                "removed roster action was accepted: {parsed:?}"
            );
        }
        let event: FrontendEvent = serde_json::from_value(serde_json::json!({
            "kind":"agent_roster", "action":{"kind":"read"}, "request_id":"name-write-1"
        }))
        .unwrap();
        assert!(
            matches!(event, FrontendEvent::AgentRoster { request_id: Some(id), .. } if id == "name-write-1")
        );
    }

    #[test]
    fn agent_roster_accepts_lossless_decimal_revision_and_rejects_unsafe_numbers() {
        let payload = serde_json::json!({
            "kind": "agent_roster", "action": {"kind": "read"},
            "expected_revision": u64::MAX.to_string(),
        });
        let event: FrontendEvent = serde_json::from_value(payload).unwrap();
        assert!(matches!(
            event,
            FrontendEvent::AgentRoster {
                expected_revision: Some(u64::MAX),
                ..
            }
        ));
        for revision in [
            serde_json::json!(9_007_199_254_740_992_u64),
            serde_json::json!("01"),
            serde_json::json!(" 1"),
        ] {
            assert!(serde_json::from_value::<FrontendEvent>(serde_json::json!({
                "kind": "agent_roster", "action": {"kind": "read"}, "expected_revision": revision,
            }))
            .is_err());
        }
    }

    #[test]
    fn frontend_event_accepts_index_search_request() {
        let event: FrontendEvent = serde_json::from_value(serde_json::json!({
            "kind": "search_project_index",
            "id": "tab-1:index-1",
            "query": "Board semantic search",
            "request_id": 42,
            "scopes": ["issues", "specs", "board", "files", "files-docs", "memory", "discussions"],
            "worktree_hash": "wt-a",
            "match_mode": "all_terms"
        }))
        .expect("deserialize search_project_index");

        assert!(matches!(
            event,
            FrontendEvent::SearchProjectIndex {
                id,
                query,
                request_id: 42,
                scopes,
                worktree_hash,
                match_mode
            } if id == "tab-1:index-1"
                && query == "Board semantic search"
                && scopes.contains(&IndexSearchScope::Board)
                && scopes.contains(&IndexSearchScope::Discussions)
                && scopes.contains(&IndexSearchScope::FilesDocs)
                && worktree_hash.as_deref() == Some("wt-a")
                && match_mode == IndexSearchMatchMode::AllTerms
        ));
    }

    #[test]
    fn index_search_request_defaults_to_semantic_match_mode() {
        let event: FrontendEvent = serde_json::from_value(serde_json::json!({
            "kind": "search_project_index",
            "id": "tab-1:index-1",
            "query": "Board semantic search",
            "request_id": 42,
            "scopes": ["board"]
        }))
        .expect("deserialize search_project_index");

        assert!(matches!(
            event,
            FrontendEvent::SearchProjectIndex {
                match_mode: IndexSearchMatchMode::Semantic,
                ..
            }
        ));
    }

    #[test]
    fn works_scope_serde_roundtrip() {
        // SPEC-2359 US-80: the `works` semantic scope must round-trip as "works".
        let scope: IndexSearchScope =
            serde_json::from_value(serde_json::json!("works")).expect("deserialize works scope");
        assert_eq!(scope, IndexSearchScope::Works);
        assert_eq!(IndexSearchScope::Works.as_str(), "works");
        assert_eq!(
            serde_json::to_value(IndexSearchScope::Works).unwrap(),
            serde_json::json!("works")
        );
    }

    #[test]
    fn request_work_advisory_deserializes_from_frontend() {
        // SPEC-2359 US-80: the intake prompt sends a debounced advisory query.
        let event: FrontendEvent = serde_json::from_value(serde_json::json!({
            "kind": "request_work_advisory",
            "id": "wizard-1",
            "query": "fix login auth bug",
            "request_id": 7
        }))
        .expect("deserialize request_work_advisory");
        assert!(matches!(
            event,
            FrontendEvent::RequestWorkAdvisory { request_id: 7, .. }
        ));
    }

    #[test]
    fn work_advisory_result_omits_empty_results() {
        // SPEC-2359 AS-2: "no strong match" => empty advisory, results omitted.
        let event = BackendEvent::WorkAdvisoryResult {
            id: "wizard-1".to_string(),
            query: "novel work".to_string(),
            request_id: 7,
            results: Vec::new(),
        };
        let value = serde_json::to_value(&event).unwrap();
        assert_eq!(value["kind"], "work_advisory_result");
        assert!(value.get("results").is_none());
    }

    #[test]
    fn work_search_target_serde_roundtrip() {
        // SPEC-2359 US-80: advisory results locate a prior Work by work_id.
        let target = IndexSearchTarget::Work {
            work_id: "work-feature-auth-abc123".to_string(),
            issue_number: Some(2359),
        };
        let value = serde_json::to_value(&target).unwrap();
        assert_eq!(value["kind"], "work");
        assert_eq!(value["work_id"], "work-feature-auth-abc123");
        assert_eq!(value["issue_number"], 2359);
        let parsed: IndexSearchTarget = serde_json::from_value(value).unwrap();
        assert_eq!(parsed, target);
    }

    #[test]
    fn backend_event_serializes_index_search_results_contract() {
        let event = BackendEvent::ProjectIndexSearchResults {
            id: "tab-1:index-1".to_string(),
            query: "Board semantic search".to_string(),
            request_id: 42,
            results: vec![IndexSearchResult {
                scope: IndexSearchScope::Board,
                title: "Board search".to_string(),
                subtitle: "status · Codex".to_string(),
                preview: "Board discussion history".to_string(),
                distance: Some(0.1234),
                match_mode: Some(IndexSearchMatchMode::AllTerms),
                matched_terms: vec!["Board".to_string(), "search".to_string()],
                missing_terms: Vec::new(),
                excerpt: None,
                target: IndexSearchTarget::Board {
                    entry_id: "board-1".to_string(),
                },
            }],
            suggestions: vec![IndexSearchResult {
                scope: IndexSearchScope::Board,
                title: "Board suggestion".to_string(),
                subtitle: "status · Codex".to_string(),
                preview: "Board history".to_string(),
                distance: Some(0.2234),
                match_mode: Some(IndexSearchMatchMode::AllTerms),
                matched_terms: vec!["Board".to_string()],
                missing_terms: vec!["search".to_string()],
                excerpt: None,
                target: IndexSearchTarget::Board {
                    entry_id: "board-2".to_string(),
                },
            }],
            unavailable_scopes: vec!["files".to_string()],
        };

        let value = serde_json::to_value(&event).expect("serialize event");
        assert_eq!(value["kind"], "project_index_search_results");
        assert_eq!(value["unavailable_scopes"][0], "files");
        assert_eq!(value["results"][0]["scope"], "board");
        assert_eq!(value["results"][0]["match_mode"], "all_terms");
        assert_eq!(value["results"][0]["matched_terms"][0], "Board");
        assert_eq!(value["results"][0]["target"]["kind"], "board");
        assert_eq!(value["results"][0]["target"]["entry_id"], "board-1");
        assert_eq!(value["suggestions"][0]["missing_terms"][0], "search");
    }

    #[test]
    fn frontend_event_accepts_github_project_clone_commands() {
        let parent: FrontendEvent = serde_json::from_value(serde_json::json!({
            "kind": "select_clone_project_parent"
        }))
        .expect("deserialize parent picker event");
        assert!(matches!(parent, FrontendEvent::SelectCloneProjectParent));

        let search: FrontendEvent = serde_json::from_value(serde_json::json!({
            "kind": "github_repository_search",
            "query": "akiojin/gwt"
        }))
        .expect("deserialize repository search event");
        assert!(matches!(
            search,
            FrontendEvent::GithubRepositorySearch { query } if query == "akiojin/gwt"
        ));

        let clone: FrontendEvent = serde_json::from_value(serde_json::json!({
            "kind": "clone_project_start",
            "url": "https://github.com/akiojin/gwt.git",
            "parent_path": "/tmp/projects"
        }))
        .expect("deserialize clone start event");
        assert!(matches!(
            clone,
            FrontendEvent::CloneProjectStart { url, parent_path, .. }
                if url == "https://github.com/akiojin/gwt.git"
                    && parent_path == "/tmp/projects"
        ));
    }

    #[test]
    fn clone_project_backend_events_use_distinct_wire_contract() {
        let results = BackendEvent::GithubRepositorySearchResults {
            query: "gwt".to_string(),
            repositories: vec![super::GitHubRepositorySearchResultView {
                full_name: "akiojin/gwt".to_string(),
                description: Some("Git Worktree Manager".to_string()),
                url: "https://github.com/akiojin/gwt".to_string(),
                default_branch: Some("develop".to_string()),
                visibility: Some("public".to_string()),
                updated_at: Some("2026-05-13T00:00:00Z".to_string()),
                project_key: None,
                open: false,
            }],
        };
        let value = serde_json::to_value(results).expect("serialize search results");
        assert_eq!(
            value.get("kind"),
            Some(&Value::String(
                "github_repository_search_results".to_string()
            ))
        );
        assert_eq!(
            value
                .pointer("/repositories/0/full_name")
                .and_then(Value::as_str),
            Some("akiojin/gwt")
        );

        let error = BackendEvent::CloneProjectError {
            message: "target already exists".to_string(),
            existing_project_key: None,
        };
        let value = serde_json::to_value(error).expect("serialize clone error");
        assert_eq!(
            value.get("kind"),
            Some(&Value::String("clone_project_error".to_string()))
        );
        assert_eq!(
            value.get("message").and_then(Value::as_str),
            Some("target already exists")
        );
    }

    #[test]
    fn launch_wizard_open_error_serializes_modal_error_contract() {
        let event = BackendEvent::LaunchWizardOpenError {
            title: "Start Work".to_string(),
            message: "Default base branch not found".to_string(),
        };

        let value = serde_json::to_value(&event).expect("serialize launch wizard open error");

        assert_eq!(
            value.get("kind"),
            Some(&Value::String("launch_wizard_open_error".to_string()))
        );
        assert_eq!(
            value.get("title"),
            Some(&Value::String("Start Work".to_string()))
        );
        assert_eq!(
            value.get("message"),
            Some(&Value::String("Default base branch not found".to_string()))
        );
    }

    #[test]
    fn frontend_event_accepts_workspace_resume_sources() {
        let current: FrontendEvent = serde_json::from_value(serde_json::json!({
            "kind": "resume_workspace",
            "source": "current"
        }))
        .expect("deserialize current workspace resume");

        assert!(matches!(
            current,
            FrontendEvent::ResumeWorkspace {
                source: super::WorkspaceResumeSource::Current,
                journal_id: None,
            }
        ));

        let journal: FrontendEvent = serde_json::from_value(serde_json::json!({
            "kind": "resume_workspace",
            "source": "journal",
            "journal_id": "journal-1"
        }))
        .expect("deserialize journal workspace resume");

        assert!(matches!(
            journal,
            FrontendEvent::ResumeWorkspace {
                source: super::WorkspaceResumeSource::Journal,
                journal_id: Some(id),
            } if id == "journal-1"
        ));
    }

    #[test]
    fn frontend_event_accepts_terminal_image_paste_payload() {
        let event: FrontendEvent = serde_json::from_value(serde_json::json!({
            "kind": "paste_image",
            "id": "tab-1::agent-1",
            "data_base64": "cG5nLWJ5dGVz",
            "mime_type": "image/png",
            "filename": "screenshot.png"
        }))
        .expect("deserialize image paste event");

        assert!(
            matches!(
                event,
                FrontendEvent::PasteImage {
                    id,
                    data_base64,
                    mime_type,
                    filename: Some(filename),
                } if id == "tab-1::agent-1"
                    && data_base64 == "cG5nLWJ5dGVz"
                    && mime_type == "image/png"
                    && filename == "screenshot.png"
            ),
            "image paste must expose window id, payload, MIME type, and optional filename"
        );
    }

    #[test]
    fn frontend_event_accepts_terminal_image_paste_without_filename() {
        let event: FrontendEvent = serde_json::from_value(serde_json::json!({
            "kind": "paste_image",
            "id": "tab-1::agent-1",
            "data_base64": "d2VicC1ieXRlcw==",
            "mime_type": "image/webp"
        }))
        .expect("deserialize image paste event without filename");

        assert!(
            matches!(event, FrontendEvent::PasteImage { filename: None, .. }),
            "clipboard images may not have a source filename"
        );
    }

    #[test]
    fn frontend_event_accepts_uploaded_terminal_image_paste_payload() {
        let event: FrontendEvent = serde_json::from_value(serde_json::json!({
            "kind": "paste_image_uploaded",
            "id": "tab-1::agent-1",
            "operation_id": "attachment-op-1",
            "upload_id": "upload-1",
            "mime_type": "image/png",
            "filename": "screenshot.png",
            "size": 12
        }))
        .expect("deserialize uploaded image paste event");

        assert!(
            matches!(
                event,
                FrontendEvent::PasteImageUploaded {
                    id,
                    operation_id: Some(operation_id),
                    upload_id,
                    mime_type,
                    filename: Some(filename),
                    size,
                    ..
                } if id == "tab-1::agent-1"
                    && operation_id == "attachment-op-1"
                    && upload_id == "upload-1"
                    && mime_type == "image/png"
                    && filename == "screenshot.png"
                    && size == 12
            ),
            "uploaded image paste must expose operation id, upload id, and image metadata"
        );
    }

    #[test]
    fn frontend_event_accepts_uploaded_terminal_image_paste_without_operation_id() {
        let event: FrontendEvent = serde_json::from_value(serde_json::json!({
            "kind": "paste_image_uploaded",
            "id": "tab-1::agent-1",
            "upload_id": "upload-1",
            "mime_type": "image/png",
            "filename": "screenshot.png",
            "size": 12
        }))
        .expect("deserialize legacy uploaded image paste event");

        assert!(
            matches!(
                event,
                FrontendEvent::PasteImageUploaded {
                    operation_id: None,
                    ..
                }
            ),
            "legacy uploaded image paste events must remain accepted"
        );
    }

    #[test]
    fn frontend_event_accepts_terminal_file_attachment_paths() {
        let event: FrontendEvent = serde_json::from_value(serde_json::json!({
            "kind": "attach_files",
            "id": "tab-1::agent-1",
            "files": [
                {
                    "source": "native_path",
                    "path": "/Users/me/report.pdf"
                }
            ]
        }))
        .expect("deserialize file attachment event");

        assert!(
            matches!(
                event,
                FrontendEvent::AttachFiles { id, files, .. }
                    if id == "tab-1::agent-1"
                        && matches!(
                            files.as_slice(),
                            [super::FileAttachment::NativePath { path }]
                                if path == "/Users/me/report.pdf"
                        )
            ),
            "native file drops must expose terminal id and host path"
        );
    }

    #[test]
    fn frontend_event_accepts_terminal_inline_file_attachments() {
        let event: FrontendEvent = serde_json::from_value(serde_json::json!({
            "kind": "attach_files",
            "id": "tab-1::agent-1",
            "files": [
                {
                    "source": "inline",
                    "filename": "notes.txt",
                    "mime_type": "text/plain",
                    "size": 11,
                    "data_base64": "aGVsbG8gd29ybGQ="
                }
            ]
        }))
        .expect("deserialize inline file attachment event");

        assert!(
            matches!(
                event,
                FrontendEvent::AttachFiles { id, files, .. }
                    if id == "tab-1::agent-1"
                        && matches!(
                            files.as_slice(),
                            [super::FileAttachment::Inline {
                                filename,
                                mime_type: Some(mime_type),
                                size,
                                data_base64,
                            }] if filename == "notes.txt"
                                && mime_type == "text/plain"
                                && *size == 11
                                && data_base64 == "aGVsbG8gd29ybGQ="
                        )
            ),
            "browser file drops must expose inline file metadata and bytes"
        );
    }

    #[test]
    fn frontend_event_accepts_uploaded_terminal_file_attachments() {
        let event: FrontendEvent = serde_json::from_value(serde_json::json!({
            "kind": "attach_files",
            "id": "tab-1::agent-1",
            "operation_id": "attachment-op-2",
            "files": [
                {
                    "source": "uploaded",
                    "upload_id": "upload-1",
                    "filename": "large.bin",
                    "mime_type": "application/octet-stream",
                    "size": 10485761
                }
            ]
        }))
        .expect("deserialize uploaded file attachment event");

        assert!(
            matches!(
                event,
                FrontendEvent::AttachFiles {
                    id,
                    operation_id: Some(operation_id),
                    expected_target: None,
                    files,
                }
                    if id == "tab-1::agent-1"
                        && operation_id == "attachment-op-2"
                        && matches!(
                            files.as_slice(),
                            [super::FileAttachment::Uploaded {
                                upload_id,
                                filename,
                                mime_type: Some(mime_type),
                                size,
                            }] if upload_id == "upload-1"
                                && filename == "large.bin"
                                && mime_type == "application/octet-stream"
                                && *size == 10485761
                        )
            ),
            "browser streaming uploads must expose upload id and metadata"
        );
    }

    #[test]
    fn frontend_event_accepts_terminal_file_attachments_without_operation_id() {
        let event: FrontendEvent = serde_json::from_value(serde_json::json!({
            "kind": "attach_files",
            "id": "tab-1::agent-1",
            "files": [
                {
                    "source": "native_path",
                    "path": "/Users/me/report.pdf"
                }
            ]
        }))
        .expect("deserialize legacy file attachment event");

        assert!(
            matches!(
                event,
                FrontendEvent::AttachFiles {
                    operation_id: None,
                    ..
                }
            ),
            "legacy file attachment events must remain accepted"
        );
    }

    #[test]
    fn attachment_target_and_unknown_progress_preserve_the_public_contract() {
        let target = serde_json::json!({"project_key":"0123456789abcdef","session_id":"original-session",
            "host_id":"42:1234","runtime_incarnation":3});
        let request = serde_json::from_value::<FrontendEvent>(serde_json::json!({
            "kind":"attach_files","id":"original-window","operation_id":"original-op",
            "expected_target":target,"files":[]
        }))
        .unwrap();
        let FrontendEvent::AttachFiles {
            expected_target: Some(captured),
            ..
        } = request
        else {
            panic!("captured target")
        };
        assert_eq!(serde_json::to_value(&captured).unwrap(), target);
        let event = BackendEvent::AttachmentProgress {
            id: "original-window".into(),
            operation_id: "original-op".into(),
            expected_target: Some(captured),
            phase: AttachmentProgressPhase::OutcomeUnknown,
            file_index: None,
            file_count: 1,
            filename: None,
            bytes_done: None,
            bytes_total: None,
            message: Some("Outcome unknown".into()),
        };
        let value = serde_json::to_value(event).unwrap();
        assert_eq!(value["phase"], "outcome_unknown");
        assert_eq!(value["expected_target"], target);
    }

    #[test]
    fn backend_event_serializes_attachment_progress_contract() {
        let event = BackendEvent::AttachmentProgress {
            id: "tab-1::agent-1".to_string(),
            operation_id: "attachment-op-3".to_string(),
            expected_target: None,
            phase: AttachmentProgressPhase::Staging,
            file_index: Some(0),
            file_count: 2,
            filename: Some("資料 日本語.txt".to_string()),
            bytes_done: Some(64),
            bytes_total: Some(128),
            message: None,
        };

        let value = serde_json::to_value(&event).expect("serialize attachment progress");
        assert_eq!(
            value,
            serde_json::json!({
                "kind": "attachment_progress",
                "id": "tab-1::agent-1",
                "operation_id": "attachment-op-3",
                "phase": "staging",
                "file_index": 0,
                "file_count": 2,
                "filename": "資料 日本語.txt",
                "bytes_done": 64,
                "bytes_total": 128,
                "message": null
            })
        );
        assert_eq!(
            event.delivery_policy().kind,
            "attachment_progress",
            "attachment progress must be registered in the backend event policy catalog"
        );
    }

    // Issue #3315: attachment progress must be delivered as a lossless
    // latest-state snapshot (coalesced per operation) so the terminal
    // `Attached` / `Failed` phase is never dropped under a lossy output flood.
    // The former `EphemeralStatus` / `BestEffort` class treated it as droppable,
    // which left the frontend surface stuck at `Queued · 100%`.
    #[test]
    fn attachment_progress_delivers_as_lossless_snapshot() {
        let policy =
            backend_event_policy("attachment_progress").expect("attachment_progress policy");
        assert_eq!(
            policy.delivery,
            BackendEventDeliveryClass::Snapshot,
            "attachment progress must be a lossless snapshot, not a droppable ephemeral status"
        );
        assert_eq!(
            policy.backpressure,
            BackendEventBackpressurePolicy::ClientScopedSnapshot,
            "attachment progress coalesces the latest state per client scope"
        );
        assert!(
            !policy.coalesces_on_frontend(),
            "snapshot delivery is server-coalesced, not frontend LatestWins"
        );
    }

    #[test]
    fn frontend_event_accepts_workspace_add_agent_command() {
        let event: FrontendEvent = serde_json::from_value(serde_json::json!({
            "kind": "open_active_work_launch_wizard",
            "branch_name": "work/20260504-1200",
            "linked_issue_number": null
        }))
        .expect("deserialize workspace add-agent launch");

        assert!(
            matches!(
                event,
                FrontendEvent::OpenActiveWorkLaunchWizard {
                    branch_name,
                    linked_issue_number: None,
                } if branch_name == "work/20260504-1200"
            ),
            "Workspace Add Agent must not depend on a Branches window id"
        );
    }

    #[test]
    fn board_entries_serializes_snapshot_contract() {
        let event = BackendEvent::BoardEntries {
            id: "board-1".to_string(),
            entries: vec![BoardEntry::new(
                AuthorKind::Agent,
                "codex",
                BoardEntryKind::Status,
                "Waiting for next task",
                Some("ready".to_string()),
                None,
                vec!["coordination".to_string()],
                vec!["2018".to_string()],
            )],
            has_more_before: false,
        };

        let value = serde_json::to_value(&event).expect("serialize board entries");
        assert_eq!(
            value.get("kind"),
            Some(&Value::String("board_entries".to_string()))
        );
        assert_eq!(
            value["entries"][0]["kind"],
            Value::String("status".to_string()),
            "expected board entry kind to remain machine-readable on the wire",
        );
        assert_eq!(
            value["entries"][0]["related_topics"][0],
            Value::String("coordination".to_string()),
            "expected board snapshot payload to keep related topics on the wire",
        );
    }

    #[test]
    fn board_entries_wire_sends_a_typed_markdown_tree_without_host_html() {
        // SPEC #5016 AC-019 (T-HTML-3): Board bodies travel as a typed tree.
        let mut entry = BoardEntry::new(
            AuthorKind::Agent,
            "codex",
            BoardEntryKind::Status,
            "**Done** <script>x</script> [bad](javascript:alert(1))",
            None,
            None,
            vec![],
            vec![],
        );
        entry.body_html = Some("<p>stale host html</p>".to_string());
        for event in [
            BackendEvent::BoardEntries {
                id: "board-1".to_string(),
                entries: vec![entry.clone()],
                has_more_before: false,
            },
            BackendEvent::BoardHistoryPage {
                id: "board-1".to_string(),
                entries: vec![entry.clone()],
                has_more_before: false,
            },
        ] {
            let value = serde_json::to_value(&event).expect("serialize board entries");
            let text = value.to_string();
            assert!(!text.contains("_html"), "{text}");
            let tree = &value["entries"][0]["body_tree"];
            assert_eq!(tree[0]["type"], "paragraph", "{text}");
            assert_eq!(tree[0]["children"][0]["type"], "strong", "{text}");
            assert!(text.contains("<script>x</script>"), "{text}");
            assert!(!text.contains("\"type\":\"link\""), "{text}");
            assert_eq!(value["entries"][0]["body"], entry.body, "{text}");
        }
    }

    #[test]
    fn board_entries_serializes_typed_mentions_contract() {
        let entry = BoardEntry::new(
            AuthorKind::Agent,
            "codex",
            BoardEntryKind::Question,
            "Can you verify this?",
            None,
            None,
            vec![],
            vec![],
        )
        .with_mention(
            BoardMention::new(BoardMentionTargetKind::User, "akiojin").with_label("Akio"),
        );
        let event = BackendEvent::BoardEntries {
            id: "board-1".to_string(),
            entries: vec![entry],
            has_more_before: false,
        };

        let value = serde_json::to_value(&event).expect("serialize board entries");

        assert_eq!(value["entries"][0]["mentions"][0]["target_kind"], "user");
        assert_eq!(value["entries"][0]["mentions"][0]["target"], "akiojin");
        assert_eq!(value["entries"][0]["mentions"][0]["label"], "Akio");
    }

    #[test]
    fn open_board_origin_agent_deserializes_frontend_event_contract() {
        let event: FrontendEvent = serde_json::from_value(serde_json::json!({
            "kind": "open_board_origin_agent",
            "id": "tab-1::board-1",
            "origin_session_id": "session-origin",
            "bounds": {
                "x": 0.0,
                "y": 0.0,
                "width": 1200.0,
                "height": 800.0
            }
        }))
        .expect("deserialize open board origin agent event");

        assert!(matches!(
            event,
            FrontendEvent::OpenBoardOriginAgent {
                id,
                origin_session_id,
            } if id == "tab-1::board-1"
                && origin_session_id == "session-origin"
        ));
    }

    #[test]
    fn post_board_entry_deserializes_typed_mentions() {
        let frontend: FrontendEvent = serde_json::from_value(serde_json::json!({
            "kind": "post_board_entry",
            "id": "board-1",
            "entry_kind": "question",
            "body": "Can you verify this?",
            "parent_id": null,
            "topics": [],
            "owners": [],
            "mentions": [
                {"target_kind": "user", "target": "akiojin", "label": "Akio"},
                {"target_kind": "agent", "target": "codex"}
            ]
        }))
        .expect("deserialize post board entry");

        assert!(matches!(
            frontend,
            FrontendEvent::PostBoardEntry { mentions, .. }
                if mentions.len() == 2
                    && mentions[0].target_kind == BoardMentionTargetKind::User
                    && mentions[0].target == "akiojin"
                    && mentions[1].target_kind == BoardMentionTargetKind::Agent
                    && mentions[1].target == "codex"
        ));
    }

    #[test]
    fn load_board_deserializes_all_view_opt_in() {
        let frontend: FrontendEvent = serde_json::from_value(serde_json::json!({
            "kind": "load_board",
            "id": "board-1",
            "all": true
        }))
        .expect("deserialize load board all");

        assert!(matches!(
            frontend,
            FrontendEvent::LoadBoard { id, all } if id == "board-1" && all
        ));
    }

    #[test]
    fn board_history_page_serializes_cursor_contract() {
        let frontend: FrontendEvent = serde_json::from_value(serde_json::json!({
            "kind": "load_board_history",
            "id": "board-1",
            "before_entry_id": "entry-3",
            "limit": 50
        }))
        .expect("deserialize board history request");
        assert!(matches!(
            frontend,
            FrontendEvent::LoadBoardHistory {
                id,
                before_entry_id: Some(before_entry_id),
                limit,
                all
            } if id == "board-1" && before_entry_id == "entry-3" && limit == 50 && !all
        ));

        let backend = BackendEvent::BoardHistoryPage {
            id: "board-1".to_string(),
            entries: vec![BoardEntry::new(
                AuthorKind::Agent,
                "codex",
                BoardEntryKind::Status,
                "Older update",
                None,
                None,
                vec![],
                vec![],
            )],
            has_more_before: true,
        };
        let value = serde_json::to_value(&backend).expect("serialize board history page");
        assert_eq!(
            value.get("kind"),
            Some(&Value::String("board_history_page".to_string()))
        );
        assert_eq!(value["has_more_before"], Value::Bool(true));
        assert_eq!(
            value["entries"][0]["body"],
            Value::String("Older update".into())
        );
    }

    #[test]
    fn profile_snapshot_serializes_explicit_kind_contract() {
        let event = BackendEvent::ProfileSnapshot {
            id: "profile-1".to_string(),
            snapshot: ProfileSnapshotView {
                active_profile: "default".to_string(),
                selected_profile: "default".to_string(),
                profiles: vec![ProfileEntryView {
                    name: "default".to_string(),
                    description: "Default profile".to_string(),
                    env_vars: vec![ProfileEnvEntryView {
                        key: "TERM".to_string(),
                        value: "xterm-256color".to_string(),
                    }],
                    disabled_env: vec!["SECRET".to_string()],
                    is_default: true,
                    is_active: true,
                    assigned_project_count: 0,
                    assigned_projects: Vec::new(),
                }],
                os_env: vec![ProfileEnvEntryView {
                    key: "PATH".to_string(),
                    value: "/usr/bin".to_string(),
                }],
                merged_preview: vec![ProfileEnvEntryView {
                    key: "TERM".to_string(),
                    value: "xterm-256color".to_string(),
                }],
            },
        };

        let value = serde_json::to_value(&event).expect("serialize profile snapshot");
        assert_eq!(
            value.get("kind"),
            Some(&Value::String("profile_snapshot".to_string()))
        );
        assert_eq!(
            value["snapshot"]["selected_profile"],
            Value::String("default".to_string())
        );
        assert_eq!(
            value["snapshot"]["profiles"][0]["env_vars"][0]["key"],
            Value::String("TERM".to_string())
        );
        assert_eq!(
            value["snapshot"]["os_env"][0]["value"],
            Value::String("/usr/bin".to_string())
        );
    }

    #[test]
    fn removed_memo_frontend_events_are_not_part_of_the_wire_contract() {
        for kind in [
            "load_memo",
            "create_memo_note",
            "update_memo_note",
            "delete_memo_note",
        ] {
            let event = serde_json::from_value::<FrontendEvent>(serde_json::json!({
                "kind": kind,
                "id": "memo-1",
                "note_id": "note-1",
                "title": "Note",
                "body": "Body",
                "pinned": false
            }));
            assert!(
                event.is_err(),
                "removed Memo frontend event `{kind}` must not deserialize"
            );
        }
    }

    #[test]
    fn window_state_serializes_explicit_contract() {
        let event = BackendEvent::WindowState {
            window_id: "window-1".to_string(),
            state: WindowState::Waiting,
            detail: None,
        };

        let value = serde_json::to_value(&event).expect("serialize window state");
        assert_eq!(
            value.get("kind"),
            Some(&Value::String("window_state".to_string()))
        );
        assert_eq!(
            value.get("window_id"),
            Some(&Value::String("window-1".to_string()))
        );
        assert_eq!(
            value.get("state"),
            Some(&Value::String("waiting".to_string()))
        );
    }

    #[test]
    fn log_entries_serializes_snapshot_contract() {
        let event = BackendEvent::LogEntries {
            id: "logs-1".to_string(),
            entries: vec![
                LogEvent::new(LogLevel::Warn, "gwt", "watcher stalled").with_detail("tail retry")
            ],
        };

        let value = serde_json::to_value(&event).expect("serialize log entries");
        assert_eq!(
            value.get("kind"),
            Some(&Value::String("log_entries".to_string()))
        );
        assert_eq!(value.get("id"), Some(&Value::String("logs-1".to_string())));
        assert_eq!(
            value["entries"][0]["severity"],
            Value::String("Warn".to_string())
        );
        assert_eq!(
            value["entries"][0]["source"],
            Value::String("gwt".to_string())
        );
        assert_eq!(
            value["entries"][0]["message"],
            Value::String("watcher stalled".to_string())
        );
        assert_eq!(
            value["entries"][0]["detail"],
            Value::String("tail retry".to_string())
        );
    }

    #[test]
    fn load_logs_scope_selection_defaults_legacy_payload_to_project() {
        let event: FrontendEvent = serde_json::from_value(serde_json::json!({
            "kind": "load_logs",
            "id": "logs-legacy"
        }))
        .expect("deserialize legacy load_logs payload");

        assert!(matches!(
            event,
            FrontendEvent::LoadLogs {
                id,
                scope: LogScopeSelection::Project,
                ..
            } if id == "logs-legacy"
        ));
    }

    #[test]
    fn load_logs_scope_selection_accepts_global_snake_case() {
        let event: FrontendEvent = serde_json::from_value(serde_json::json!({
            "kind": "load_logs",
            "id": "logs-global",
            "scope": "global"
        }))
        .expect("deserialize global load_logs payload");

        assert!(matches!(
            event,
            FrontendEvent::LoadLogs {
                id,
                scope: LogScopeSelection::Global,
                ..
            } if id == "logs-global"
        ));
    }

    #[test]
    fn log_entries_serializes_optional_project_scope_compatibly() {
        let mut scoped = LogEvent::new(LogLevel::Info, "gwt::project", "project entry");
        scoped.project_scope = Some("0123456789abcdef".to_string());
        let scoped_value = serde_json::to_value(BackendEvent::LogEntries {
            id: "logs-project".to_string(),
            entries: vec![scoped],
        })
        .expect("serialize scoped log_entries");
        assert_eq!(
            scoped_value["entries"][0]["project_scope"],
            Value::String("0123456789abcdef".to_string())
        );

        let legacy_value = serde_json::to_value(BackendEvent::LogEntries {
            id: "logs-legacy".to_string(),
            entries: vec![LogEvent::new(
                LogLevel::Info,
                "gwt::legacy",
                "unscoped entry",
            )],
        })
        .expect("serialize unscoped log_entries");
        assert!(legacy_value["entries"][0].get("project_scope").is_none());
    }

    #[test]
    fn log_entry_appended_serializes_optional_project_scope_compatibly() {
        let mut scoped = LogEvent::new(LogLevel::Warn, "gwt::project", "live project entry");
        scoped.project_scope = Some("fedcba9876543210".to_string());
        let scoped_value = serde_json::to_value(BackendEvent::LogEntryAppended { entry: scoped })
            .expect("serialize scoped log_entry_appended");
        assert_eq!(
            scoped_value["entry"]["project_scope"],
            Value::String("fedcba9876543210".to_string())
        );

        let legacy_value = serde_json::to_value(BackendEvent::LogEntryAppended {
            entry: LogEvent::new(LogLevel::Info, "gwt::legacy", "unscoped live entry"),
        })
        .expect("serialize unscoped log_entry_appended");
        assert!(legacy_value["entry"].get("project_scope").is_none());
    }

    #[test]
    fn protocol_source_layout_keeps_wire_schema_separate_from_transport_and_frontend_logic() {
        let source = include_str!("protocol.rs");
        let production_source = source
            .split("#[cfg(test)]")
            .next()
            .expect("protocol.rs should contain production source before tests");

        assert!(
            production_source.contains("pub enum FrontendEvent"),
            "expected protocol owner to define frontend wire events in protocol.rs",
        );
        assert!(
            production_source.contains("pub enum BackendEvent"),
            "expected protocol owner to define backend wire events in protocol.rs",
        );
        assert!(
            production_source.contains("#[serde(tag = \"kind\", rename_all = \"snake_case\")]"),
            "expected protocol owner to keep the stable tagged-union contract local to protocol.rs",
        );
        assert!(
            !production_source.contains("handle_frontend_message")
                && !production_source.contains("websocket_handler")
                && !production_source.contains("ClientHub"),
            "expected transport/runtime dispatch to stay out of protocol.rs",
        );
        assert!(
            !production_source.contains("document.addEventListener")
                && !production_source.contains("handleCanvasWheelEvent")
                && !production_source.contains("navigator.clipboard"),
            "expected frontend behavior details to stay out of protocol.rs",
        );
    }

    #[test]
    fn frontend_event_launch_wizard_goto_step_round_trips() {
        // SPEC-2014 FR-128 / SC-084: progress rail クリックの goto_step action。
        use crate::launch_wizard::{LaunchWizardAction, WizardPhase};
        let payload =
            r#"{"kind":"launch_wizard_action","action":{"kind":"goto_step","phase":"runtime"}}"#;
        let event: FrontendEvent =
            serde_json::from_str(payload).expect("deserialize launch_wizard goto_step");
        match event {
            FrontendEvent::LaunchWizardAction { action, .. } => match action {
                LaunchWizardAction::GotoStep { phase } => {
                    assert_eq!(phase, WizardPhase::Runtime);
                }
                other => panic!("unexpected action: {other:?}"),
            },
            other => panic!("unexpected variant: {other:?}"),
        }
        let action = LaunchWizardAction::GotoStep {
            phase: WizardPhase::Confirm,
        };
        let value = serde_json::to_value(&action).expect("serialize goto_step");
        assert_eq!(value["kind"], "goto_step");
        assert_eq!(value["phase"], "confirm");
    }

    #[test]
    fn launch_wizard_holder_decision_actions_round_trip() {
        use crate::launch_wizard::LaunchWizardAction;

        let actions = [
            (
                LaunchWizardAction::StopAndStartSuccessor {
                    fingerprint: "repo:/tmp/gwt:work/issue-3547".to_string(),
                    window_id: "tab-1:successor".to_string(),
                },
                "stop_and_start_successor",
            ),
            (
                LaunchWizardAction::MoveExistingPane {
                    fingerprint: "repo:/tmp/gwt:work/issue-3547".to_string(),
                    window_id: "tab-1:destination".to_string(),
                },
                "move_existing_pane",
            ),
        ];

        for (action, expected_kind) in actions {
            let value = serde_json::to_value(&action).expect("serialize holder decision action");
            assert_eq!(value["kind"], expected_kind);
            assert_eq!(value["fingerprint"], "repo:/tmp/gwt:work/issue-3547");
            assert!(value["window_id"].as_str().is_some());

            let round_tripped: LaunchWizardAction =
                serde_json::from_value(value).expect("deserialize holder decision action");
            assert_eq!(round_tripped, action);
        }
    }

    #[test]
    fn frontend_event_update_board_provider_config_round_trips() {
        // SPEC-2963 FR-006: settings UI sends non-secret + secret fields here.
        let payload = r#"{"kind":"update_board_provider_config","provider":"slack","client_id":"C-id","default_channel":"CHAN","client_secret":"sek"}"#;
        let event: FrontendEvent =
            serde_json::from_str(payload).expect("deserialize UpdateBoardProviderConfig");
        match event {
            FrontendEvent::UpdateBoardProviderConfig {
                provider,
                client_id,
                default_channel,
                tenant_id,
                client_secret,
            } => {
                assert_eq!(provider, "slack");
                assert_eq!(client_id.as_deref(), Some("C-id"));
                assert_eq!(default_channel.as_deref(), Some("CHAN"));
                assert_eq!(tenant_id, None);
                assert_eq!(client_secret.as_deref(), Some("sek"));
            }
            other => panic!("unexpected variant: {other:?}"),
        }
    }

    #[test]
    fn frontend_event_get_project_board_config_round_trips() {
        // SPEC-2963 FR-030: Settings Board tab reads a repo's per-project config.
        let payload = r#"{"kind":"get_project_board_config","project_root":"/repo/a"}"#;
        let event: FrontendEvent =
            serde_json::from_str(payload).expect("deserialize GetProjectBoardConfig");
        match event {
            FrontendEvent::GetProjectBoardConfig { project_root } => {
                assert_eq!(project_root, "/repo/a");
            }
            other => panic!("unexpected variant: {other:?}"),
        }
    }

    #[test]
    fn frontend_event_update_project_board_config_round_trips() {
        // SPEC-2963 FR-025/FR-030: Settings Board tab writes a repo's board.toml.
        let payload = r#"{"kind":"update_project_board_config","project_root":"/repo/a","provider":"slack","channel":"C-A","tenant":"acme"}"#;
        let event: FrontendEvent =
            serde_json::from_str(payload).expect("deserialize UpdateProjectBoardConfig");
        match event {
            FrontendEvent::UpdateProjectBoardConfig {
                project_root,
                provider,
                channel,
                tenant,
            } => {
                assert_eq!(project_root, "/repo/a");
                assert_eq!(provider.as_deref(), Some("slack"));
                assert_eq!(channel.as_deref(), Some("C-A"));
                assert_eq!(tenant.as_deref(), Some("acme"));
            }
            other => panic!("unexpected variant: {other:?}"),
        }
    }

    #[test]
    fn backend_event_project_board_config_serializes_override_and_resolved() {
        // SPEC-2963 FR-030: the Board tab prefills inputs from `provider`/
        // `channel`/`tenant` and shows the resolved routing.
        let event = BackendEvent::ProjectBoardConfig {
            project_root: "/repo/a".to_string(),
            provider: Some("slack".to_string()),
            channel: Some("C-A".to_string()),
            tenant: Some("acme".to_string()),
            resolved_provider: "slack".to_string(),
            resolved_source: "project".to_string(),
            resolved_channel: Some("C-A".to_string()),
            signed_in: true,
            message: Some("Saved project Board configuration.".to_string()),
            sharing: crate::board_discussions::BoardSharingSettings::default(),
        };
        let value = serde_json::to_value(&event).expect("serialize");
        assert_eq!(value["kind"], "project_board_config");
        assert_eq!(value["sharing"]["enabled"], false);
        assert_eq!(value["project_root"], "/repo/a");
        assert_eq!(value["provider"], "slack");
        assert_eq!(value["channel"], "C-A");
        assert_eq!(value["resolved_provider"], "slack");
        assert_eq!(value["resolved_source"], "project");
        assert_eq!(value["signed_in"], true);
    }

    #[test]
    fn frontend_event_update_board_oauth_port_round_trips() {
        let payload = r#"{"kind":"update_board_oauth_port","port":9123}"#;
        let event: FrontendEvent =
            serde_json::from_str(payload).expect("deserialize UpdateBoardOauthPort");
        match event {
            FrontendEvent::UpdateBoardOauthPort { port } => assert_eq!(port, 9123),
            other => panic!("unexpected variant: {other:?}"),
        }
    }

    #[test]
    fn backend_event_board_auth_status_carries_config_view_without_secret() {
        let event = BackendEvent::BoardAuthStatus {
            slack: true,
            teams: false,
            message: Some("Saved slack configuration.".to_string()),
            slack_client_id: Some("C-id".to_string()),
            slack_default_channel: Some("CHAN".to_string()),
            slack_has_secret: true,
            teams_client_id: None,
            teams_tenant_id: None,
            teams_default_channel: None,
            oauth_redirect_port: 8765,
            discussions: Default::default(),
        };
        let value = serde_json::to_value(&event).expect("serialize");
        assert_eq!(value["kind"], "board_auth_status");
        assert_eq!(value["slack"], true);
        assert_eq!(value["slack_client_id"], "C-id");
        assert_eq!(value["slack_has_secret"], true);
        assert_eq!(value["oauth_redirect_port"], 8765);
        assert_eq!(value["discussions"]["enabled"], false);
        // The secret value itself is never part of the wire payload.
        assert!(value.get("slack_client_secret").is_none());
        assert!(value.get("client_secret").is_none());
    }

    #[test]
    fn frontend_event_save_ui_trace_deserializes_payload() {
        let event: FrontendEvent = serde_json::from_value(serde_json::json!({
            "kind": "save_ui_trace",
            "trace": {
                "session_id": "trace-1",
                "entries": [
                    { "kind": "trace_start", "ts": 1 }
                ]
            }
        }))
        .expect("deserialize save_ui_trace");
        match event {
            FrontendEvent::SaveUiTrace { trace } => {
                assert_eq!(trace.session_id(), Some("trace-1"));
                let entries = trace.entries().expect("entries");
                assert_eq!(
                    entries[0].field("kind").and_then(serde_json::Value::as_str),
                    Some("trace_start")
                );
            }
            other => panic!("unexpected variant: {other:?}"),
        }
    }

    #[test]
    fn ui_trace_payload_keeps_missing_entries_as_runtime_validation_error() {
        let trace: UiTracePayload = serde_json::from_value(serde_json::json!({
            "session_id": "trace-1"
        }))
        .expect("deserialize trace payload");

        assert_eq!(
            trace
                .entries()
                .expect_err("missing entries should be validated by runtime"),
            "trace payload missing entries array"
        );
    }

    #[test]
    fn backend_event_ui_trace_saved_serializes() {
        let event = BackendEvent::UiTraceSaved {
            path: "/tmp/ui-trace.jsonl".to_string(),
            entries: 2,
        };
        let value = serde_json::to_value(&event).expect("serialize");
        assert_eq!(value["kind"], "ui_trace_saved");
        assert_eq!(value["path"], "/tmp/ui-trace.jsonl");
        assert_eq!(value["entries"], 2);
    }

    #[test]
    fn backend_event_ui_trace_error_serializes() {
        let event = BackendEvent::UiTraceError {
            message: "trace payload missing entries".to_string(),
        };
        let value = serde_json::to_value(&event).expect("serialize");
        assert_eq!(value["kind"], "ui_trace_error");
        assert_eq!(value["message"], "trace payload missing entries");
    }

    // SPEC-2356 安心 Addendum (FR-041): StopWindow is a distinct kill-switch
    // event that carries the window id only — it never removes the window.
    #[test]
    fn stop_window_deserializes_kill_switch_contract() {
        let event = serde_json::from_value::<FrontendEvent>(serde_json::json!({
            "kind": "stop_window",
            "id": "tab-1::agent-1"
        }))
        .expect("deserialize stop_window");

        assert!(matches!(
            event,
            FrontendEvent::StopWindow { id } if id == "tab-1::agent-1"
        ));
    }

    // SPEC-2356 安心 Addendum (FR-044): RestartWindow carries the window id of a
    // stopped/errored window to relaunch in place.
    #[test]
    fn restart_window_deserializes_relaunch_contract() {
        let event = serde_json::from_value::<FrontendEvent>(serde_json::json!({
            "kind": "restart_window",
            "id": "tab-1::agent-1"
        }))
        .expect("deserialize restart_window");

        assert!(matches!(
            event,
            FrontendEvent::RestartWindow { id } if id == "tab-1::agent-1"
        ));
    }
}
#[cfg(test)]
mod member_tuning_wire_tests {
    #[test]
    fn tuning_requires_explicit_nullable_fields_and_rejects_foreign_fields() {
        let valid = serde_json::json!({"kind":"agent_roster","request_id":"tuning-1",
            "action":{"kind":"set_tuning","member_id":"a4263a32-14e9-4bb0-ab78-ec3d4816e811",
                "model":null,"reasoning":null,"expected_core_revision":"implementation-core-v1:test"}});
        assert!(serde_json::from_value::<super::FrontendEvent>(valid.clone()).is_ok());
        for key in ["model", "reasoning"] {
            let mut missing = valid.clone();
            missing["action"].as_object_mut().unwrap().remove(key);
            assert!(serde_json::from_value::<super::FrontendEvent>(missing).is_err());
        }
        let mut extended = valid.clone();
        extended["action"]["agent_id"] = serde_json::json!("claude");
        extended["action"]["runtime_target"] = serde_json::json!("Docker");
        assert!(serde_json::from_value::<super::FrontendEvent>(extended).is_ok());
        let mut inherited = valid.clone();
        inherited["action"]["runtime_target"] = serde_json::Value::Null;
        let inherited_event = serde_json::from_value::<super::FrontendEvent>(inherited).unwrap();
        let super::FrontendEvent::AgentRoster { action, .. } = inherited_event else {
            panic!("expected roster");
        };
        let inherited_wire = serde_json::json!({"action": action});
        assert!(inherited_wire["action"].get("agent_id").is_none());
        assert_eq!(
            inherited_wire["action"]["runtime_target"],
            serde_json::Value::Null
        );
        let super::FrontendEvent::AgentRoster { action, .. } =
            serde_json::from_value::<super::FrontendEvent>(valid.clone()).unwrap()
        else {
            panic!("expected roster");
        };
        let legacy_wire = serde_json::json!({"action": action});
        assert!(legacy_wire["action"].get("agent_id").is_none());
        assert!(legacy_wire["action"].get("runtime_target").is_none());
        let view: super::AgentRosterMemberView = serde_json::from_value(serde_json::json!({
            "agent_member_id":"member", "name":"Member", "enabled":true,
            "created_at":"2026-11-16T00:00:00Z", "provider":"codex", "model":null,
            "saved_implementation_core": {"agent_id":"codex", "model":null, "reasoning":null,
                "version":null, "fast_mode":false},
            "history":[], "issue_count":null, "landed_count":null, "active_seconds":null, "tokens":null
        })).unwrap();
        let raw_core =
            serde_json::to_value(view.saved_implementation_core.as_ref().unwrap()).unwrap();
        assert!(raw_core.get("runtime_target").is_none());
        assert!(raw_core.get("skip_permissions").is_none());
        let rendered = serde_json::to_value(view).unwrap();
        assert_eq!(
            rendered["saved_implementation_core"].get("runtime_target"),
            Some(&serde_json::Value::Null)
        );
        assert!(rendered["saved_implementation_core"]
            .get("skip_permissions")
            .is_none());
        let mut foreign = valid;
        foreign["action"]["version"] = serde_json::json!("old");
        assert!(serde_json::from_value::<super::FrontendEvent>(foreign).is_err());
    }
}
