//! The computer's own screens on a paired phone (Issue #6476, FR-048 to FR-055).
//!
//! The phone's page shows gwt's web pages in a frame that has no keys and no
//! network. What a page there asks reaches this computer through the phone's
//! authenticated session, as a client of the one project the session is for.
//! Two tables decide what passes: [`reach`] for what a page asks and
//! [`for_phone`] for what gwt tells it. Neither has a rest: a new kind of
//! request or event does not build until someone decided about it.

use std::{
    collections::{BTreeMap, VecDeque},
    io::Write as _,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use base64::{engine::general_purpose::STANDARD, Engine as _};
use flate2::{write::GzEncoder, Compression};
use gwt_core::{repo_hash::ProjectKey, user_rule::RuleKind};
use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;

use crate::{
    agent_names::AgentRosterAction,
    mobile_project::{MobileAccess, MobileProjectRequest},
    preset::WindowPreset,
    project_transport::{ClientHub, ClientQueue, DrainStep},
    protocol::{BackendEvent, FrontendEvent},
    repository_screen::RepositoryRequest,
    scheduler::AgentScheduleAction,
    standing_instructions::{StandingRequest, StandingScope},
};

/// One of the computer's screens that a phone shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct PhoneScreen {
    /// As `split-surfaces.js` calls it.
    pub id: &'static str,
    /// What the phone lists it as. Those without one belong to Tasks.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<&'static str>,
}

/// The computer says which there are, so that the phone's page need not change
/// with them. What they ask and show is decided below.
pub const SCREENS: [PhoneScreen; 7] = [
    PhoneScreen {
        id: "issues",
        name: None,
    },
    PhoneScreen {
        id: "task",
        name: None,
    },
    PhoneScreen {
        id: "themes",
        name: None,
    },
    PhoneScreen {
        id: "specs",
        name: Some("Specs"),
    },
    PhoneScreen {
        id: "branches",
        name: Some("Branches"),
    },
    PhoneScreen {
        id: "agents",
        name: Some("Agent history"),
    },
    PhoneScreen {
        id: "settings",
        name: Some("Project settings"),
    },
];

/// What a phone may do with one request of a page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// Reads the phone's own project.
    Read,
    /// Works in the phone's own project, as its person can on the computer.
    Act,
    /// Answers a waiting question of the phone's own project, unless gwt would
    /// act or publish by it: see [`crate::mobile_project::answer_to`].
    Question,
    /// Stays on the computer for good: who may connect, sign-ins, folders,
    /// updates, and what an agent or the owner of a terminal asks.
    Computer,
    /// No phone has it so far.
    Later,
    /// A page reports about itself, or reads by itself what a phone does not
    /// get. Nobody waits for an answer.
    Quiet,
}

impl Reach {
    /// How the phone's page hears why nothing happened.
    fn refusal(self) -> Option<&'static str> {
        match self {
            Self::Read | Self::Act | Self::Question | Self::Quiet => None,
            Self::Computer => Some("computer"),
            Self::Later => Some("later"),
        }
    }
}

/// Decide about one request of a page. Everything that names a window, a
/// Session or a project is checked again where it is carried out.
#[rustfmt::skip]
pub fn reach(event: &FrontendEvent) -> Reach {
    use FrontendEvent as F;
    match event {
        // Opening one of these makes its window, which holds no process.
        F::CreateWindow { preset, .. } if matches!(preset.canonical_surface_preset(), WindowPreset::Issue | WindowPreset::Settings) => Reach::Read,
        F::CreateWindow { .. } => Reach::Later,
        // What changes these is not on the phone so far.
        F::Repository { request: RepositoryRequest::SetAutoCleanup { .. }, .. } => Reach::Later,
        // The screen of what can be cleared, which also names other projects.
        F::Repository { request: RepositoryRequest::MeasureFolder { .. } | RepositoryRequest::BuildCaches
            | RepositoryRequest::CheckBuildCache { .. } | RepositoryRequest::StopMeasuring | RepositoryRequest::ClearBuildCache { .. } | RepositoryRequest::SavedWork
            | RepositoryRequest::CheckSavedWork { .. } | RepositoryRequest::UnusedProjects | RepositoryRequest::Clearing
            | RepositoryRequest::SetClearing { .. } | RepositoryRequest::ClearSavedWork { .. } | RepositoryRequest::SetProjectsAside { .. }, .. } => Reach::Later,
        F::AgentRoster { action, .. } if !matches!(action, AgentRosterAction::Read) => Reach::Later,
        F::AgentSchedule { action } if !matches!(action, AgentScheduleAction::Read) => Reach::Later,
        F::Repository { .. } | F::AgentRoster { .. } | F::AgentSchedule { .. } | F::LoadSpecs { .. }
        | F::FrontendReady | F::LoadTerminalSnapshots { .. } | F::GetProjectExecutionStatus { .. } | F::LoadDecisionCounts { .. }
        | F::LoadThemes { .. } | F::LoadFinishedWork { .. } | F::RequestRemoteStartWorkBranches { .. }
        | F::CheckKnowledgeRevision { .. } | F::LoadKnowledgeBridge { .. } | F::SearchKnowledgeBridge { .. }
        | F::SelectKnowledgeBridgeEntry { .. } | F::LoadSessionHistory { .. } | F::LoadSessionWork { .. }
        | F::LoadTaskNotes { .. } | F::LoadTaskTokens { .. } | F::LoadStartByHand { .. }
        | F::LoadStartNote { .. } | F::LoadMergedChecks { .. } | F::GetRepositoryLabels { .. }
        | F::ListScheduler | F::GetProjectBaseBranch
        | F::ProjectMemory { change: None, .. } => Reach::Read,
        F::StandingInstructions { request, .. } => standing(request),
        F::SetSchedulerAutonomousMode { enabled: true } => Reach::Computer,
        // This Start would also let the agents work without asking.
        F::SetProjectAutonomy { automatic: true, .. } => Reach::Computer,
        F::StopWindow { .. } | F::AddTask { .. } | F::PaneSendInput { .. } | F::AnswerAgentQuestion { .. }
        | F::EditIssue { .. } | F::ChangeTheme { .. } | F::ReplyToTaskNote { .. } | F::StartByHand { .. } | F::SaveStartNote { .. }
        | F::ReportMergedCheck { .. } | F::AddFollowUpTask { .. } | F::StopTask { .. }
        | F::StageSessionFiles { .. } | F::ContinueSession { .. } | F::SetProjectAutonomy { .. } | F::ReorderSchedulerIssues { .. }
        | F::SchedulerQueuePush { .. } | F::SchedulerQueueRemove { .. } | F::SchedulerQueueMove { .. }
        | F::SchedulerRequeue { .. } | F::SetProjectBaseBranch { .. }
        | F::SetSchedulerDeliveryLimits { .. } | F::SetSchedulerAutonomousMode { enabled: false }
        | F::ProjectMemory { .. } => Reach::Act,
        F::AnswerDecision { .. } | F::DeferDecision { .. } => Reach::Question,
        F::RestartWedgedOwner { .. } | F::RepairProjectRecord { .. } | F::ReapOrphanDaemon { .. }
        | F::SetClosedProjectListed { .. }
        | F::RestoreWorkspaceStateCopy { .. } | F::OpenProjectDialog | F::SelectCloneProjectParent
        | F::GithubRepositorySearch { .. } | F::FindProjectFolders | F::CloneProjectStart { .. }
        | F::ReopenRecentProject { .. } | F::PreviewCloseProject { .. } | F::ConfirmCloseProject { .. }
        | F::CancelCloseProject { .. } | F::PaneName { .. } | F::CloseFleetPane { .. }
        | F::RecoverRestoredWindow { .. } | F::HomeAnswerDecision { .. } | F::HomeDeferDecision { .. }
        | F::HomeReopenDecision { .. } | F::PmPaneSendInput { .. } | F::AgentSchedulerScanNow { .. }
        | F::SaveFirstRunSetup { .. } | F::StartFirstRunSetup { .. } | F::SaveGitIdentity { .. }
        | F::InspectProject { .. } | F::PutUnderGit { .. } | F::StartGithubSignIn { .. }
        | F::StartToolSignIn { .. } | F::AddPoolAccount { .. } | F::SignInPoolAccount { .. }
        | F::SaveCopilotAccount { .. } | F::SaveApiKeyAccount { .. } | F::PoolAccountLoginInput { .. }
        | F::ClosePoolAccountLogin { .. } | F::CheckForUpdates | F::ApplyUpdate | F::ApplyUpdateStart
        | F::CancelUpdateDownload { .. } | F::ApplyUpdateLater | F::ApplyUpdateRestartNow
        | F::ApplyUpdateWhenIdle | F::CancelUpdateAutoApply | F::OpenUpdateLog { .. }
        | F::OpenServerUrl { .. } | F::StartMigration { .. } | F::SkipMigration { .. }
        | F::QuitMigration { .. } | F::BoardProviderSignIn { .. } | F::BoardProviderSignOut { .. }
        | F::LookAtProjectsFolder { .. } | F::UpdateAutostart { .. } | F::ApplyUpdateToVersion { .. } => Reach::Computer,
        F::UpdateNotificationSettings { .. } | F::MarkNotices { .. } | F::SetClaudeAccountUsageEnabled { .. }
        | F::OpenPmAgent { .. } | F::SetPmAutoStart { .. } | F::SetPmPaused { .. }
        | F::SetPmLoopInterval { .. } | F::SetPmLaunchProfile { .. } | F::RestartPmAgent { .. }
        | F::RepairPmRegistration { .. } | F::PlaceAgentWindowInKanban { .. } | F::MoveAgentKanbanCard { .. }
        | F::UndockAgentWindow { .. } | F::DockAgentWindowToIssue { .. }
        | F::SetAgentKanbanCardCollapsed { .. } | F::CloseWindow { .. } | F::RestartWindow { .. }
        | F::TerminalInput { .. } | F::HomeMessageMove { .. } | F::HomeMessageCancel { .. }
        | F::PmReview { .. } | F::StartOverallPm { .. }
        | F::HomePmSend { .. } | F::ChangeContainer { .. }
        | F::DeleteTheme { .. } | F::ReopenPmRequestTask { .. }
        | F::CancelPmRequestTask { .. } | F::UpdatePmRequestTask { .. } | F::CompletePmRequestTask { .. }
        | F::ReopenDecision { .. } | F::PasteImage { .. } | F::PasteImageUploaded { .. }
        | F::AttachFiles { .. } | F::ExportLogs { .. } | F::EditIssueSubtask { .. }
        | F::RunBranchCleanup { .. } | F::RunWorkspaceCleanup { .. } | F::ClearBranchCleanupStatus { .. }
        | F::RebuildIndexCell { .. } | F::PostBoardEntry { .. } | F::RetryBoardSharing { .. }
        | F::OpenBoardOriginAgent { .. } | F::SelectProfile { .. } | F::CreateProfile { .. }
        | F::SetActiveProfile { .. } | F::SaveProfile { .. } | F::DeleteProfile { .. }
        | F::OpenIssueLaunchWizard { .. } | F::OpenStartWorkInAgentKanban { .. }
        | F::OpenAgentKanbanLaunchWizard { .. } | F::ResumeWorkspace { .. } | F::ResumeWorkspaceAgent { .. }
        | F::ContinueWork { .. } | F::ResumeBranchLatestAgent { .. }
        | F::OpenLaunchWizard { .. } | F::OpenActiveWorkLaunchWizard { .. } | F::LaunchWizardAction { .. }
        | F::SetSchedulerEnabled { .. } | F::UpdateUserHooks { .. }
        | F::BugReport { .. } | F::DeveloperMode { .. } | F::OwnMachines { .. }
        | F::SetAutoApplyUpdates { .. } | F::SetUpdateHours { .. } | F::SetProjectMark { .. }
        | F::ModelServer { .. } | F::MovePoolAccount { .. }
        | F::UsePoolAccount { .. } | F::SetAccountOrder { .. } | F::SetAccountUsed { .. }
        | F::RenamePoolAccount { .. } | F::DeletePoolAccount { .. } | F::ResumeNextPoolAccount { .. }
        | F::SetProjectEnvironmentSet { .. } | F::AddExecutionEnvironment { .. }
        | F::UpdateExecutionEnvironment { .. } | F::DeleteExecutionEnvironment { .. }
        | F::SetProjectAccounts { .. } | F::SetProjectRunsOn { .. } | F::SetProjectEnvironmentDocker { .. }
        | F::SetPmExecutionEnvironments { .. } | F::SetAgentExecutionEnvironments { .. }
        | F::SchedulerProfilesSet { .. } | F::SetSchedulerMaxActiveAgents { .. }
        | F::SchedulerQueueAdopt { .. }
        | F::SchedulerConfigureIssue { .. } | F::SchedulerConfigureProfile | F::MaintainSupportedAgent { .. }
        | F::KeepAgentVersion { .. } | F::UseOfficialAgent { .. }
        | F::SetAgentAutoUpdate { .. } | F::AddCustomAgentFromPreset { .. } | F::UpdateCustomAgent { .. }
        | F::DeleteCustomAgent { .. } | F::TestBackendConnection { .. } | F::AddAgentBackend { .. }
        | F::UpdateAgentBackend { .. } | F::DeleteAgentBackend { .. } | F::TestAgentBackendConnection { .. }
        | F::UpdateBoardProviderConfig { .. } | F::UpdateBoardOauthPort { .. }
        | F::UpdateBoardDiscussions { .. } | F::UpdateProjectBoardConfig { .. }
        | F::UpdateSystemSettings { .. } | F::UpdateMachineSettings { .. } | F::OpenReleaseNotes { .. }
        | F::CloseWork { .. } => Reach::Later,
        F::RefreshOrphanDaemons | F::ProjectClientAttention { .. } | F::NativeNotificationPermission { .. }
        | F::GetNotificationSettings | F::RetryWorkspaceStateLoad | F::ProjectAggregateAck { .. }
        | F::RefreshUsage | F::AgentSwitch { .. }
        | F::StartupAutoResumeReady { .. } | F::StartupFirstFrame { .. } | F::StartupTerminalReady { .. }
        | F::GetPmRepair { .. } | F::ProjectViewReady { .. } | F::FocusWindow { .. } | F::CycleFocus { .. }
        | F::ActivateWindowTab { .. } | F::UpdateTerminalGrid { .. } | F::UseTerminalHere { .. }
        | F::ListWindows | F::ListFleetPanes | F::LoadPmConversation { .. } | F::LoadHomeConversation { .. }
        | F::LoadToday { .. } | F::LoadPmOverview { .. } | F::LoadContainers { .. }
        | F::LoadLandedMetric { .. } | F::LoadPmReports { .. } | F::LoadPmRequestTask { .. }
        | F::AttachmentUploadFailed { .. } | F::LoadBranches { .. } | F::LoadBoard { .. }
        | F::LoadBoardHistory { .. } | F::LoadProfile { .. } | F::LoadLogs { .. }
        | F::LoadCommandOutput { .. } | F::ReportKnowledgeError { .. } | F::SearchProjectIndex { .. }
        | F::RequestWorkAdvisory { .. } | F::SyncBranchCleanup { .. } | F::RefreshIndexStatus { .. }
        | F::ListResumableAgents { .. } | F::GetUpdateSettings | F::GetHookDoctor { .. } | F::Team { .. }
        | F::ListProjectPictures | F::GetSchedulerProfiles
        | F::GetFirstRunSetup { .. } | F::GetSetupChecks | F::GithubApps { .. } | F::GetExecutionEnvironments
        | F::GetProjectEnvironmentSet | F::OpenScheduler | F::GetUpdateRestartImpact { .. }
        | F::ListAgentVersions { .. } | F::ListCustomAgents | F::ListSupportedAgents | F::ListCustomAgentPresets
        | F::ListAgentBackends { .. } | F::GetSystemSettings | F::GetBoardAuthStatus
        | F::GetProjectBoardConfig { .. } | F::GetMachineSettings | F::GetAutostartStatus
        | F::SaveUiTrace { .. } => Reach::Quiet,
    }
}

/// Holding AI back is safe from a phone. Whatever lets it do more, or loses what
/// held it back, is said at the computer. So is all that is for every project.
fn standing(request: &StandingRequest) -> Reach {
    use StandingRequest as S;
    const HERE: StandingScope = StandingScope::Project;
    match request {
        S::Status => Reach::Read,
        S::Add { scope: HERE, .. }
        | S::AddRule {
            scope: HERE,
            rule: RuleKind::Never | RuleKind::AskFirst,
            ..
        } => Reach::Act,
        S::Add { .. }
        | S::AddRule { .. }
        | S::ChangeRule { .. }
        | S::Withdraw { .. }
        | S::StartAnew { .. } => Reach::Computer,
    }
}

/// The most one file may hold, and all files of one connection.
const MAX_UPLOAD_BYTES: u64 = 50 * 1024 * 1024;
const MAX_UPLOADS_BYTES: u64 = 256 * 1024 * 1024;
/// What an empty one counts for, so that they come to an end too.
const LEAST_UPLOAD_BYTES: u64 = 64 * 1024;
/// Parts that may wait for the disk. The phone sends more once it hears that
/// some were written.
const UPLOAD_PARTS: usize = 16;

/// A file that a phone sends for an agent.
pub struct ScreenUpload {
    pub name: String,
    pub mime_type: Option<String>,
    pub size: u64,
    /// Ends early when the phone stops or its access ends: then nothing is kept.
    pub parts: Mutex<mpsc::Receiver<Vec<u8>>>,
    pub steps: mpsc::Sender<UploadStep>,
}

/// What became of the file so far. Without the last of these it failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UploadStep {
    /// So many bytes are written.
    Written(u64),
    /// The whole file waits under this name for the page to use it.
    Kept(String),
}

struct Arriving {
    id: u64,
    left: u64,
    parts: mpsc::Sender<Vec<u8>>,
    steps: mpsc::Receiver<UploadStep>,
}

/// What a phone gets of one event.
pub enum ForPhone {
    AsIs,
    /// Only the part about the phone's own project.
    Own(Box<BackendEvent>),
    Held,
}

/// Decide about one event for a phone of `project`. The hub adds that it only
/// asks for events of that project or for this very client.
#[rustfmt::skip]
pub fn for_phone(event: &BackendEvent, project: &ProjectKey) -> ForPhone {
    use BackendEvent as B;
    match event {
        B::HubState { hub } => {
            let mut hub = hub.clone();
            hub.projects.retain(|open| open.project_key == project.as_str());
            hub.recent_projects.clear();
            hub.orphan_daemons.clear();
            if let Some(stop) = &mut hub.github_app_stop {
                stop.projects.retain(|name| hub.projects.iter().any(|open| open.project_key == *name));
            }
            hub.github_app_stop = hub.github_app_stop.filter(|stop| !stop.projects.is_empty());
            ForPhone::Own(Box::new(B::HubState { hub }))
        }
        B::DecisionCounts { request_id, projects } => ForPhone::Own(Box::new(B::DecisionCounts {
            request_id: *request_id,
            projects: projects.iter().filter(|count| count.project_key == project.as_str()).cloned().collect(),
        })),
        B::WorkspaceState { workspace } => {
            let mut workspace = workspace.clone();
            workspace.tabs.retain(|tab| tab.project_key == project.as_str());
            workspace.recent_projects.clear();
            ForPhone::Own(Box::new(B::WorkspaceState { workspace }))
        }
        B::StandingInstructions { request_id, lists, error } => ForPhone::Own(Box::new(B::StandingInstructions {
            request_id: *request_id,
            lists: lists.iter().filter(|list| list.scope == StandingScope::Project).cloned().collect(),
            error: error.clone(),
        })),
        B::WorkspaceStateNotice { .. } | B::ProjectExecutionStatus { .. } | B::ProjectOwnerHealth { .. }
        | B::ProjectAgentAggregate { .. } | B::LocalAgentActivity { .. } | B::ActiveWorkProjection { .. }
        | B::ActiveWorkProjectionPatch { .. } | B::TerminalStatus { .. } | B::PaneSendResult { .. }
        | B::WindowCommandError { .. } | B::PmStatus { .. } | B::SchedulerStatus { .. } | B::Themes { .. }
        | B::TaskAdded { .. } | B::FinishedWork { .. } | B::ThemeError { .. } | B::RepositoryLabels { .. }
        | B::SchedulerInbox { .. } | B::SchedulerQueueResult { .. } | B::SchedulerLaunchFailed { .. }
        | B::SchedulerToast { .. } | B::WindowState { .. } | B::RemoteStartWorkBranches { .. }
        | B::KnowledgeEntries { .. } | B::KnowledgeRevision { .. } | B::KnowledgeSearchResults { .. }
        | B::KnowledgeDetail { .. } | B::KnowledgeError { .. } | B::LaunchWizardOpenError { .. }
        | B::SessionHistory { .. } | B::SessionWork { .. } | B::TaskTokens { .. } | B::TaskNotes { .. }
        | B::TaskNoteReply { .. } | B::StartByHandChoices { .. } | B::StartNote { .. }
        | B::MergedChecks { .. } | B::FollowUpTaskResult { .. } | B::StopTaskResult { .. }
        | B::SessionContinueResult { .. } | B::LaunchProgress { .. } | B::TaskNotesChanged {} | B::DecisionResult { .. }
        | B::ProjectBaseBranch { .. } | B::ProjectMemory { .. } => ForPhone::AsIs,
        // Which tools and models this computer has is for its settings.
        B::AgentRoster { roster, request_id } => {
            let mut roster = roster.clone();
            roster.tuning_choices = None;
            // An agent of this computer can work for other projects too.
            let own = |key: &str| key == project.as_str();
            for member in &mut roster.members {
                member.active_assignments.retain(|work| own(&work.project_key));
                let known = &mut member.member;
                known.only_projects.retain(|key| own(key));
                known.pm_project_key = known.pm_project_key.take().filter(|key| own(key));
                if known.last_owner_project_key.as_deref().is_some_and(|key| !own(key)) {
                    known.last_owner_project_key = None;
                    known.last_issue_number = None;
                    known.last_spec_number = None;
                }
            }
            ForPhone::Own(Box::new(B::AgentRoster { roster, request_id: request_id.clone() }))
        }
        B::AgentRosterError { .. } | B::AgentSchedule { .. } | B::AgentScheduleError { .. } | B::Repository { .. } | B::Specs { .. } | B::SpecDetail { .. }
        | B::TaskSpecs { .. } | B::SpecsError { .. } | B::SessionFiles { .. } => ForPhone::AsIs,
        // The rest shows the whole computer, other projects or terminals, or
        // belongs to screens that no phone has so far.
        B::CloseProjectPreview { .. } | B::CloseProjectError { .. } | B::ProjectViewChallenge { .. }
        | B::ProjectViewClosed { .. } | B::ProjectClosed { .. } | B::ProjectNotification { .. }
        | B::NativeNotificationPermission { .. } | B::NotificationSettings { .. }
        | B::OrphanDaemonResult { .. } | B::ProjectStartRefused { .. } | B::SideList { .. }
        | B::NoticeList { .. } | B::ProjectNotFound { .. } | B::WindowList { .. } | B::FleetPaneList { .. }
        | B::AgentSwitch { .. } | B::AgentSwitchError { .. }
        | B::ProviderUsage { .. } | B::LandedMetric { .. } | B::RuntimeHealth { .. }
        | B::TerminalOutput { .. } | B::TerminalPreview { .. } | B::TerminalSnapshot { .. }
        | B::TerminalPhoneGrid { .. } | B::PmConversation { .. } | B::PmReports { .. }
        | B::HomeConversation { .. } | B::HomeMessageResult { .. } | B::Today { .. } | B::PmOverview { .. }
        | B::PmReview { .. } | B::OverallPmStart { .. }
        | B::PmRequestTask { .. } | B::PaneSyncComplete { .. }
        | B::PaneNameResult { .. } | B::PmMessageSendResult { .. } | B::SchedulerScanRequestResult { .. }
        | B::PaneCloseAccepted { .. } | B::PaneCloseResult { .. } | B::PaneHuskRemoved { .. }
        | B::FleetPaneCloseResult { .. } | B::WorkCloseResult { .. } | B::PmRestartRejected { .. }
        | B::PmRepair { .. } | B::PmLaunchProfileResult { .. } | B::SchedulerProfiles { .. }
        | B::Containers { .. } | B::FirstRunSetup { .. }
        | B::ProjectInspected { .. } | B::ProjectInspectionStep { .. } | B::ProjectFolders { .. }
        | B::SetupChecks { .. } | B::GithubApps { .. } | B::FirstRunSetupError { .. }
        | B::ExecutionEnvironments { .. } | B::PoolAccountLoginStarted { .. }
        | B::PoolAccountLoginOutput { .. } | B::PoolAccountLoginFinished { .. } | B::ModelServerLook { .. }
        | B::ExecutionEnvironmentError { .. } | B::SchedulerProfilesWriteFailed { .. }
        | B::AttachmentProgress { .. } | B::BranchEntries { .. } | B::BoardEntries { .. }
        | B::BoardDiscussionState { .. } | B::BoardHistoryPage { .. } | B::ProfileSnapshot { .. }
        | B::ProjectEnvironmentSet { .. } | B::LogEntries { .. } | B::LogStreamGap {} | B::LogEntryAppended { .. }
        | B::LogMessages { .. } | B::LogsExport { .. } | B::CommandOutput { .. }
        | B::ProjectIndexSearchResults { .. } | B::ProjectIndexSearchError { .. }
        | B::WorkAdvisoryResult { .. } | B::BranchCleanupResult { .. } | B::BranchCleanupProgress { .. }
        | B::BranchError { .. } | B::BoardError { .. } | B::ProfileError { .. } | B::LogError { .. }
        | B::ProjectOpenError { .. } | B::ProjectOpened { .. } | B::PickerStarted { .. }
        | B::PickerSelected { .. } | B::PickerCancelled { .. } | B::PickerError { .. } | B::PickerBusy { .. }
        | B::CloneProjectParentSelected { .. } | B::GithubRepositorySearchResults { .. }
        | B::GithubRepositorySearchError { .. } | B::CloneProjectProgress { .. } | B::CloneProjectDone { .. }
        | B::CloneProjectError { .. } | B::LaunchWizardState { .. } | B::WorkspaceResumableAgents { .. }
        | B::WorkspaceResumeAgentError { .. } | B::WorkspaceResumeAgentStarted { .. }
        | B::ContinueWorkOutcome { .. } | B::ProjectIndexStatus { .. } | B::RuntimeHookEvent { .. }
        | B::UpdateState(_) | B::UpdateCheckResult { .. } | B::UpdateProgress { .. } | B::UpdateReady { .. }
        | B::UpdateDownloadStatus { .. } | B::UpdateAutoApply { .. } | B::UpdateApplyPendingPersisted { .. }
        | B::UpdateApplyError { .. } | B::CustomAgentList { .. } | B::SupportedAgentList { .. }
        | B::SupportedAgentMaintenance { .. } | B::AgentVersions { .. } | B::CustomAgentPresetList { .. } | B::CustomAgentSaved { .. }
        | B::CustomAgentDeleted { .. } | B::BackendConnectionResult { .. } | B::CustomAgentError { .. }
        | B::AgentBackendList { .. } | B::AgentBackendSaved { .. } | B::AgentBackendDeleted { .. }
        | B::AgentBackendError { .. } | B::MigrationDetected { .. } | B::MigrationProgress { .. }
        | B::MigrationDone { .. } | B::MigrationError { .. } | B::UpdateSettings { .. } | B::HookDoctor { .. }
        | B::BugReport { .. } | B::DeveloperMode { .. } | B::Team { .. } | B::OwnMachines { .. }
        | B::UpdateRestartImpact { .. } | B::SystemSettings { .. } | B::MachineSettings { .. }
        | B::ProjectsFolderLook { .. } | B::BypassNotice { .. }
        | B::ProjectMark { .. } | B::ProjectPictures { .. } | B::BoardAuthStatus { .. } | B::ProjectBoardConfig { .. }
        | B::SystemSettingsUpdated { .. } | B::SystemSettingsError { .. } | B::AutostartStatus { .. }
        | B::AutostartError { .. } | B::UiTraceSaved { .. } | B::UiTraceError { .. }
        | B::ReleaseNotesPayload { .. } | B::ReleaseNotesError { .. } => ForPhone::Held,
    }
}

/// One admitted request on its way to its effect. `client_id` is the screen's
/// own client, which gets the answer.
#[derive(Clone)]
pub struct MobileScreenRequest {
    pub access: MobileAccess,
    pub client_id: String,
    pub event: FrontendEvent,
}

/// gwt's web pages as one download. The phone keeps it under `hash`, which it
/// works out itself: another computer cannot put its own files in the place.
pub struct ScreenFiles {
    hash: String,
    /// A gzipped JSON object from each path to its text.
    bytes: Vec<u8>,
}

impl ScreenFiles {
    pub fn new<'a>(files: impl IntoIterator<Item = (&'a str, &'a str)>) -> std::io::Result<Self> {
        let files: BTreeMap<_, _> = files.into_iter().collect();
        let bytes = gzip(&serde_json::to_vec(&files)?, Compression::best())?;
        Ok(Self {
            hash: format!("{:x}", Sha256::digest(&bytes)),
            bytes,
        })
    }

    pub fn hash(&self) -> &str {
        &self.hash
    }
}

fn gzip(bytes: &[u8], level: Compression) -> std::io::Result<Vec<u8>> {
    let mut packed = GzEncoder::new(Vec::new(), level);
    packed.write_all(bytes)?;
    packed.finish()
}

/// The longest request a page may send, in as many parts as it takes.
const MAX_ASK_BYTES: usize = 256 * 1024;
/// The most requests of a page in one span of time: far more than a person
/// makes, and than a page needs to open.
const MAX_ASKS: usize = 300;
const ASKS_SPAN: Duration = Duration::from_secs(10);
/// The longest event for a phone, before and after it is packed.
const MAX_EVENT_BYTES: usize = 16 * 1024 * 1024;
const MAX_PACKED_BYTES: usize = 4 * 1024 * 1024;
/// Shorter ones go as they are.
const PACK_FROM_BYTES: usize = 1024;
const CHUNK_BYTES: usize = 12_000;

#[derive(Serialize)]
#[serde(tag = "type")]
enum ScreenFrame<'a> {
    /// A part of an event, or of the files.
    #[serde(rename = "screen_chunk")]
    Chunk {
        id: &'a str,
        index: usize,
        count: usize,
        gzip: bool,
        data_base64: String,
    },
    /// Which files this computer's screens are made of. The phone has them, or
    /// they follow under the id `files`.
    #[serde(rename = "screen_files")]
    Files { hash: &'a str, same: bool },
    /// gwt did not do what the page asked. `why` is one of [`Reach::refusal`].
    #[serde(rename = "screen_refused")]
    Refused { kind: &'a str, why: &'static str },
    /// So much of the file with this `id` is written.
    #[serde(rename = "screen_upload")]
    Upload { id: u64, written: u64 },
    /// It is whole and waits under `upload_id`, or it failed.
    #[serde(rename = "screen_uploaded")]
    Uploaded { id: u64, upload_id: Option<&'a str> },
    /// The events of this page start here; any before were for the last one.
    #[serde(rename = "screen_opened")]
    Opened {},
    /// The page has to connect again.
    #[serde(rename = "screen_closed")]
    Closed {},
}

fn frame(frame: &ScreenFrame) -> Option<String> {
    serde_json::to_string(frame).ok()
}

fn chunks(id: &str, bytes: &[u8], gzip: bool) -> Vec<String> {
    let parts = bytes.chunks(CHUNK_BYTES);
    let count = parts.len();
    parts
        .enumerate()
        .filter_map(|(index, part)| {
            frame(&ScreenFrame::Chunk {
                id,
                index,
                count,
                gzip,
                data_base64: STANDARD.encode(part),
            })
        })
        .collect()
}

/// The screens' side of one phone session: the client they are to gwt, what
/// waits to be sent, and the request that is still arriving.
#[derive(Default)]
pub(crate) struct ScreenLane {
    client: Option<ScreenClient>,
    ready: VecDeque<String>,
    /// These stay when the page starts anew: it asks for them first.
    file_parts: VecDeque<String>,
    /// What became of the phone's own files. It does not end with a page.
    upload_news: VecDeque<String>,
    next: u64,
    arriving: String,
    /// The rest of a request that is too long is not kept.
    too_long: bool,
    asked: VecDeque<Instant>,
    files: Option<(mpsc::Receiver<Arc<ScreenFiles>>, Option<String>)>,
    /// One file at a time.
    upload: Option<Arriving>,
    uploaded: u64,
}

struct ScreenClient {
    hub: ClientHub,
    id: String,
    queue: Arc<ClientQueue>,
}

impl Drop for ScreenClient {
    fn drop(&mut self) {
        self.hub.unregister(&self.id);
    }
}

impl ScreenLane {
    /// The page starts anew: what the one before still waited for is dropped.
    pub(crate) fn open(&mut self, hub: &ClientHub, session: &str, project: &ProjectKey) {
        self.close();
        self.next += 1;
        // Its own name each time, so that nothing meant for the page before
        // reaches this one.
        let id = format!("{session}-screen-{}", self.next);
        self.client = Some(ScreenClient {
            hub: hub.clone(),
            queue: hub.register_phone_screen(id.clone(), project.clone()),
            id,
        });
        self.ready.extend(frame(&ScreenFrame::Opened {}));
    }

    pub(crate) fn close(&mut self) {
        self.client = None;
        self.ready.clear();
        self.arriving.clear();
        self.too_long = false;
        self.asked.clear();
    }

    /// Take one part of what the page asks. `Some` when gwt has to do it.
    pub(crate) fn take(
        &mut self,
        part: &str,
        more: bool,
        access: MobileAccess,
    ) -> Option<MobileProjectRequest> {
        let (client_id, event) = self.admit(part, more)?;
        Some(MobileProjectRequest::Screen(Box::new(
            MobileScreenRequest {
                access,
                client_id,
                event,
            },
        )))
    }

    fn admit(&mut self, part: &str, more: bool) -> Option<(String, FrontendEvent)> {
        let client_id = self.client.as_ref()?.id.clone();
        self.too_long |= self.arriving.len() + part.len() > MAX_ASK_BYTES;
        if self.too_long {
            self.arriving.clear();
        } else {
            self.arriving.push_str(part);
        }
        if more {
            return None;
        }
        let asked = std::mem::take(&mut self.arriving);
        self.asked.retain(|at| at.elapsed() < ASKS_SPAN);
        if self.asked.len() >= MAX_ASKS {
            self.end();
            return None;
        }
        self.asked.push_back(Instant::now());
        if std::mem::take(&mut self.too_long) {
            self.refuse("", "too_long");
            return None;
        }
        // Serde's internally tagged enums also accept positional arrays.
        let event: FrontendEvent = asked
            .trim_start()
            .starts_with('{')
            .then(|| serde_json::from_str(&asked).ok())
            .flatten()?;
        let reach = reach(&event);
        if let Some(why) = reach.refusal() {
            #[derive(serde::Deserialize)]
            struct Kind {
                kind: String,
            }
            if let Ok(Kind { kind }) = serde_json::from_str(&asked) {
                self.refuse(&kind, why);
            }
        }
        matches!(reach, Reach::Read | Reach::Act | Reach::Question).then_some((client_id, event))
    }

    /// A file is about to come, for one of these pages or for the project's
    /// PM. `Some` when it may. It does not end with the page: who sends it
    /// takes it back.
    pub(crate) fn begin_upload(
        &mut self,
        id: u64,
        name: String,
        mime_type: Option<String>,
        size: u64,
    ) -> Option<ScreenUpload> {
        let all = self.uploaded.saturating_add(size.max(LEAST_UPLOAD_BYTES));
        // The phone sends one after the other. It gave up on one that is still
        // here, as an earlier page of it does without a word.
        if let Some(given_up) = self.upload.take() {
            self.uploaded(given_up.id, None);
        }
        if size > MAX_UPLOAD_BYTES || all > MAX_UPLOADS_BYTES {
            self.uploaded(id, None);
            return None;
        }
        self.uploaded = all;
        let (parts, arriving) = mpsc::channel(UPLOAD_PARTS);
        let (told, steps) = mpsc::channel(UPLOAD_PARTS);
        self.upload = Some(Arriving {
            id,
            left: size,
            parts,
            steps,
        });
        Some(ScreenUpload {
            name,
            mime_type,
            size,
            parts: Mutex::new(arriving),
            steps: told,
        })
    }

    /// One part of the file, in order. An empty one takes the file back.
    pub(crate) fn upload_part(&mut self, id: u64, part: Vec<u8>) {
        let Some(upload) = self.upload.as_mut().filter(|upload| upload.id == id) else {
            return;
        };
        let size = part.len() as u64;
        let goes_on = size > 0 && size <= upload.left && upload.parts.try_send(part).is_ok();
        if goes_on {
            upload.left -= size;
        } else {
            self.upload = None;
            self.uploaded(id, None);
        }
    }

    fn uploaded(&mut self, id: u64, upload_id: Option<&str>) {
        self.upload_news
            .extend(frame(&ScreenFrame::Uploaded { id, upload_id }));
    }

    fn refuse(&mut self, kind: &str, why: &'static str) {
        self.ready
            .extend(frame(&ScreenFrame::Refused { kind, why }));
    }

    /// The page hears that it is on its own, and asks again when it can.
    fn end(&mut self) {
        self.close();
        self.ready.extend(frame(&ScreenFrame::Closed {}));
    }

    /// The phone wants the files, unless it has the ones named `have`.
    /// `None` while the last ones are still on their way.
    pub(crate) fn ask_files(&mut self, have: Option<String>) -> Option<MobileProjectRequest> {
        if self.files.is_some() || !self.file_parts.is_empty() {
            return None;
        }
        let (reply, files) = mpsc::channel(1);
        self.files = Some((files, have));
        Some(MobileProjectRequest::ScreenFiles { reply })
    }

    fn push_files(&mut self, files: &ScreenFiles, have: Option<&str>) {
        let same = have == Some(files.hash());
        self.file_parts.clear();
        self.file_parts.extend(frame(&ScreenFrame::Files {
            hash: files.hash(),
            same,
        }));
        if !same {
            self.file_parts.extend(chunks("files", &files.bytes, true));
        }
    }

    /// What goes to the phone next. It is taken once it was sent.
    pub(crate) fn next_frame(&mut self) -> Option<&str> {
        while [&self.file_parts, &self.upload_news, &self.ready]
            .iter()
            .all(|frames| frames.is_empty())
        {
            match self.client.as_ref()?.queue.try_next()? {
                DrainStep::Closed(_) => self.end(),
                DrainStep::Message { payload, kind, .. } => {
                    if !self.push_event(&payload) {
                        self.refuse(kind, "too_long");
                    }
                }
            }
        }
        let first = self.file_parts.front();
        let first = first.or_else(|| self.upload_news.front());
        first.or_else(|| self.ready.front()).map(String::as_str)
    }

    pub(crate) fn sent(&mut self) {
        let sent = self.file_parts.pop_front();
        let sent = sent.or_else(|| self.upload_news.pop_front());
        if sent.is_none() {
            self.ready.pop_front();
        }
    }

    fn push_event(&mut self, payload: &str) -> bool {
        let bytes = payload.as_bytes();
        if bytes.len() > MAX_EVENT_BYTES {
            return false;
        }
        self.next += 1;
        let id = format!("event-{}", self.next);
        if bytes.len() < PACK_FROM_BYTES {
            self.ready.extend(chunks(&id, bytes, false));
            return true;
        }
        match gzip(bytes, Compression::fast()) {
            Ok(packed) if packed.len() <= MAX_PACKED_BYTES => {
                self.ready.extend(chunks(&id, &packed, true));
                true
            }
            _ => false,
        }
    }

    /// Resolves when there may be something new to send. It never resolves
    /// while the phone shows no screen.
    pub(crate) async fn wait(&mut self) {
        let Self {
            client,
            files,
            upload,
            ..
        } = self;
        let queue = client.as_ref().map(|client| client.queue.clone());
        let asked = tokio::select! {
            received = async {
                match files {
                    Some((files, _)) => files.recv().await,
                    None => std::future::pending().await,
                }
            } => received,
            (id, step) = async {
                match upload {
                    Some(upload) => (upload.id, upload.steps.recv().await),
                    None => std::future::pending().await,
                }
            } => return self.told(id, step),
            () = async {
                match &queue {
                    Some(queue) => queue.wait_ready().await,
                    None => std::future::pending().await,
                }
            } => return,
        };
        let have = self.files.take().and_then(|(_, have)| have);
        if let Some(files) = asked {
            self.push_files(&files, have.as_deref());
        }
    }

    fn told(&mut self, id: u64, step: Option<UploadStep>) {
        if let Some(UploadStep::Written(written)) = step {
            self.upload_news
                .extend(frame(&ScreenFrame::Upload { id, written }));
            return;
        }
        self.upload = None;
        match step {
            Some(UploadStep::Kept(upload_id)) => self.uploaded(id, Some(&upload_id)),
            _ => self.uploaded(id, None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn asks(event: serde_json::Value) -> Reach {
        reach(&serde_json::from_value(event).unwrap())
    }

    #[test]
    fn a_phone_works_in_its_project_and_nowhere_else() {
        for (event, expected) in [
            (json!({"kind": "frontend_ready"}), Reach::Read),
            (
                json!({"kind": "create_window", "preset": "issue"}),
                Reach::Read,
            ),
            (
                json!({"kind": "create_window", "preset": "settings"}),
                Reach::Read,
            ),
            // This would open a program.
            (
                json!({"kind": "create_window", "preset": "shell"}),
                Reach::Later,
            ),
            (json!({"kind": "load_specs", "request_id": 1}), Reach::Read),
            (
                json!({"kind": "repository", "request_id": 1, "action": "load"}),
                Reach::Read,
            ),
            // The same screens change what no phone changes so far.
            (
                json!({"kind": "repository", "request_id": 1, "action": "set_auto_cleanup", "mode": null}),
                Reach::Later,
            ),
            // It names projects this page does not show.
            (
                json!({"kind": "repository", "request_id": 1, "action": "unused_projects"}),
                Reach::Later,
            ),
            // Nothing is cleared from a phone.
            (
                json!({"kind": "repository", "request_id": 1, "action": "set_clearing", "allowed": true}),
                Reach::Later,
            ),
            (
                json!({"kind": "repository", "request_id": 1, "action": "clear_saved_work", "commits": []}),
                Reach::Later,
            ),
            (
                json!({"kind": "repository", "request_id": 1, "action": "set_projects_aside", "manifest": "", "projects": [], "all": true}),
                Reach::Later,
            ),
            (
                json!({"kind": "agent_roster", "action": {"kind": "read"}}),
                Reach::Read,
            ),
            (
                json!({"kind": "agent_roster", "action": {"kind": "resize", "size": 2}}),
                Reach::Later,
            ),
            (
                json!({"kind": "agent_schedule", "action": {"kind": "read"}}),
                Reach::Read,
            ),
            (json!({"kind": "list_issue_monitor"}), Reach::Read),
            (
                json!({"kind": "add_task", "request_id": 1, "title": "One"}),
                Reach::Act,
            ),
            (
                json!({"kind": "answer_decision", "id": "", "request_id": 1, "decision_id": "a", "answer": "1"}),
                Reach::Question,
            ),
            // The phone's own terminal types, under its own checks.
            (
                json!({"kind": "terminal_input", "id": "a", "data": "x"}),
                Reach::Later,
            ),
            // It names any project of the computer.
            (
                json!({"kind": "home_answer_decision", "project_key": "a", "decision_id": "a", "answer": "1", "request_id": 1}),
                Reach::Computer,
            ),
            (
                json!({"kind": "add_pool_account", "tool": "claude"}),
                Reach::Computer,
            ),
            (json!({"kind": "apply_update_restart_now"}), Reach::Computer),
            (
                json!({"kind": "set_project_autonomy", "running": true}),
                Reach::Act,
            ),
            (
                json!({"kind": "set_project_autonomy", "running": true, "automatic": true}),
                Reach::Computer,
            ),
            // It loads a Session by a name that no project is checked against.
            (
                json!({"kind": "resume_workspace_agent", "session_id": "a"}),
                Reach::Later,
            ),
            // A page on a phone starts nothing that waits for the computer's.
            (json!({"kind": "startup_auto_resume_ready"}), Reach::Quiet),
        ] {
            assert_eq!(asks(event.clone()), expected, "{event}");
        }
    }

    #[test]
    fn a_phone_holds_ai_back_and_never_lets_it_do_more() {
        let standing = |mut request: serde_json::Value| {
            request["kind"] = "standing_instructions".into();
            request["request_id"] = 1.into();
            asks(request)
        };
        let rule = |scope: &str, rule: &str| {
            standing(json!({"action": "add_rule", "scope": scope, "text": "a", "rule": rule}))
        };
        assert_eq!(standing(json!({"action": "status"})), Reach::Read);
        assert_eq!(rule("project", "never"), Reach::Act);
        assert_eq!(rule("project", "ask_first"), Reach::Act);
        assert_eq!(rule("project", "go_ahead"), Reach::Computer);
        assert_eq!(rule("every_project", "never"), Reach::Computer);
        for (request, expected) in [
            (
                json!({"action": "add", "scope": "project", "text": "a"}),
                Reach::Act,
            ),
            (
                json!({"action": "add", "scope": "every_project", "text": "a"}),
                Reach::Computer,
            ),
            (
                json!({"action": "change_rule", "scope": "project", "id": "a", "text": "a", "rule": "never"}),
                Reach::Computer,
            ),
            (
                json!({"action": "withdraw", "scope": "project", "id": "a"}),
                Reach::Computer,
            ),
            (
                json!({"action": "start_anew", "scope": "project"}),
                Reach::Computer,
            ),
        ] {
            assert_eq!(standing(request.clone()), expected, "{request}");
        }
        for (enabled, expected) in [(true, Reach::Computer), (false, Reach::Act)] {
            assert_eq!(
                asks(json!({"kind": "set_issue_monitor_autonomous_mode", "enabled": enabled})),
                expected
            );
        }
    }

    #[test]
    fn the_rules_of_every_project_stay_on_the_computer() {
        let list = |scope| crate::standing_instructions::StandingList {
            scope,
            items: Vec::new(),
            unreadable: false,
            missing: false,
            file: None,
            put_aside: None,
        };
        let event = BackendEvent::StandingInstructions {
            request_id: 1,
            lists: vec![
                list(StandingScope::EveryProject),
                list(StandingScope::OverallPm),
                list(StandingScope::Project),
            ],
            error: None,
        };
        let project = ProjectKey::parse("0123456789abcdef").unwrap();
        let ForPhone::Own(event) = for_phone(&event, &project) else {
            panic!("it comes in a copy");
        };
        let event = serde_json::to_value(&event).unwrap();
        assert_eq!(event["lists"].as_array().unwrap().len(), 1);
        assert_eq!(event["lists"][0]["scope"], "project");
    }

    #[test]
    fn the_agent_history_comes_without_what_this_computer_can_run() {
        let mut roster: crate::protocol::AgentRosterView = serde_json::from_value(json!({
            "project_key": "0123456789abcdef", "revision": 1, "members": [], "capacity": 1,
            "past_contributors": [], "past_complete": true, "by_session": {},
        }))
        .unwrap();
        roster.tuning_choices = Some(Vec::new());
        let work = |key: &str| json!({"project_key": key, "project_name": key, "session_id": key, "issue_number": 7, "state": "Running"});
        roster.members = serde_json::from_value(json!([{
            "agent_member_id": "one", "name": "Fuji", "created_at": "2026-12-30T00:00:00Z",
            "last_issue_number": 9, "last_owner_project_key": "fedcba9876543210",
            "active_assignments": [work("0123456789abcdef"), work("fedcba9876543210")],
            "history": [],
        }]))
        .unwrap();
        let event = BackendEvent::AgentRoster {
            roster,
            request_id: None,
        };
        let project = ProjectKey::parse("0123456789abcdef").unwrap();
        let ForPhone::Own(event) = for_phone(&event, &project) else {
            panic!("it comes in a copy");
        };
        assert!(serde_json::to_value(&event).unwrap()["roster"]["tuning_choices"].is_null());
        let sent = serde_json::to_string(&event).unwrap();
        assert!(sent.contains("0123456789abcdef"));
        assert!(
            !sent.contains("fedcba9876543210"),
            "another project: {sent}"
        );
    }

    #[test]
    fn a_page_that_asks_without_end_is_cut_off() {
        let hub = ClientHub::default();
        let project = ProjectKey::parse("0123456789abcdef").unwrap();
        let mut lane = ScreenLane::default();
        lane.open(&hub, "phone", &project);
        lane.sent();
        // Longer than any request, in parts: only the last one is answered.
        let part = "x".repeat(MAX_ASK_BYTES / 2);
        for more in [true, true, true, false] {
            assert!(lane.admit(&part, more).is_none());
        }
        assert!(lane.next_frame().unwrap().contains("too_long"));
        lane.sent();
        let ask = r#"{"kind":"list_issue_monitor"}"#;
        for _ in 0..MAX_ASKS - 1 {
            assert!(lane.admit(ask, false).is_some());
        }
        assert!(lane.admit(ask, false).is_none());
        assert!(lane.next_frame().unwrap().contains("screen_closed"));
        assert!(lane.admit(ask, false).is_none(), "until it connects again");
        assert_eq!(hub.scope("phone-screen-1"), None);
    }

    #[tokio::test]
    async fn one_file_comes_at_a_time_and_only_whole() {
        let hub = ClientHub::default();
        let project = ProjectKey::parse("0123456789abcdef").unwrap();
        let mut lane = ScreenLane::default();
        // One for the PM needs no page.
        let upload = lane.begin_upload(1, "a".into(), None, 1).unwrap();
        lane.open(&hub, "phone", &project);
        lane.sent();
        lane.close();
        assert!(
            !upload.steps.is_closed(),
            "a page that ends takes none along"
        );
        lane.upload_part(1, Vec::new());
        assert!(upload.steps.is_closed());
        lane.sent();
        let told = |lane: &mut ScreenLane| {
            let frame = lane.next_frame().map(str::to_owned);
            lane.sent();
            serde_json::from_str::<serde_json::Value>(&frame.unwrap()).unwrap()
        };
        let failed = |id| json!({"type": "screen_uploaded", "id": id, "upload_id": null});

        assert!(lane
            .begin_upload(2, "a".into(), None, MAX_UPLOAD_BYTES + 1)
            .is_none());
        assert_eq!(told(&mut lane), failed(2));
        let given_up = lane.begin_upload(4, "b".into(), None, 1).unwrap();
        let upload = lane.begin_upload(3, "a.txt".into(), None, 5).unwrap();
        assert!(given_up.steps.is_closed(), "the next one takes its place");
        assert_eq!(told(&mut lane), failed(4));
        lane.upload_part(4, vec![1]);
        lane.upload_part(3, b"wo".to_vec());
        lane.upload_part(3, b"rds".to_vec());
        for part in [&b"wo"[..], b"rds"] {
            assert_eq!(upload.parts.lock().unwrap().try_recv().unwrap(), part);
        }
        upload.steps.send(UploadStep::Written(5)).await.unwrap();
        lane.wait().await;
        // A page that starts anew meanwhile does not take the news of it along.
        lane.open(&hub, "phone", &project);
        lane.close();
        assert_eq!(
            told(&mut lane),
            json!({"type": "screen_upload", "id": 3, "written": 5})
        );
        upload
            .steps
            .send(UploadStep::Kept("kept".into()))
            .await
            .unwrap();
        lane.wait().await;
        assert_eq!(
            told(&mut lane),
            json!({"type": "screen_uploaded", "id": 3, "upload_id": "kept"})
        );

        // More than it said, more than may wait, and one that is taken back.
        for (id, parts) in [
            (5, vec![vec![0; 21]]),
            (6, vec![vec![0]; UPLOAD_PARTS + 1]),
            (7, vec![Vec::new()]),
        ] {
            let upload = lane.begin_upload(id, "a".into(), None, 20).unwrap();
            for part in parts {
                lane.upload_part(id, part);
            }
            assert_eq!(told(&mut lane), failed(id));
            assert!(upload.steps.is_closed(), "nobody waits for it any more");
        }
        // The disk is full, or the thread did not start.
        drop(lane.begin_upload(8, "a".into(), None, 20).unwrap());
        lane.wait().await;
        assert_eq!(told(&mut lane), failed(8));
        let upload = lane.begin_upload(9, "a".into(), None, 20).unwrap();
        drop(lane);
        assert!(upload.steps.is_closed(), "the connection ended");
    }
}
