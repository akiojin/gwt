//! The computer's own screens on a paired phone (Issue #6476, FR-048 to FR-055).
//!
//! The phone's page shows gwt's web pages in a frame that has no keys and no
//! network. What a page there asks reaches this computer through the phone's
//! authenticated session, as a client of the one project the session is for.
//! Two tables decide what passes: [`reach`] for what a page asks and
//! [`for_phone`] for what gwt tells it. Neither has a rest: a new kind of
//! request or event does not build until someone decided about it.

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    io::Write as _,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use base64::{engine::general_purpose::STANDARD, Engine as _};
use flate2::{write::GzEncoder, Compression};
use gwt_core::{
    repo_hash::ProjectKey, update::pending_version_is_newer, usage::UsageState, user_rule::RuleKind,
};
use serde::Serialize;
use serde_json::value::{to_raw_value, RawValue};
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;

use crate::{
    agent_names::AgentRosterAction,
    execution_environments::keeps_one_account,
    knowledge_bridge::{knowledge_detail_section, KnowledgeDetailView},
    mobile_project::{MobileAccess, MobileProjectRequest},
    preset::WindowPreset,
    project_transport::{ClientHub, ClientQueue, DrainStep},
    protocol::{
        BackendEvent, ExecutionEnvironmentsView, FrontendEvent, ModelServerAction,
        PoolAccountDeletionImpact,
    },
    repository_screen::RepositoryRequest,
    scheduler::AgentScheduleAction,
    standing_instructions::{StandingRequest, StandingScope},
    update_drain::{BlockedWork, UpdateBlocker},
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
pub const SCREENS: [PhoneScreen; 9] = [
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
    PhoneScreen {
        id: "environments",
        name: Some("Tools and accounts"),
    },
    PhoneScreen {
        id: "updates",
        name: Some("gwt updates"),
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
    /// Stops what runs, or may not be taken back: only with `"sure": true`,
    /// which the page sends once the person said yes a second time.
    Sure,
    /// Stays on the computer for good: who may connect, sign-ins, folders,
    /// and what an agent or the owner of a terminal asks.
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
            Self::Sure => Some("sure"),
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
        F::GetUpdateSettings | F::GetUpdateRestartImpact { .. } | F::OpenReleaseNotes { .. } => Reach::Read,
        F::CheckForUpdates | F::ApplyUpdateStart | F::CancelUpdateDownload { .. } | F::ApplyUpdateLater
        | F::ApplyUpdateWhenIdle | F::CancelUpdateAutoApply | F::SetAutoApplyUpdates { .. }
        | F::SetUpdateHours { .. } => Reach::Act,
        // An older gwt may not read what this one saved.
        F::ApplyUpdateToVersion { version } if pending_version_is_newer(version, env!("CARGO_PKG_VERSION")) => Reach::Act,
        F::ApplyUpdateToVersion { .. } | F::ApplyUpdateRestartNow => Reach::Sure,
        F::StandingInstructions { request, .. } => standing(request),
        // The accounts of the whole computer, as on the computer itself
        // (FR-073).
        F::GetExecutionEnvironments | F::RefreshUsage => Reach::Read,
        // It signs out the account that is here, for good.
        F::SignInPoolAccount { account_id } if keeps_one_account(account_id) => Reach::Sure,
        F::DeletePoolAccount { .. } | F::DeleteExecutionEnvironment { .. }
        | F::ModelServer { action: ModelServerAction::Delete { .. } } => Reach::Sure,
        F::AddPoolAccount { .. } | F::SignInPoolAccount { .. } | F::SaveCopilotAccount { .. }
        | F::SaveApiKeyAccount { .. } | F::PoolAccountLoginInput { .. } | F::ClosePoolAccountLogin { .. }
        | F::ModelServer { .. } | F::MovePoolAccount { .. } | F::UsePoolAccount { .. }
        | F::SetAccountOrder { .. } | F::SetAccountUsed { .. } | F::RenamePoolAccount { .. }
        | F::ResumeNextPoolAccount { .. } | F::SetPmExecutionEnvironments { .. }
        | F::SetClaudeAccountUsageEnabled { .. }
        | F::UpdateExecutionEnvironment { runtime: None, .. } => Reach::Act,
        // How much runs at once, and nothing else of the whole computer.
        F::GetMachineSettings => Reach::Read,
        F::UpdateMachineSettings { change } if change.only_tasks_at_once() => Reach::Act,
        F::UpdateMachineSettings { .. } => Reach::Computer,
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
        | F::StartToolSignIn { .. }
        // The screens ask for the steps of an update one by one, and show
        // gwt's own log in the page.
        | F::ApplyUpdate | F::OpenUpdateLog { .. }
        | F::OpenServerUrl { .. } | F::StartMigration { .. } | F::SkipMigration { .. }
        | F::QuitMigration { .. } | F::BoardProviderSignIn { .. } | F::BoardProviderSignOut { .. }
        | F::LookAtProjectsFolder { .. } | F::UpdateAutostart { .. } => Reach::Computer,
        F::UpdateNotificationSettings { .. } | F::MarkNotices { .. }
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
        | F::SetProjectMark { .. }
        | F::SetProjectEnvironmentSet { .. } | F::AddExecutionEnvironment { .. }
        // How a tool runs says also whether it asks before it acts.
        | F::UpdateExecutionEnvironment { .. }
        | F::SetProjectAccounts { .. } | F::SetProjectRunsOn { .. } | F::SetProjectEnvironmentDocker { .. }
        | F::SetAgentExecutionEnvironments { .. }
        | F::SchedulerProfilesSet { .. } | F::SetSchedulerMaxActiveAgents { .. }
        | F::SchedulerQueueAdopt { .. }
        | F::SchedulerConfigureIssue { .. } | F::SchedulerConfigureProfile | F::MaintainSupportedAgent { .. }
        | F::KeepAgentVersion { .. } | F::UseOfficialAgent { .. }
        | F::SetAgentAutoUpdate { .. } | F::AddCustomAgentFromPreset { .. } | F::UpdateCustomAgent { .. }
        | F::DeleteCustomAgent { .. } | F::TestBackendConnection { .. } | F::AddAgentBackend { .. }
        | F::UpdateAgentBackend { .. } | F::DeleteAgentBackend { .. } | F::TestAgentBackendConnection { .. }
        | F::UpdateBoardProviderConfig { .. } | F::UpdateBoardOauthPort { .. }
        | F::UpdateBoardDiscussions { .. } | F::UpdateProjectBoardConfig { .. }
        | F::UpdateSystemSettings { .. }
        | F::CloseWork { .. } => Reach::Later,
        F::RefreshOrphanDaemons | F::ProjectClientAttention { .. } | F::NativeNotificationPermission { .. }
        | F::GetNotificationSettings | F::RetryWorkspaceStateLoad | F::ProjectAggregateAck { .. }
        | F::AgentSwitch { .. }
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
        | F::ListResumableAgents { .. } | F::GetHookDoctor { .. } | F::Team { .. }
        | F::ListProjectPictures | F::GetSchedulerProfiles
        | F::GetFirstRunSetup { .. } | F::GetSetupChecks | F::GithubApps { .. }
        | F::GetProjectEnvironmentSet | F::OpenScheduler
        | F::ListAgentVersions { .. } | F::ListCustomAgents | F::ListSupportedAgents | F::ListCustomAgentPresets
        | F::ListAgentBackends { .. } | F::GetSystemSettings | F::GetBoardAuthStatus
        | F::GetProjectBoardConfig { .. } | F::GetAutostartStatus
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
        B::MachineSettings { worker_count, lower_when_busy, error, .. } =>
            ForPhone::Own(Box::new(tasks_at_once(*worker_count, *lower_when_busy, error.as_deref()))),
        B::SchedulerStatus { status } => {
            let mut status = status.clone();
            if let Some(drain) = &mut status.update_drain {
                drain.blocking = waits_for(&drain.blocking, project);
            }
            ForPhone::Own(Box::new(B::SchedulerStatus { status }))
        }
        B::UpdateSettings { project_root, status } => {
            let mut status = status.clone();
            if let Some(drain) = &mut status.update_drain {
                drain.blocking = waits_for(&drain.blocking, project);
            }
            for result in status.last_apply_result.iter_mut().chain(&mut status.history) {
                result.target_exe = None;
            }
            ForPhone::Own(Box::new(B::UpdateSettings { project_root: project_root.clone(), status }))
        }
        B::UpdateRestartImpact { request_id, blocking, continuing_agents, error, .. } => {
            let blocking = waits_for(blocking, project);
            let own: BTreeSet<_> = blocking.iter().filter_map(UpdateBlocker::task).collect();
            ForPhone::Own(Box::new(B::UpdateRestartImpact {
                request_id: request_id.clone(),
                blocking,
                issue_numbers: own.into_iter().collect(),
                continuing_agents: *continuing_agents,
                error: error.clone(),
            }))
        }
        B::UpdateReady { version, .. } => ForPhone::Own(Box::new(B::UpdateReady {
            version: version.clone(),
            asset_path: String::new(),
        })),
        B::UpdateApplyError { message, stage, reason, .. } => ForPhone::Own(Box::new(B::UpdateApplyError {
            message: message.clone(),
            stage: stage.clone(),
            reason: reason.clone(),
            log_path: None,
        })),
        B::UpdateState(_) | B::UpdateCheckResult { .. } | B::UpdateProgress { .. } | B::UpdateDownloadStatus { .. }
        | B::UpdateAutoApply { .. } | B::UpdateApplyPendingPersisted { .. }
        | B::ReleaseNotesPayload { .. } | B::ReleaseNotesError { .. } => ForPhone::AsIs,
        B::ExecutionEnvironments { view } => ForPhone::Own(Box::new(B::ExecutionEnvironments {
            view: Box::new(accounts(view, project)),
        })),
        B::ExecutionEnvironmentError { message, .. } => ForPhone::Own(Box::new(B::ExecutionEnvironmentError {
            message: without_paths(message),
            project_root: None,
        })),
        B::ModelServerLook { address, company, look, error } => ForPhone::Own(Box::new(B::ModelServerLook {
            address: address.clone(),
            company: company.clone(),
            look: look.clone(),
            error: error.as_deref().map(without_paths),
        })),
        // They go to the page that asked for the sign-in, and to no other.
        B::PoolAccountLoginStarted { .. } | B::PoolAccountLoginOutput { .. } | B::PoolAccountLoginFinished { .. } => ForPhone::AsIs,
        // What is left of each account. What a session used names its project.
        B::ProviderUsage { accounts, consumption, providers, .. } => {
            let mut accounts = accounts.clone();
            for account in &mut accounts {
                if let UsageState::Unavailable { reason } | UsageState::Unknown { reason } = &mut account.state {
                    *reason = without_paths(reason);
                }
            }
            ForPhone::Own(Box::new(B::ProviderUsage {
                accounts,
                sessions: Vec::new(),
                consumption: consumption.clone(),
                providers: providers.clone(),
            }))
        }
        // It answers a change that was not saved, and can name what stands there.
        B::SystemSettingsError { .. } => ForPhone::Own(Box::new(B::SystemSettingsError { message: UNREADABLE_SETTINGS.into() })),
        // The text of every Issue is for the scheduler; no page shows it.
        B::SchedulerInbox { items } => {
            let mut items = items.clone();
            for item in &mut items {
                item.issue.body = None;
            }
            ForPhone::Own(Box::new(B::SchedulerInbox { items }))
        }
        B::KnowledgeDetail { id, knowledge_kind, request_id, detail } => match shorter_task(detail) {
            Some(detail) => ForPhone::Own(Box::new(B::KnowledgeDetail {
                id: id.clone(),
                knowledge_kind: *knowledge_kind,
                request_id: *request_id,
                detail,
            })),
            None => ForPhone::AsIs,
        },
        // [`work_list`] takes the history out of the two lists of work, which
        // come here as text most of the time.
        B::WorkspaceStateNotice { .. } | B::ProjectExecutionStatus { .. } | B::ProjectOwnerHealth { .. }
        | B::ProjectAgentAggregate { .. } | B::LocalAgentActivity { .. } | B::ActiveWorkProjection { .. }
        | B::ActiveWorkProjectionPatch { .. } | B::TerminalStatus { .. } | B::PaneSendResult { .. }
        | B::WindowCommandError { .. } | B::PmStatus { .. } | B::Themes { .. }
        | B::TaskAdded { .. } | B::FinishedWork { .. } | B::ThemeError { .. } | B::RepositoryLabels { .. }
        | B::SchedulerQueueResult { .. } | B::SchedulerLaunchFailed { .. }
        | B::SchedulerToast { .. } | B::WindowState { .. } | B::RemoteStartWorkBranches { .. }
        | B::KnowledgeEntries { .. } | B::KnowledgeRevision { .. } | B::KnowledgeSearchResults { .. }
        | B::KnowledgeError { .. } | B::LaunchWizardOpenError { .. }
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
        | B::OrphanDaemonResult { .. } | B::ProjectStartRefused { .. } | B::SideList { .. } | B::TaskStandings { .. }
        | B::NoticeList { .. } | B::ProjectNotFound { .. } | B::WindowList { .. } | B::FleetPaneList { .. }
        | B::AgentSwitch { .. } | B::AgentSwitchError { .. }
        | B::LandedMetric { .. } | B::RuntimeHealth { .. }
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
        | B::SchedulerProfilesWriteFailed { .. }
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
        | B::CustomAgentList { .. } | B::SupportedAgentList { .. }
        | B::SupportedAgentMaintenance { .. } | B::AgentVersions { .. } | B::CustomAgentPresetList { .. } | B::CustomAgentSaved { .. }
        | B::CustomAgentDeleted { .. } | B::BackendConnectionResult { .. } | B::CustomAgentError { .. }
        | B::AgentBackendList { .. } | B::AgentBackendSaved { .. } | B::AgentBackendDeleted { .. }
        | B::AgentBackendError { .. } | B::MigrationDetected { .. } | B::MigrationProgress { .. }
        | B::MigrationDone { .. } | B::MigrationError { .. } | B::HookDoctor { .. }
        | B::BugReport { .. } | B::DeveloperMode { .. } | B::Team { .. } | B::OwnMachines { .. }
        | B::SystemSettings { .. }
        | B::ProjectsFolderLook { .. } | B::BypassNotice { .. }
        | B::ProjectMark { .. } | B::ProjectPictures { .. } | B::BoardAuthStatus { .. } | B::ProjectBoardConfig { .. }
        | B::SystemSettingsUpdated { .. } | B::AutostartStatus { .. }
        | B::AutostartError { .. } | B::UiTraceSaved { .. } | B::UiTraceError { .. } => ForPhone::Held,
    }
}

/// Whether what goes to every page goes to a phone too. An update is about the
/// whole computer, and the phone that asked for it follows it.
pub(crate) fn for_every_phone(event: &BackendEvent) -> bool {
    use BackendEvent as B;
    matches!(
        event,
        B::UpdateState(_)
            | B::UpdateCheckResult { .. }
            | B::UpdateProgress { .. }
            | B::UpdateReady { .. }
            | B::UpdateDownloadStatus { .. }
            | B::UpdateAutoApply { .. }
            | B::UpdateApplyPendingPersisted { .. }
            | B::UpdateApplyError { .. }
            | B::ProviderUsage { .. }
    )
}

/// How a phone hears of a project that is not its own.
const ANOTHER_PROJECT: &str = "Another project";

/// The accounts of this computer as a phone of `project` sees them (FR-073):
/// all of them and what can be added, no folder, and of other projects only
/// that they use an account.
fn accounts(view: &ExecutionEnvironmentsView, project: &ProjectKey) -> ExecutionEnvironmentsView {
    let mut view = view.clone();
    let own = |key: &str| key == project.as_str();
    view.active_sessions
        .retain(|session| session.project_key.as_deref().is_some_and(own));
    let known: BTreeSet<_> = (view.active_sessions.iter())
        .map(|session| session.title.clone())
        .collect();
    let of_this_project = |impact: &mut PoolAccountDeletionImpact| {
        for title in &mut impact.sessions {
            if !known.contains(title) {
                *title = crate::words::said("A task of another project");
            }
        }
    };
    let root = view
        .project
        .as_ref()
        .map(|project| project.project_root.clone());
    for (index, row) in view.project_accounts.iter_mut().enumerate() {
        if !own(&row.project_key) {
            row.project_key = format!("elsewhere-{index}");
            row.title = ANOTHER_PROJECT.into();
        }
    }
    for account in &mut view.accounts {
        account.delete_impact.iter_mut().for_each(of_this_project);
    }
    for environment in &mut view.environments {
        environment
            .delete_impact
            .iter_mut()
            .for_each(of_this_project);
        for used in &mut environment.projects {
            if Some(&used.project_root) != root.as_ref() {
                used.title = ANOTHER_PROJECT.into();
            }
            used.project_root.clear();
        }
        if let Some(settings) = &mut environment.tool_settings {
            settings.path = None;
        }
        if let Some(problem) = &mut environment.settings_problem {
            problem.path.clear();
            problem.reason = without_paths(&problem.reason);
        }
    }
    if let Some(project) = &mut view.project {
        project.project_root.clear();
    }
    view.agent_priorities.clear();
    view
}

/// What gwt says, without the folders of this computer in it: a folder names
/// the person who uses it.
fn without_paths(text: &str) -> String {
    let is_path = |word: &str| {
        let opens = |part: char| !part.is_alphanumeric() && !"/~\\".contains(part);
        let word = word.trim_start_matches(opens);
        let drive = word.as_bytes().get(1..3);
        word.starts_with(['/', '~'])
            || word.starts_with("\\\\")
            || drive.is_some_and(|drive| drive == b":\\" || drive == b":/")
    };
    if !text.split_whitespace().any(is_path) {
        return text.to_owned();
    }
    // A folder can have a space in it, so what follows one on its line may be
    // the rest of it.
    let lines = text.lines().map(|line| {
        let before: Vec<_> = line
            .split_whitespace()
            .take_while(|word| !is_path(word))
            .collect();
        if before.len() == line.split_whitespace().count() {
            return line.to_owned();
        }
        format!("{} … (the rest is on the computer)", before.join(" "))
            .trim_start()
            .to_owned()
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// What an update waits for, as a phone of `project` hears it: all of it, and
/// of the other projects only that there is something.
fn waits_for(blocking: &[UpdateBlocker], project: &ProjectKey) -> Vec<UpdateBlocker> {
    let known = |work: &BlockedWork| match work.project_key.as_deref() {
        Some(key) if key != project.as_str() => BlockedWork {
            elsewhere: true,
            ..Default::default()
        },
        _ => work.clone(),
    };
    let shown = blocking.iter().enumerate().map(|(index, blocker)| {
        let mut blocker = blocker.clone();
        match &mut blocker {
            UpdateBlocker::ActivePane {
                window_id,
                label,
                work,
                ..
            } => {
                *work = known(work);
                if work.elsewhere {
                    *window_id = format!("elsewhere-{index}");
                    label.clear();
                }
            }
            UpdateBlocker::ActiveExecution { worktree, work } => {
                *work = known(work);
                worktree.clear();
            }
            UpdateBlocker::PendingAcquireClaim { .. }
            | UpdateBlocker::HeldVerificationLease { .. } => {}
        }
        blocker
    });
    shown.collect()
}

const UNREADABLE_SETTINGS: &str =
    "gwt cannot read or save its settings. Look at them on the computer";

/// Of the settings of the whole computer a phone gets how much runs at once.
/// The rest is as on a computer where nobody chose anything.
fn tasks_at_once(
    worker_count: Option<usize>,
    lower_when_busy: bool,
    error: Option<&str>,
) -> BackendEvent {
    use crate::machine_settings::MachineSettingsError::InvalidWorkerCount;
    // Any other reason can name what stands in the settings.
    let about_the_number = InvalidWorkerCount.to_string();
    BackendEvent::MachineSettings {
        worker_count,
        lower_when_busy,
        only_tasks_at_once: true,
        error: error.map(|error| match error == about_the_number {
            true => about_the_number.clone(),
            false => UNREADABLE_SETTINGS.into(),
        }),
        settings_directory: String::new(),
        projects_folder: None,
        projects_folder_note: None,
        open_screen: Default::default(),
        terminal_shell: None,
        terminal_shells: Vec::new(),
        measurement_enabled: true,
        measurement_retention_days: 0,
        worktree_cleanup: Default::default(),
        daily_tokens_millions: None,
        speed: crate::agent_names::TraitSpeed::Normal,
        paid_speed_allowed: false,
        registration_notice: false,
        overall_pm_notice: false,
        bypass_question: None,
        earlier_personalities: Vec::new(),
    }
}

/// The most text of one task that a phone gets. It comes twice, as it was
/// written and as the page draws it.
const MAX_TASK_TEXT_BYTES: usize = 2 * 1024 * 1024;

/// A task whose comments are longer than that comes with the newest of them,
/// and says how many there are before. Its own texts all come.
fn shorter_task(detail: &KnowledgeDetailView) -> Option<KnowledgeDetailView> {
    let bytes = |own: bool| {
        let sections = detail.sections.iter();
        let of_kind = sections.filter(move |section| section.comment.is_none() == own);
        of_kind.map(|section| section.body.len())
    };
    let mut left = MAX_TASK_TEXT_BYTES.saturating_sub(bytes(true).sum());
    let fits = |bytes: &usize| {
        let fits = *bytes <= left;
        left = left.saturating_sub(*bytes);
        fits
    };
    let all = bytes(false).count();
    let earlier = all - bytes(false).rev().take_while(fits).count();
    if earlier == 0 {
        return None;
    }
    let mut detail = detail.clone();
    let mut before = earlier;
    detail.sections.retain(|section| {
        let goes = section.comment.is_some() && before > 0;
        before -= usize::from(goes);
        !goes
    });
    let title = match earlier {
        1 => "1 earlier comment is not shown here".to_string(),
        _ => format!("{earlier} earlier comments are not shown here"),
    };
    detail.sections.push(knowledge_detail_section(
        crate::words::said(&title),
        crate::words::said(
            "This task is too long to show all of it here. Open it on the computer to read the rest.",
        ),
    ));
    Some(detail)
}

/// Work of the past that a phone gets: the newest of it.
const PAST_WORK_SHOWN: usize = 50;
/// The most that the list of work may hold.
const MAX_WORK_LIST_BYTES: usize = 8 * 1024 * 1024;

/// The list of work as the pages show it. It comes with everything that ever
/// happened in the project, which is most of it and grows without end, so only
/// the newest of that goes along.
fn work_list(payload: &str) -> Option<String> {
    let mut event: BTreeMap<&str, &RawValue> = serde_json::from_str(payload).ok()?;
    let projection = event.get("projection")?.get();
    let mut projection: BTreeMap<&str, &RawValue> = serde_json::from_str(projection).ok()?;
    // Both lists have the newest first.
    let rows = |name: &str| -> Option<Vec<&RawValue>> {
        serde_json::from_str(projection.get(name)?.get()).ok()
    };
    let now = rows("active_works")?;
    let mut room = MAX_WORK_LIST_BYTES;
    let shown = now.iter().take_while(|row| {
        let fits = row.get().len() <= room;
        room = room.saturating_sub(row.get().len());
        fits
    });
    let shown = shown.count();
    if shown < now.len() {
        tracing::info!(
            target: "gwt::mobile_screen",
            shown, of = now.len(), bytes = payload.len(),
            "a phone gets the newest part of the list of work"
        );
    }
    let mut past = rows("works").unwrap_or_default();
    past.truncate(PAST_WORK_SHOWN);
    past.retain(|row| {
        let fits = row.get().len() <= room;
        room = room.saturating_sub(row.get().len());
        fits
    });
    let (now, past) = (to_raw_value(&now[..shown]).ok()?, to_raw_value(&past).ok()?);
    let none = to_raw_value(&[(); 0]).ok()?;
    projection.insert("active_works", &now);
    projection.insert("works", &past);
    if shown > 0 {
        projection.insert("journal_entries", &none);
    }
    let projection = to_raw_value(&projection).ok()?;
    event.insert("projection", &projection);
    serde_json::to_string(&event).ok()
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
    /// gwt did not do what the page asked: `why` is one of [`Reach::refusal`].
    /// Or it is `too_long`: an event of that `kind`, or, without one, what the
    /// page asked.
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
    /// The whole length of it. Once it is too long the rest is not kept.
    arrived: usize,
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
        self.arrived = 0;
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
        self.arrived = self.arrived.saturating_add(part.len());
        if self.arrived > MAX_ASK_BYTES {
            self.arriving.clear();
        } else {
            self.arriving.push_str(part);
        }
        if more {
            return None;
        }
        let asked = std::mem::take(&mut self.arriving);
        let bytes = std::mem::take(&mut self.arrived);
        self.asked.retain(|at| at.elapsed() < ASKS_SPAN);
        if self.asked.len() >= MAX_ASKS {
            self.end();
            return None;
        }
        self.asked.push_back(Instant::now());
        if bytes > MAX_ASK_BYTES {
            tracing::warn!(target: "gwt::mobile_screen", bytes, "a request of a phone is too long");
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
            struct Beside {
                kind: String,
                #[serde(default)]
                sure: serde_json::Value,
            }
            let Beside { kind, sure } = serde_json::from_str(&asked).ok()?;
            if reach != Reach::Sure || sure != true {
                self.refuse(&kind, why);
                return None;
            }
        }
        let goes = matches!(
            reach,
            Reach::Read | Reach::Act | Reach::Question | Reach::Sure
        );
        goes.then_some((client_id, event))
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
                    let shorter = kind
                        .starts_with("active_work_projection")
                        .then(|| work_list(&payload))
                        .flatten();
                    self.push_event(kind, shorter.as_deref().unwrap_or(&payload));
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

    fn push_event(&mut self, kind: &str, payload: &str) {
        let bytes = payload.as_bytes();
        self.next += 1;
        let id = format!("event-{}", self.next);
        if bytes.len() < PACK_FROM_BYTES {
            return self.ready.extend(chunks(&id, bytes, false));
        }
        let packed = (bytes.len() <= MAX_EVENT_BYTES)
            .then(|| gzip(bytes, Compression::fast()).ok())
            .flatten();
        match packed {
            Some(packed) if packed.len() <= MAX_PACKED_BYTES => {
                self.ready.extend(chunks(&id, &packed, true));
            }
            packed => {
                // Its kind and how long it is, never what is in it.
                tracing::warn!(
                    target: "gwt::mobile_screen",
                    kind,
                    bytes = bytes.len(),
                    packed_bytes = packed.map(|packed| packed.len()),
                    "an event is too long for a phone and was not sent"
                );
                self.refuse(kind, "too_long");
            }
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

    /// mobile-remote-access AC-084.
    #[test]
    fn a_phone_works_with_the_accounts_as_the_computer_does() {
        for (event, expected) in [
            (json!({"kind": "get_execution_environments"}), Reach::Read),
            (
                json!({"kind": "add_pool_account", "tool": "claude"}),
                Reach::Act,
            ),
            (
                json!({"kind": "sign_in_pool_account", "account_id": "codex-2"}),
                Reach::Act,
            ),
            // It signs out the one that is here.
            (
                json!({"kind": "sign_in_pool_account", "account_id": "agy"}),
                Reach::Sure,
            ),
            (
                json!({"kind": "pool_account_login_input", "login_id": "a", "data": "x"}),
                Reach::Act,
            ),
            (
                json!({"kind": "close_pool_account_login", "login_id": "a"}),
                Reach::Act,
            ),
            (
                json!({"kind": "save_copilot_account", "login": "a", "token": "b"}),
                Reach::Act,
            ),
            (
                json!({"kind": "save_api_key_account", "tool": "claude", "key": "b"}),
                Reach::Act,
            ),
            (
                json!({"kind": "model_server", "action": {"kind": "look", "company": "zai"}}),
                Reach::Act,
            ),
            (
                json!({"kind": "set_account_used", "account_id": "a", "on": false}),
                Reach::Act,
            ),
            (
                json!({"kind": "delete_pool_account", "account_id": "a"}),
                Reach::Sure,
            ),
            (
                json!({"kind": "model_server", "action": {"kind": "delete", "id": "a"}}),
                Reach::Sure,
            ),
            // A tool's own sign-in belongs to the first start of gwt.
            (
                json!({"kind": "start_tool_sign_in", "tool": "claude"}),
                Reach::Computer,
            ),
        ] {
            assert_eq!(asks(event.clone()), expected, "{event}");
        }
    }

    /// mobile-remote-access AC-085.
    #[test]
    fn a_phone_sees_the_accounts_without_folders_and_other_projects() {
        use crate::execution_environments::{
            EnvironmentKind, RuntimeOptions, ToolSettings, ToolSettingsProblem,
        };
        use crate::protocol::{
            ExecutionEnvironmentProjectView, ExecutionEnvironmentView, PoolAccountSessionView,
            PoolExecutionAccountView, ProjectAccountsView,
        };
        let own = "0123456789abcdef";
        let session = |key: &str, title: &str| PoolAccountSessionView {
            id: key.into(),
            title: title.into(),
            is_pm: false,
            execution_account: PoolExecutionAccountView {
                account_id: "opencode".into(),
            },
            account_switches: Vec::new(),
            other_account_ids: Vec::new(),
            issue_number: None,
            project_key: Some(key.into()),
        };
        let uses = |key: &str, title: &str| ProjectAccountsView {
            project_key: key.into(),
            title: title.into(),
            same: true,
            accounts: Vec::new(),
            takes_later: true,
            sign_ins_only: false,
        };
        let view = ExecutionEnvironmentsView {
            active_sessions: vec![
                session(own, "Claude Code · #7 · mine"),
                session("fedcba9876543210", "Claude Code · #9 · hidden-work"),
            ],
            project_accounts: vec![uses(own, "mine"), uses("fedcba9876543210", "hidden-work")],
            environments: vec![ExecutionEnvironmentView {
                id: "opencode".into(),
                name: "OpenCode".into(),
                kind: EnvironmentKind::Via,
                account_id: "opencode".into(),
                account_name: "OpenCode".into(),
                via_tool: "opencode".into(),
                via_tool_name: "OpenCode".into(),
                runtime: RuntimeOptions::default(),
                tool_installed: true,
                delete_blocked_reason: None,
                runtime_read_only_reason: None,
                tool_settings: Some(ToolSettings {
                    path: Some("/Users/somebody/.config/opencode.json".into()),
                    values: Vec::new(),
                }),
                settings_problem: Some(ToolSettingsProblem {
                    path: "/Users/somebody/.config/opencode.json".into(),
                    line: Some(3),
                    reason: "A comma is missing.".into(),
                }),
                projects: vec![ExecutionEnvironmentProjectView {
                    project_root: "/Users/somebody/hidden-work".into(),
                    title: "hidden-work".into(),
                    priority: 1,
                }],
                delete_impact: Some(PoolAccountDeletionImpact {
                    sessions: vec![
                        "Claude Code · #7 · mine".into(),
                        "Claude Code · #9 · hidden-work".into(),
                    ],
                    ..Default::default()
                }),
            }],
            ..Default::default()
        };
        let project = ProjectKey::parse(own).unwrap();
        let shown = |event: BackendEvent| match for_phone(&event, &project) {
            ForPhone::Own(event) => serde_json::to_string(&event).unwrap(),
            _ => panic!("it comes in a copy"),
        };
        let sent = shown(BackendEvent::ExecutionEnvironments {
            view: Box::new(view),
        });
        for hidden in ["hidden-work", "somebody", "fedcba9876543210"] {
            assert!(!sent.contains(hidden), "{hidden}: {sent}");
        }
        for told in [
            "#7",
            "Another project",
            &crate::words::said("A task of another project"),
            "comma",
        ] {
            assert!(sent.contains(told), "{told}: {sent}");
        }
        let sent = shown(BackendEvent::ExecutionEnvironmentError {
            message: "Could not write /Users/somebody/Library/Application Support/x".into(),
            project_root: Some("/Users/somebody/hidden-work".into()),
        });
        assert!(sent.contains("Could not write …"), "{sent}");
        assert!(
            !sent.contains("somebody") && !sent.contains("Support"),
            "{sent}"
        );
        let plain = "This key is already added as Claude API. See https://claude.ai/settings";
        assert_eq!(without_paths(plain), plain);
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

    /// mobile-remote-access FR-059: how much runs at once, whatever else the
    /// same settings hold.
    #[test]
    fn a_phone_changes_how_much_runs_at_once_and_nothing_else_of_the_computer() {
        let change = |mut fields: serde_json::Value| {
            fields["kind"] = "update_machine_settings".into();
            asks(fields)
        };
        for allowed in [
            json!({"worker_count": 5}),
            json!({"lower_when_busy": false}),
            json!({"worker_count": 5, "lower_when_busy": true}),
        ] {
            assert_eq!(change(allowed.clone()), Reach::Act, "{allowed}");
        }
        for other in [
            json!({"speed": "fast"}),
            json!({"paid_speed_allowed": true}),
            json!({"terminal_shell": "/bin/sh"}),
            json!({"projects_folder": "/tmp"}),
            json!({"open_screen": "home"}),
            json!({"measurement_enabled": false}),
            json!({"measurement_retention_days": 7}),
            json!({"worktree_cleanup": "auto"}),
            json!({"daily_tokens_millions": 1}),
            json!({"registration_notice_read": true}),
            json!({"overall_pm_notice_read": true}),
        ] {
            assert_eq!(change(other.clone()), Reach::Computer, "{other}");
            let mut mixed = other;
            mixed["worker_count"] = 5.into();
            assert_eq!(change(mixed.clone()), Reach::Computer, "{mixed}");
        }
        assert_eq!(change(json!({})), Reach::Computer);
        for event in [
            json!({"kind": "update_system_settings", "language": "en"}),
            json!({"kind": "set_issue_monitor_autonomous_mode", "enabled": true}),
        ] {
            assert!(asks(event.clone()).refusal().is_some(), "{event}");
        }
    }

    #[test]
    fn a_phone_reads_how_much_runs_at_once_and_nothing_else_of_the_computer() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let said = crate::machine_settings::get_event(&temp.path().join("config.toml"), None);
        let project = ProjectKey::parse("0123456789abcdef").unwrap();
        let ForPhone::Own(event) = for_phone(&said, &project) else {
            panic!("the settings are not cut for the phone");
        };
        let sent = serde_json::to_value(&event).unwrap();
        assert_eq!(sent["lower_when_busy"], true);
        assert_eq!(sent["settings_directory"], "");
        assert_eq!(sent["terminal_shells"], json!([]));
        assert_eq!(sent.get("projects_folder"), None);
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

    /// Everything that waits for the phone: the events as its page reads them,
    /// and the frames that are none.
    fn arrives(lane: &mut ScreenLane) -> (Vec<serde_json::Value>, Vec<serde_json::Value>) {
        use std::io::Read as _;
        let (mut events, mut rest, mut parts) = (Vec::new(), Vec::new(), Vec::new());
        while let Some(frame) = lane.next_frame().map(str::to_owned) {
            lane.sent();
            let frame: serde_json::Value = serde_json::from_str(&frame).unwrap();
            if frame["type"] != "screen_chunk" {
                rest.push(frame);
                continue;
            }
            parts.extend(
                STANDARD
                    .decode(frame["data_base64"].as_str().unwrap())
                    .unwrap(),
            );
            if frame["index"].as_u64().unwrap() + 1 < frame["count"].as_u64().unwrap() {
                continue;
            }
            let packed = std::mem::take(&mut parts);
            let mut text = String::new();
            if frame["gzip"] == true {
                flate2::read::GzDecoder::new(packed.as_slice())
                    .read_to_string(&mut text)
                    .unwrap();
            } else {
                text = String::from_utf8(packed).unwrap();
            }
            events.push(serde_json::from_str(&text).unwrap());
        }
        (events, rest)
    }

    fn phone_and_hub() -> (ClientHub, ProjectKey, ScreenLane) {
        let hub = ClientHub::default();
        let project = ProjectKey::parse("0123456789abcdef").unwrap();
        let mut lane = ScreenLane::default();
        lane.open(&hub, "phone", &project);
        lane.sent();
        (hub, project, lane)
    }

    /// The list of work as the hub gets it, with rows of about `bytes` each.
    fn work_sent(now: usize, past: usize, bytes: usize) -> serde_json::Value {
        use crate::project_transport::{DispatchTarget, PreparedActiveWorkKind};
        let (hub, project, mut lane) = phone_and_hub();
        let rows = |name: &str, count: usize| -> Vec<_> {
            let text = "work ".repeat(bytes / 5);
            (0..count)
                .map(|row| json!({"id": format!("{name}-{row}"), "summary": text}))
                .collect()
        };
        let event = json!({"kind": "active_work_projection", "projection": {
            "id": "one", "title": "\"Alpha\" 日本語", "active_work_count": now,
            "active_works": rows("now", now), "works": rows("past", past),
            "journal_entries": rows("journal", 1), "agents": [],
        }});
        hub.dispatch_prepared_active_work(
            PreparedActiveWorkKind::Full,
            Arc::from(event.to_string()),
            DispatchTarget::Project(project),
        );
        let (mut events, rest) = arrives(&mut lane);
        assert_eq!((events.len(), rest), (1, Vec::new()), "it arrives");
        assert_eq!(events[0]["kind"], "active_work_projection");
        assert_eq!(events[0]["projection"]["title"], "\"Alpha\" 日本語");
        assert_eq!(events[0]["projection"]["active_work_count"], now);
        events.remove(0)["projection"].take()
    }

    #[test]
    fn a_long_past_does_not_keep_the_list_of_work_from_a_phone() {
        // 2,000 works of the past with 10 kB each: longer than any event may be.
        let sent = work_sent(3, 2_000, 10_000);
        assert_eq!(sent["active_works"].as_array().unwrap().len(), 3);
        assert_eq!(sent["active_works"][2]["id"], "now-2");
        // Of the past only the last comes along.
        assert_eq!(sent["works"].as_array().unwrap().len(), PAST_WORK_SHOWN);
        assert_eq!(sent["works"][0]["id"], "past-0", "the newest are first");
        assert_eq!(sent["journal_entries"], json!([]));

        let sent = work_sent(0, 2_000, 10_000);
        let past = sent["works"].as_array().unwrap();
        assert_eq!(past.len(), PAST_WORK_SHOWN);
        assert_eq!(past[0]["id"], "past-0", "the newest are first");
        assert_eq!(sent["journal_entries"].as_array().unwrap().len(), 1);

        // More work than fits: the newest of it.
        let sent = work_sent(2_000, 0, 10_000);
        let now = sent["active_works"].as_array().unwrap();
        assert!((700..2_000).contains(&now.len()), "{}", now.len());
        assert_eq!(now[0]["id"], "now-0");
    }

    #[test]
    fn a_phone_gets_the_tasks_without_the_texts_of_their_issues() {
        let items = serde_json::from_value(json!([{
            "issue": {"number": 7, "title": "One", "labels": [], "state": "open", "body": "the whole text"},
            "state": "queued", "claim_id": null, "blocked_by_owner": null,
            "claim_expires_at": null, "launched_window_id": null,
        }]))
        .unwrap();
        let (hub, project, mut lane) = phone_and_hub();
        hub.dispatch(vec![crate::project_transport::OutboundEvent::project(
            project,
            BackendEvent::SchedulerInbox { items },
        )]);
        let (events, _) = arrives(&mut lane);
        assert_eq!(events[0]["items"][0]["issue"]["title"], "One");
        assert!(!events[0].to_string().contains("the whole text"));
    }

    /// mobile-remote-access FR-071.
    #[test]
    fn a_phone_updates_gwt_as_the_computer_does() {
        for (event, expected) in [
            (json!({"kind": "get_update_settings"}), Reach::Read),
            (
                json!({"kind": "get_update_restart_impact", "request_id": "a"}),
                Reach::Read,
            ),
            (
                json!({"kind": "open_release_notes", "id": "a", "focus_version": null}),
                Reach::Read,
            ),
            (json!({"kind": "check_for_updates"}), Reach::Act),
            (json!({"kind": "apply_update_start"}), Reach::Act),
            (json!({"kind": "cancel_update_download"}), Reach::Act),
            (json!({"kind": "apply_update_later"}), Reach::Act),
            (json!({"kind": "apply_update_when_idle"}), Reach::Act),
            (json!({"kind": "cancel_update_auto_apply"}), Reach::Act),
            (
                json!({"kind": "set_auto_apply_updates", "enabled": true}),
                Reach::Act,
            ),
            // It stops what runs.
            (json!({"kind": "apply_update_restart_now"}), Reach::Sure),
            // An older one may not read what this one saved.
            (
                json!({"kind": "apply_update_to_version", "version": "1.0.0"}),
                Reach::Sure,
            ),
            (
                json!({"kind": "apply_update_to_version", "version": "999.0.0"}),
                Reach::Act,
            ),
            (json!({"kind": "apply_update"}), Reach::Computer),
            (json!({"kind": "open_update_log"}), Reach::Computer),
            (
                json!({"kind": "set_update_hours", "hours": "night"}),
                Reach::Act,
            ),
        ] {
            assert_eq!(asks(event.clone()), expected, "{event}");
        }
    }

    #[test]
    fn a_restart_from_a_phone_needs_a_second_yes() {
        let (_, _, mut lane) = phone_and_hub();
        for (ask, goes) in [
            (json!({"kind": "apply_update_restart_now"}), false),
            (
                json!({"kind": "apply_update_restart_now", "sure": false}),
                false,
            ),
            (
                json!({"kind": "apply_update_restart_now", "sure": "true"}),
                false,
            ),
            (
                json!({"kind": "apply_update_restart_now", "sure": true}),
                true,
            ),
        ] {
            assert_eq!(lane.admit(&ask.to_string(), false).is_some(), goes, "{ask}");
            let refused = json!({"type": "screen_refused", "kind": "apply_update_restart_now", "why": "sure"});
            let told = if goes { Vec::new() } else { vec![refused] };
            assert_eq!(arrives(&mut lane), (Vec::new(), told), "{ask}");
        }
    }

    #[test]
    fn a_phone_hears_of_an_update_and_of_nothing_else_for_every_page() {
        use crate::project_transport::OutboundEvent;
        let (hub, _, mut lane) = phone_and_hub();
        hub.dispatch(vec![
            OutboundEvent::broadcast(BackendEvent::UpdateReady {
                version: "9.9.9".into(),
                asset_path: "/Users/someone/.gwt/updates/gwt".into(),
            }),
            OutboundEvent::broadcast(BackendEvent::UpdateApplyError {
                message: None,
                stage: Some("Download asset".into()),
                reason: Some("No network".into()),
                log_path: Some("/Users/someone/.gwt/logs/update.log".into()),
            }),
            OutboundEvent::broadcast(BackendEvent::AutostartError {
                message: "a".into(),
            }),
        ]);
        let (events, _) = arrives(&mut lane);
        let kinds: Vec<_> = events.iter().map(|event| event["kind"].clone()).collect();
        assert_eq!(kinds, ["update_ready", "update_apply_error"]);
        assert_eq!(events[1]["reason"], "No network");
        assert!(!format!("{events:?}").contains("someone"), "{events:?}");
    }

    #[test]
    fn what_an_update_waits_for_names_the_tasks_of_the_phones_own_project() {
        use crate::update_drain::{BlockedWork, UpdateBlocker};
        let of = |project: &str, issue_number, title: &str| BlockedWork {
            project_key: Some(project.into()),
            issue_number: Some(issue_number),
            title: Some(title.into()),
            elsewhere: false,
        };
        let (own, other) = ("0123456789abcdef", "fedcba9876543210");
        let blocking = vec![
            UpdateBlocker::ActivePane {
                window_id: "tab-1::agent-1".into(),
                label: "gwt: Mine".into(),
                state: crate::persistence::WindowState::Running,
                work: of(own, 7, "Mine"),
            },
            UpdateBlocker::ActivePane {
                window_id: "tab-2::agent-1".into(),
                label: "Secret: Theirs".into(),
                state: crate::persistence::WindowState::Running,
                work: of(other, 8, "Theirs"),
            },
            UpdateBlocker::ActiveExecution {
                worktree: "/Users/someone/gwt/work/issue-9".into(),
                work: of(own, 9, "Mine too"),
            },
            UpdateBlocker::ActiveExecution {
                worktree: "/Users/someone/secret/work/issue-10".into(),
                work: of(other, 10, "Theirs too"),
            },
        ];
        let event = BackendEvent::UpdateRestartImpact {
            request_id: "a".into(),
            blocking,
            issue_numbers: vec![7, 8, 9, 10],
            continuing_agents: 1,
            error: None,
        };
        let project = ProjectKey::parse(own).unwrap();
        let ForPhone::Own(event) = for_phone(&event, &project) else {
            panic!("it comes in a copy");
        };
        let sent = serde_json::to_value(&event).unwrap();
        assert_eq!(sent["blocking"].as_array().unwrap().len(), 4, "all count");
        assert_eq!(sent["issue_numbers"], json!([7, 9]));
        assert_eq!(sent["blocking"][2]["title"], "Mine too");
        assert_eq!(sent["blocking"][1]["elsewhere"], true);
        assert_eq!(sent["blocking"][0].get("elsewhere"), None);
        let text = sent.to_string();
        for hidden in ["Theirs", "Secret", "someone", other, "tab-2"] {
            assert!(!text.contains(hidden), "{hidden}: {text}");
        }
    }

    fn task(comments: &[usize]) -> KnowledgeDetailView {
        let mut detail: KnowledgeDetailView = serde_json::from_value(json!({
            "number": 7, "title": "One", "subtitle": "", "state": "open", "labels": [],
            "sections": [], "launch_issue_number": 7,
        }))
        .unwrap();
        detail
            .sections
            .push(knowledge_detail_section("Description", "What it is about"));
        for (index, bytes) in comments.iter().enumerate() {
            let mut section =
                knowledge_detail_section(format!("Comment {}", index + 1), "a".repeat(*bytes));
            section.comment = Some(Default::default());
            detail.sections.push(section);
        }
        detail
    }

    #[test]
    fn a_long_task_comes_with_its_newest_comments() {
        assert!(shorter_task(&task(&[1_000; 100])).is_none());
        let titles = |comments: &[usize]| -> Vec<String> {
            let detail = shorter_task(&task(comments)).unwrap();
            detail.sections.into_iter().map(|one| one.title).collect()
        };
        let half = MAX_TASK_TEXT_BYTES / 2;
        assert_eq!(
            titles(&[1, half, half, half]),
            [
                "Description",
                "Comment 4",
                &crate::words::said("3 earlier comments are not shown here")
            ],
            "none of the earlier ones comes out of its place"
        );
        assert_eq!(
            titles(&[half * 2, half, 1]),
            [
                "Description",
                "Comment 2",
                "Comment 3",
                &crate::words::said("1 earlier comment is not shown here")
            ]
        );
    }

    #[test]
    fn what_is_too_long_is_told_and_only_its_length_is_logged() {
        use tracing_subscriber::prelude::*;

        #[derive(Clone, Default)]
        struct Log(Arc<Mutex<String>>);
        impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Log {
            fn on_event(
                &self,
                event: &tracing::Event<'_>,
                _: tracing_subscriber::layer::Context<'_, S>,
            ) {
                let mut log = self.0.lock().unwrap();
                event.record(
                    &mut |field: &tracing::field::Field, value: &dyn std::fmt::Debug| {
                        log.push_str(&format!("{field}={value:?} "));
                    },
                );
            }
        }

        let log = Log::default();
        let subscriber = tracing_subscriber::registry().with(log.clone());
        let (hub, project, mut lane) = phone_and_hub();
        let event = BackendEvent::ThemeError {
            request_id: 1,
            message: "secret ".repeat(MAX_EVENT_BYTES / 7 + 1),
        };
        let bytes = serde_json::to_string(&event).unwrap().len();
        hub.dispatch(vec![crate::project_transport::OutboundEvent::project(
            project, event,
        )]);
        let refused = |kind| json!({"type": "screen_refused", "kind": kind, "why": "too_long"});
        tracing::subscriber::with_default(subscriber, || {
            assert_eq!(
                arrives(&mut lane),
                (Vec::new(), vec![refused("theme_error")])
            );
            assert!(lane
                .admit(&"secret ".repeat(MAX_ASK_BYTES), false)
                .is_none());
            assert_eq!(arrives(&mut lane), (Vec::new(), vec![refused("")]));
            assert!(
                lane.admit(r#"{"kind":"list_issue_monitor"}"#, false)
                    .is_some(),
                "the next one is short"
            );
        });
        let log = log.0.lock().unwrap();
        assert!(log.contains(r#"kind="theme_error""#), "{log}");
        assert!(log.contains(&format!("bytes={bytes} ")), "{log}");
        assert!(
            log.contains(&format!("bytes={} ", MAX_ASK_BYTES * 7)),
            "{log}"
        );
        assert!(!log.contains("secret"));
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
