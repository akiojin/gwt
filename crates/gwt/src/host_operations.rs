//! Screen actions the project's PM can ask the running gwt to perform
//! (Issue #7518, frontend-protocol FR-086).
//!
//! Each row of [`TABLE`] names one [`FrontendEvent`]. The running gwt sends it
//! through the same event loop a browser uses, so an operation has no logic of
//! its own: what the screen does is what the PM gets. Adding a row, its
//! catalog name and its ledger line is all a new operation needs.
//!
//! [`Access::Confirm`] rows change nothing until the user approved that exact
//! run on its Decide card. [`OWNER_ONLY`] lists what the PM is never offered.

use std::{
    path::{Path, PathBuf},
    sync::LazyLock,
};

use gwt_core::pm_authorization::{
    self as authority, Authorization, ConfirmationText, ConfirmedAuthorization, OperationIntent,
    OperationScope,
};
use gwt_core::pm_change::ChangeRow;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::protocol::FrontendEvent;

/// Route served by the running gwt, authorized by its control token.
pub const HOST_OPERATION_CONTROL_PATH: &str = "/internal/operations/run";
pub const HOST_OPERATION_MAX_BODY_BYTES: usize = 64 * 1024;
const MAX_PARAMS_BYTES: usize = 8 * 1024;
const MAX_REASON_CHARS: usize = 500;
/// The window id of an event the PM sends about the machine's environment
/// variable sets: it has none, and is answered without any variable.
pub const NO_WINDOW: &str = "pm-operation";
const MAX_SET_NAME_CHARS: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// Changes nothing and is not audited.
    Read,
    /// Runs under PM authority; audited like the other PM operations.
    Run,
    /// Runs once, after the user approved this exact run.
    Confirm,
}

/// Which connection the event arrives on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// The machine-wide Hub: works without an open project.
    Machine,
    /// The PM's own open project.
    Project,
}

#[derive(Debug)]
pub struct HostOperation {
    pub name: &'static str,
    /// The `FrontendEvent` variant this operation sends.
    pub event: &'static str,
    pub access: Access,
    pub reach: Reach,
    /// Every accepted parameter; anything else is refused.
    pub params: &'static [&'static str],
    /// `BackendEvent` kinds that answer the event. Empty when the screen gets
    /// no answer either: the operation is then accepted, not observed.
    pub replies: &'static [&'static str],
    /// Read operation whose result is recorded as the state before the run.
    pub snapshot: Option<&'static str>,
    /// What the run does, in the words the user reads on the Decide card.
    pub effect: &'static str,
}

const fn read(
    name: &'static str,
    event: &'static str,
    reach: Reach,
    params: &'static [&'static str],
    replies: &'static [&'static str],
) -> HostOperation {
    HostOperation {
        name,
        event,
        access: Access::Read,
        reach,
        params,
        replies,
        snapshot: None,
        effect: "",
    }
}

const SYSTEM_SETTINGS: &[&str] = &["system_settings_updated", "system_settings_error"];

const MACHINE_SETTINGS: &[&str] = &["machine_settings"];
const ENVIRONMENT_SETS: &[&str] = &["profile_snapshot", "profile_error"];
const NOTIFICATION_SETTINGS: &[&str] = &["notification_settings"];
const CONTAINER_USE: &[&str] = &["execution_environments", "execution_environment_error"];

/// Sorted by name, like the operation catalog.
pub const TABLE: &[HostOperation] = &[
    HostOperation {
        name: "agent.backend.delete",
        event: "DeleteAgentBackend",
        access: Access::Confirm,
        reach: Reach::Machine,
        params: &["agent", "id"],
        replies: &["agent_backend_deleted", "agent_backend_error"],
        snapshot: Some("agent.backend.list"),
        effect: "Deletes this saved backend, including its stored key, from this computer.",
    },
    read(
        "agent.backend.list",
        "ListAgentBackends",
        Reach::Machine,
        &["agent"],
        &["agent_backend_list"],
    ),
    HostOperation {
        name: "agent.custom.delete",
        event: "DeleteCustomAgent",
        access: Access::Confirm,
        reach: Reach::Machine,
        params: &["agent_id"],
        replies: &["custom_agent_deleted", "custom_agent_error"],
        snapshot: Some("agent.custom.list"),
        effect: "Deletes this custom agent definition from this computer.",
    },
    read(
        "agent.custom.list",
        "ListCustomAgents",
        Reach::Machine,
        &[],
        &["custom_agent_list", "custom_agent_error"],
    ),
    HostOperation {
        name: "agent.tool.auto_update.set",
        event: "SetAgentAutoUpdate",
        access: Access::Confirm,
        reach: Reach::Machine,
        params: &["agent_id", "enabled"],
        replies: &["supported_agent_list", "supported_agent_maintenance"],
        snapshot: None,
        effect: "Changes whether gwt updates the installed AI tools on this computer by itself.",
    },
    read(
        "agent.tool.list",
        "ListSupportedAgents",
        Reach::Machine,
        &[],
        &["supported_agent_list"],
    ),
    HostOperation {
        name: "agent.tool.maintain",
        event: "MaintainSupportedAgent",
        access: Access::Confirm,
        reach: Reach::Machine,
        params: &["agent_id", "action"],
        replies: &["supported_agent_maintenance"],
        snapshot: None,
        effect: "Installs or updates this AI tool on this computer.",
    },
    HostOperation {
        name: "container.change",
        event: "ChangeContainer",
        access: Access::Confirm,
        reach: Reach::Project,
        params: &["folder", "service", "action"],
        replies: &["containers"],
        snapshot: Some("container.list"),
        effect: "Starts, stops, restarts or makes again this container of the project. All but starting it also stops the agents and programs that run inside. Making it again also drops what was changed inside the container; named volumes stay.",
    },
    read(
        "container.list",
        "LoadContainers",
        Reach::Project,
        &[],
        &["containers"],
    ),
    read(
        "metrics.landed",
        "LoadLandedMetric",
        Reach::Project,
        &[],
        &["landed_metric"],
    ),
    HostOperation {
        name: "pane.restart",
        event: "RestartWindow",
        access: Access::Confirm,
        reach: Reach::Project,
        params: &["id"],
        replies: &[],
        snapshot: Some("pane.restart.candidates"),
        effect: "Starts this stopped agent again in its own window, with its saved conversation. It uses its account's limits, or is billed where that account is billed for each use.",
    },
    read(
        "pane.restart.candidates",
        "ListWindows",
        Reach::Project,
        &[],
        &["window_list"],
    ),
    HostOperation {
        name: "pm.loop_interval.set",
        event: "SetPmLoopInterval",
        access: Access::Confirm,
        reach: Reach::Project,
        params: &["loop_interval_secs"],
        replies: &["pm_status"],
        snapshot: None,
        effect: "Changes how often the PM checks the project. A shorter interval uses more of the plan's limits.",
    },
    HostOperation {
        name: "pm.theme.delete",
        event: "DeleteTheme",
        access: Access::Confirm,
        reach: Reach::Project,
        params: &["number"],
        replies: &["themes", "theme_error"],
        snapshot: None,
        effect: "Deletes this theme by closing its GitHub Issue as not planned.",
    },
    read(
        "project.base_branch.read",
        "GetProjectBaseBranch",
        Reach::Project,
        &[],
        &["project_base_branch"],
    ),
    HostOperation {
        name: "project.base_branch.set",
        event: "SetProjectBaseBranch",
        access: Access::Confirm,
        reach: Reach::Project,
        params: &["branch"],
        replies: &["project_base_branch"],
        snapshot: Some("project.base_branch.read"),
        effect: "Changes the branch new tasks of this project start from and are merged into, or goes back to the one gwt takes by itself.",
    },
    HostOperation {
        name: "project.clone",
        event: "CloneProjectStart",
        access: Access::Confirm,
        reach: Reach::Machine,
        params: &["url", "parent_path"],
        replies: &["clone_project_done", "clone_project_error"],
        snapshot: None,
        effect: "Downloads this repository into a new folder on this computer and opens it as a project.",
    },
    read(
        "project.container_use.read",
        "GetExecutionEnvironments",
        Reach::Project,
        &[],
        CONTAINER_USE,
    ),
    HostOperation {
        name: "project.container_use.set",
        event: "SetProjectEnvironmentDocker",
        access: Access::Confirm,
        reach: Reach::Project,
        params: &["environment_id", "docker_service", "docker_lifecycle_intent"],
        replies: CONTAINER_USE,
        snapshot: Some("project.container_use.read"),
        effect: "Changes in which container of this project gwt starts the next agents that use this account, or goes back to the project's earlier setting. Agents that run now stay where they are. Restart and Recreate also stop what runs in that container each time an agent starts.",
    },
    read(
        "project.environment_set.read",
        "GetProjectEnvironmentSet",
        Reach::Project,
        &[],
        &["project_environment_set"],
    ),
    HostOperation {
        name: "project.environment_set.set",
        event: "SetProjectEnvironmentSet",
        access: Access::Confirm,
        reach: Reach::Project,
        params: &["name"],
        replies: &["project_environment_set"],
        snapshot: Some("project.environment_set.read"),
        effect: "Changes which saved environment variables, keys included, the project's next agents receive.",
    },
    HostOperation {
        name: "project.mark.set",
        event: "SetProjectMark",
        access: Access::Confirm,
        reach: Reach::Project,
        params: &["mark"],
        replies: &["project_mark"],
        snapshot: None,
        effect: "Changes the mark of this project in the navigation, or goes back to the one from its name.",
    },
    read(
        "repository.labels",
        "GetRepositoryLabels",
        Reach::Project,
        &["refresh"],
        &["repository_labels"],
    ),
    read(
        "repository.search",
        "GithubRepositorySearch",
        Reach::Machine,
        &["query"],
        &[
            "github_repository_search_results",
            "github_repository_search_error",
        ],
    ),
    HostOperation {
        name: "settings.agent_resource.set",
        event: "UpdateSystemSettings",
        access: Access::Confirm,
        reach: Reach::Machine,
        params: &["agent_resource"],
        replies: SYSTEM_SETTINGS,
        snapshot: Some("settings.system.read"),
        effect: "Changes the CPU and build limits gwt applies to every agent on this computer.",
    },
    read(
        "settings.autostart.read",
        "GetAutostartStatus",
        Reach::Machine,
        &[],
        &["autostart_status", "autostart_error"],
    ),
    HostOperation {
        name: "settings.autostart.set",
        event: "UpdateAutostart",
        access: Access::Confirm,
        reach: Reach::Machine,
        params: &["enabled"],
        replies: &["autostart_status", "autostart_error"],
        snapshot: Some("settings.autostart.read"),
        effect: "Changes whether gwt starts when you sign in to this computer.",
    },
    read(
        "settings.board_auth.read",
        "GetBoardAuthStatus",
        Reach::Machine,
        &[],
        &["board_auth_status"],
    ),
    HostOperation {
        name: "settings.board_provider.set",
        event: "UpdateSystemSettings",
        access: Access::Confirm,
        reach: Reach::Machine,
        params: &["board_provider"],
        replies: SYSTEM_SETTINGS,
        snapshot: Some("settings.system.read"),
        effect: "Accepts only local. Slack and Teams are no longer Board sources.",
    },
    HostOperation {
        name: "settings.environment_set.create",
        event: "CreateProfile",
        access: Access::Run,
        reach: Reach::Project,
        params: &["name"],
        replies: ENVIRONMENT_SETS,
        snapshot: Some("settings.environment_set.list"),
        effect: "Adds an empty set of environment variables on this computer.",
    },
    HostOperation {
        name: "settings.environment_set.default.set",
        event: "SetActiveProfile",
        access: Access::Confirm,
        reach: Reach::Project,
        params: &["name"],
        replies: ENVIRONMENT_SETS,
        snapshot: Some("settings.environment_set.list"),
        effect: "Changes which saved environment variables, keys included, the next agents receive in every project that has no set of its own.",
    },
    HostOperation {
        name: "settings.environment_set.delete",
        event: "DeleteProfile",
        access: Access::Confirm,
        reach: Reach::Project,
        params: &["name"],
        replies: ENVIRONMENT_SETS,
        snapshot: Some("settings.environment_set.list"),
        effect: "Deletes this set of environment variables, with the keys saved in it, from this computer. It cannot be brought back, and projects that use it get none until another is chosen.",
    },
    read(
        "settings.environment_set.list",
        "LoadProfile",
        Reach::Project,
        &[],
        ENVIRONMENT_SETS,
    ),
    read(
        "settings.machine.read",
        "GetMachineSettings",
        Reach::Machine,
        &[],
        MACHINE_SETTINGS,
    ),
    HostOperation {
        name: "settings.machine.set",
        event: "UpdateMachineSettings",
        access: Access::Confirm,
        reach: Reach::Machine,
        params: &[
            "terminal_shell",
            "projects_folder",
            "open_screen",
            "measurement_enabled",
            "measurement_retention_days",
            "worker_count",
            "lower_when_busy",
            "speed",
        ],
        replies: MACHINE_SETTINGS,
        snapshot: Some("settings.machine.read"),
        effect: "Changes these settings for every project on this computer. More tasks at once or a faster speed use the plan's limits sooner.",
    },
    read(
        "settings.notifications.read",
        "GetNotificationSettings",
        Reach::Machine,
        &[],
        NOTIFICATION_SETTINGS,
    ),
    HostOperation {
        name: "settings.notifications.set",
        event: "UpdateNotificationSettings",
        access: Access::Confirm,
        reach: Reach::Machine,
        params: &["settings"],
        replies: NOTIFICATION_SETTINGS,
        snapshot: Some("settings.notifications.read"),
        effect: "Changes which notices this computer shows, their sound and the quiet hours.",
    },
    read(
        "settings.system.read",
        "GetSystemSettings",
        Reach::Machine,
        &[],
        &["system_settings", "system_settings_error"],
    ),
    HostOperation {
        name: "settings.system.set",
        event: "UpdateSystemSettings",
        access: Access::Run,
        reach: Reach::Machine,
        params: &["language"],
        replies: SYSTEM_SETTINGS,
        snapshot: Some("settings.system.read"),
        effect: "Changes the output language.",
    },
    HostOperation {
        name: "update.apply_when_idle",
        event: "ApplyUpdateWhenIdle",
        access: Access::Confirm,
        reach: Reach::Project,
        params: &["version"],
        replies: &[],
        snapshot: Some("update.restart_impact"),
        effect: "Installs this downloaded gwt version and restarts gwt after the running agents finish. No new work starts until then.",
    },
    HostOperation {
        name: "update.auto_apply.cancel",
        event: "CancelUpdateAutoApply",
        access: Access::Run,
        reach: Reach::Machine,
        params: &[],
        replies: &[],
        snapshot: None,
        effect: "Cancels the scheduled gwt update; work starts again.",
    },
    HostOperation {
        name: "update.download",
        event: "ApplyUpdateToVersion",
        access: Access::Confirm,
        reach: Reach::Machine,
        params: &["version"],
        replies: &["update_download_status", "update_apply_error"],
        snapshot: None,
        effect: "Downloads this gwt version and prepares it for installation. It does not restart gwt.",
    },
    HostOperation {
        name: "update.download.cancel",
        event: "CancelUpdateDownload",
        access: Access::Run,
        reach: Reach::Machine,
        params: &["version"],
        replies: &["update_download_status", "update_apply_error"],
        snapshot: None,
        effect: "Stops this gwt download and discards what was downloaded.",
    },
    HostOperation {
        name: "update.hours.set",
        event: "SetUpdateHours",
        access: Access::Confirm,
        reach: Reach::Project,
        params: &["hours"],
        replies: &["update_settings", "system_settings_error"],
        snapshot: None,
        effect: "Changes when gwt updates by itself: at any time, or only from 23:00 to 6:00.",
    },
    read(
        "update.restart_impact",
        "GetUpdateRestartImpact",
        Reach::Project,
        &[],
        &["update_restart_impact"],
    ),
    HostOperation {
        name: "usage.claude_account.set",
        event: "SetClaudeAccountUsageEnabled",
        access: Access::Confirm,
        reach: Reach::Machine,
        params: &["enabled"],
        replies: &[],
        snapshot: None,
        effect: "Changes whether gwt uses this computer's Claude sign-in to read the account's usage.",
    },
    HostOperation {
        name: "usage.refresh",
        event: "RefreshUsage",
        access: Access::Run,
        reach: Reach::Machine,
        params: &[],
        replies: &[],
        snapshot: None,
        effect: "Reads the usage figures again.",
    },
];

/// Screen actions that stay with the user, and what the PM tells them to do.
pub const OWNER_ONLY: &[(&str, &str)] = &[
    ("AddAgentBackend", ENTER_KEY),
    ("AddCustomAgentFromPreset", ENTER_KEY),
    ("AddExecutionEnvironment", ACCOUNT_LIST),
    ("AddPoolAccount", SIGN_IN),
    (
        "AnswerAgentQuestion",
        "Choose the answer in the agent's conversation or in its terminal. The agent takes it as the user's own.",
    ),
    (
        "ApplyUpdateRestartNow",
        "Restarting now stops running agents. Press Restart now in the update dialog, or let the PM request update.apply_when_idle.",
    ),
    ("BoardProviderSignIn", BOARD),
    ("BoardProviderSignOut", BOARD),
    ("ClosePoolAccountLogin", SIGN_IN),
    ("DeleteExecutionEnvironment", ACCOUNT_LIST),
    ("DeletePoolAccount", SIGN_IN),
    (
        "DeveloperMode",
        "Turn detailed records on or off, or record for a while, in gwt's settings under Measurement.",
    ),
    ("GetPmRepair", CHOOSE_PM),
    (
        "GithubApps",
        "Set up, use or remove gwt's GitHub App in gwt's settings. GitHub asks the user to confirm it.",
    ),
    ("HomeMessageCancel", HOME_MESSAGE),
    ("HomeMessageMove", HOME_MESSAGE),
    (
        "HomePmSend",
        "Write to the PM on gwt's Home. What arrives there counts as the user's own words, so a PM never sends it.",
    ),
    (
        "HomeReopenDecision",
        "Take back an answer, or decide a question that was withdrawn, on gwt's Needs you screen.",
    ),
    (
        "KeepAgentVersion",
        "Open the tool in Tools and accounts and choose the version to keep, or stop keeping one.",
    ),
    (
        "ModelServer",
        "Add or change a local model or a key of another company on gwt's Accounts screen. The user chooses where the work is sent.",
    ),
    ("MovePoolAccount", ACCOUNT_ORDER),
    (
        "OwnMachines",
        "Connect the user's own computers, or turn that off, in gwt's Settings, under Phone & system.",
    ),
    (
        "PmReview",
        "Turn the check by another tool on or off, start one, or mark a question that need not have been asked, in gwt's Settings, under PM.",
    ),
    ("PoolAccountLoginInput", SIGN_IN),
    (
        "ProjectMemory",
        "Correct or forget an entry in gwt's settings of the project, under Project memory. Agents add to it with memory.add.",
    ),
    (
        "PutUnderGit",
        "Choose the folder under Open a project in gwt, then where to keep it: also on GitHub, or only on this computer.",
    ),
    ("RenamePoolAccount", SIGN_IN_NAME),
    (
        "ReopenDecision",
        "Take back an answer, or decide a question that was withdrawn, on gwt's Needs you screen.",
    ),
    ("RepairPmRegistration", CHOOSE_PM),
    (
        "RepairProjectRecord",
        "Press the button in the notice on the project's page in gwt. Where the notice names two folders, choose the one this project works in.",
    ),
    (
        "ReportMergedCheck",
        "Look at it, then press the button beside the check in the task, or tell the PM what you saw.",
    ),
    (
        "Repository",
        "Choose what happens to the worktrees of completed tasks on gwt's Branches screen.",
    ),
    (
        "RestartPmAgent",
        "Press Restart in gwt's Settings, under PM. It stops the PM that is running.",
    ),
    (
        "RestartWedgedOwner",
        "Press Restart daemon at the foot of the project's page in gwt. It is there while the project does not respond, and it stops every agent of this computer that runs under it.",
    ),
    (
        "RestoreWorkspaceStateCopy",
        "Press Go back to a copy in the notice that gwt could not read the project's record, and check the time of the copy.",
    ),
    (
        "ResumeNextPoolAccount",
        "gwt moves a session on by itself when its account runs out. To do it sooner, press Resume on the next sign-in beside the session on gwt's Accounts screen.",
    ),
    ("SaveApiKeyAccount", SIGN_IN),
    ("SaveCopilotAccount", SIGN_IN),
    ("SaveFirstRunSetup", CHOOSE_PM),
    (
        "SaveProfile",
        "Enter the variables in gwt's Settings, under Environment variables. Their values never go through the PM.",
    ),
    ("SetAccountOrder", ACCOUNT_ORDER),
    (
        "SetAccountUsed",
        "Turn an account on or off in gwt's list of accounts.",
    ),
    ("SetAgentExecutionEnvironments", ACCOUNT_ORDER),
    ("SetPmExecutionEnvironments", ACCOUNT_ORDER),
    (
        "SetPmLaunchProfile",
        "The PM always runs the strongest model of the first account that has usage left. To change it, move an account up in gwt's list of accounts.",
    ),
    (
        "SetProjectAccounts",
        "Choose the accounts this project uses in gwt's Settings, under This project.",
    ),
    (
        "SetProjectRunsOn",
        "Choose where this project's tasks run in gwt's Settings, under This project.",
    ),
    (
        "SetSchedulerDeliveryLimits",
        "Choose how long gwt waits for a merge and how often it corrects a pull request in gwt's Settings, under This project.",
    ),
    (
        "SaveGitIdentity",
        "Set the name and email Git records in gwt's settings, under General.",
    ),
    (
        "StartByHand",
        "Press Start by hand on the Tasks screen in gwt. The PM starts a task by putting it in the queue.",
    ),
    (
        "SaveStartNote",
        "Write the note on the task's screen in gwt, under Note for the agent. What the PM wants the agent to know goes into the Issue.",
    ),
    (
        "ProjectOnGithub",
        "Put a project that is only on this computer on GitHub in the project's settings, under Place. The user sees what is sent first.",
    ),
    (
        "SetClosedProjectListed",
        "Press Take off the list on the closed project on gwt's Home, or Undo to bring it back. Opening the project brings it back too.",
    ),
    ("SignInPoolAccount", SIGN_IN),
    (
        "StandingInstructions",
        "Record what the user says with the Q&A report's `instruction` and `supersedes`. For every project, the user adds or withdraws it in gwt's settings, under PM. Put a rule about what AI may do before the user with `pm.rule.propose`.",
    ),
    ("StartFirstRunSetup", CHOOSE_PM),
    ("StartGithubSignIn", SIGN_IN),
    (
        "StartMigration",
        "Open the project in gwt and choose Change the layout in the dialog that names the copy it saves first.",
    ),
    (
        "StartOverallPm",
        "Press Start again on gwt's Home, or in its Settings under PM.",
    ),
    ("StartToolSignIn", SIGN_IN),
    (
        "StopWindow",
        "Stopping an agent at once can lose what it has not saved. Stop it on its task in gwt, or let the PM request scheduler.stop, which waits for the save.",
    ),
    (
        "Team",
        "Stop the questions between PMs or let them go on, and show or hide how far the work is, in gwt's Settings, under Team.",
    ),
    ("TestAgentBackendConnection", ENTER_KEY),
    ("TestBackendConnection", ENTER_KEY),
    ("UpdateAgentBackend", ENTER_KEY),
    (
        "UpdateBoardDiscussions",
        "The user turns this on in gwt's Settings, under Notifications & messages. In a public repository it makes Board posts public.",
    ),
    ("UpdateBoardOauthPort", BOARD),
    ("UpdateBoardProviderConfig", BOARD),
    ("UpdateCustomAgent", ENTER_KEY),
    ("UpdateExecutionEnvironment", ACCOUNT_LIST),
    (
        "UpdateProjectBoardConfig",
        "Bring a project's messages back to this computer in gwt's settings, under Notifications & messages.",
    ),
    (
        "UseOfficialAgent",
        "Open the tool in Tools and accounts, read which copies are there, and press the switch. It removes what the user installed another way.",
    ),
    ("UsePoolAccount", ACCOUNT_ORDER),
];

/// Values of an action the PM may otherwise ask for that only the user gives:
/// the event, the value, and what the PM tells the user to do.
pub const OWNER_ONLY_VALUES: &[(&str, &str, &str)] = &[
    (
        "CloneProjectStart",
        "trusts_files",
        "Only the person says whether they trust the files of a new project, under Open a project. Without an answer there, Claude Code, Codex and Antigravity CLI ask in their own terminal.",
    ),
    (
        "RetryBoardSharing",
        "allow_public",
        "Press Share them with everybody in gwt's Settings, under Notifications & messages. Everybody on the internet can then read this project's messages.",
    ),
    ("RunBranchCleanup", "delete_remote", FORCED_CLEANUP),
    ("RunBranchCleanup", "force_filesystem_delete", FORCED_CLEANUP),
    ("RunWorkspaceCleanup", "delete_remote", FORCED_CLEANUP),
    (
        "RunWorkspaceCleanup",
        "force_filesystem_delete",
        FORCED_CLEANUP,
    ),
    (
        "SetProjectMark",
        "picture",
        "Choose the image in gwt's Settings, under This project.",
    ),
    (
        "UpdateMachineSettings",
        "bypass_answer",
        "Only the person answers whether Claude Code may run without asking first, on gwt's Home.",
    ),
    (
        "UpdateMachineSettings",
        "daily_tokens_millions",
        "Set Tell me when a day's tokens pass in gwt's Settings, under Measurement.",
    ),
    (
        "UpdateMachineSettings",
        "paid_speed_allowed",
        "Turn Use speeds that cost extra on or off in gwt's Settings, under Tasks. It is paid on top of the plan.",
    ),
    (
        "UpdateMachineSettings",
        "worktree_cleanup",
        "Choose what happens to the folders of finished tasks in gwt's Settings, under Tasks.",
    ),
    (
        "UpdateSystemSettings",
        "codex_trust_managed_hooks",
        "Turn Let Codex run gwt's checks on or off in gwt's Settings, under Tasks.",
    ),
    (
        "UpdateUserHooks",
        "change",
        "Add, turn off or remove a script of your own in gwt's Settings, under This project.",
    ),
];
const FORCED_CLEANUP: &str = "Choose the branches on gwt's Branches screen, press Clean up, and tick what else to delete. The PM can ask for worktree.remove_merged, which deletes only what is merged and unused.";
const SIGN_IN: &str = "Sign in or out of the account in gwt's settings.";
const ENTER_KEY: &str =
    "Enter the connection and its key in gwt's settings. Keys never go through the PM.";
const CHOOSE_PM: &str = "Choose who the PM is in gwt's PM settings.";
const SIGN_IN_NAME: &str = "Rename the sign-in in gwt's list of accounts.";
const ACCOUNT_ORDER: &str = "Move an account up or down in gwt's list of accounts. The order decides which plan is used first.";
const ACCOUNT_LIST: &str =
    "Add, rename or remove it in gwt's list of accounts. The user chooses where the work is sent.";
const HOME_MESSAGE: &str = "Correct or cancel what you sent on Home, on the message itself.";
const BOARD: &str = "Change the Slack or Teams connection in gwt's settings.";

pub fn find(name: &str) -> Option<&'static HostOperation> {
    TABLE.iter().find(|operation| operation.name == name)
}

/// The serde tag of a `FrontendEvent` variant.
pub fn event_kind(variant: &str) -> String {
    let mut kind = String::with_capacity(variant.len() + 4);
    for (index, ch) in variant.char_indices() {
        if ch.is_ascii_uppercase() && index > 0 {
            kind.push('_');
        }
        kind.push(ch.to_ascii_lowercase());
    }
    kind
}

/// One authenticated request to the running gwt. The PM's identity is checked
/// again there: the approval is spent where the effect happens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostOperationRequest {
    pub operation: String,
    pub params: Value,
    #[serde(default)]
    pub reason: Option<String>,
    pub repo_path: PathBuf,
    pub session_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostOperationStatus {
    Done,
    /// gwt took the event; the screen gets no result for it either.
    Accepted,
    /// The event ran but its answer did not arrive in time.
    StillRunning,
    ConfirmationRequired,
    Declined,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HostOperationResponse {
    pub operation: String,
    pub status: HostOperationStatus,
    /// Whether the effect was started. False while it waits for the user.
    pub performed: bool,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt_id: Option<String>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub result: Value,
}

/// What the event loop answered.
#[derive(Debug, Clone, PartialEq)]
pub enum HostReply {
    Event(Value),
    Accepted,
    TimedOut,
}

fn text<'a>(params: &'a Map<String, Value>, key: &str) -> Result<&'a str, String> {
    params
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("{key} must be a nonempty string"))
}

fn version(params: &Map<String, Value>) -> Result<semver::Version, String> {
    semver::Version::parse(text(params, "version")?.trim_start_matches('v'))
        .map_err(|_| "version must name one exact release, such as 9.190.0".to_string())
}

/// git accepts transports that run commands (`ext::`) and options in place of
/// a URL; the PM may name only an ordinary remote, without credentials in it.
fn clone_source(url: &str) -> Result<(), String> {
    let refused = || {
        "url must be an https://, ssh:// or git@host:path repository address without a password"
            .to_string()
    };
    if url.chars().any(|ch| ch.is_whitespace() || ch.is_control()) {
        return Err(refused());
    }
    if let Some(rest) = url.strip_prefix("git@") {
        let host = rest.split(':').next().unwrap_or_default();
        return if rest.contains(':') && !host.is_empty() && !host.starts_with('-') {
            Ok(())
        } else {
            Err(refused())
        };
    }
    let parsed = reqwest::Url::parse(url).map_err(|_| refused())?;
    let user_allowed = parsed.scheme() == "ssh" || parsed.username().is_empty();
    if !matches!(parsed.scheme(), "https" | "ssh")
        || parsed
            .host_str()
            .is_none_or(|host| host.is_empty() || host.starts_with('-'))
        || parsed.password().is_some()
        || !user_allowed
    {
        return Err(refused());
    }
    Ok(())
}

/// What serde expected, without the value it got: a refusal is printed where
/// the caller's own words must not be.
fn expected(error: &serde_json::Error) -> String {
    let error = error.to_string();
    if error.starts_with("missing field `") {
        return error;
    }
    match error.rsplit_once(", expected ") {
        Some((_, expected)) => format!("a value has another form; expected {expected}"),
        None => "a value has another form".into(),
    }
}

/// Check the caller's parameters without touching any state, so a bad call is
/// refused before a card is raised for it. What it answers never repeats the
/// caller's values.
pub fn validate(operation: &HostOperation, params: &Value) -> Result<(), String> {
    let params = params.as_object().ok_or("params must be an object")?;
    if params
        .keys()
        .any(|key| !operation.params.contains(&key.as_str()))
    {
        return Err(format!(
            "unknown parameter; {} accepts {:?}",
            operation.name, operation.params
        ));
    }
    if serde_json::to_vec(params).map_or(true, |bytes| bytes.len() > MAX_PARAMS_BYTES) {
        return Err("params must not exceed 8 KiB".into());
    }
    match operation.name {
        "settings.system.set" if !params.contains_key("language") => {
            return Err("language is required".into())
        }
        "settings.machine.set" if params.is_empty() => {
            return Err(format!("set at least one of {:?}", operation.params))
        }
        "settings.machine.set" => {
            serde_json::from_value::<crate::machine_settings::MachineSettingsChange>(
                Value::Object(params.clone()),
            )
            .map_err(|error| expected(&error))?
            .check_numbers()
            .map_err(|error| error.to_string())?;
        }
        "settings.agent_resource.set" if !params.contains_key("agent_resource") => {
            return Err("agent_resource is required".into())
        }
        // The event replaces every value, and a missing one would fall back to
        // its default instead of staying as it is.
        "settings.notifications.set" => {
            let settings = params.get("settings").and_then(Value::as_object);
            if !["decision", "report", "info", "sound", "quiet_hours"]
                .iter()
                .all(|key| settings.is_some_and(|settings| settings.contains_key(*key)))
            {
                return Err("settings must name decision, report, info, sound and quiet_hours; read settings.notifications.read first".into());
            }
        }
        "settings.board_provider.set" => {
            crate::system_settings::validate_board_provider(text(params, "board_provider")?)
                .map_err(|_| "board_provider accepts only local")?;
        }
        "project.environment_set.set" if !params.contains_key("name") => {
            return Err("name is required; null clears the project's assignment".into())
        }
        "project.base_branch.set" if !params.contains_key("branch") => {
            return Err("branch is required; null goes back to the automatic branch".into())
        }
        "project.mark.set" if !params.contains_key("mark") => {
            return Err("mark is required; null goes back to the automatic mark".into())
        }
        "pm.loop_interval.set" => {
            let minimum = crate::pm_registry::PM_LOOP_INTERVAL_MIN_SECS;
            if params
                .get("loop_interval_secs")
                .and_then(Value::as_u64)
                .is_none_or(|seconds| seconds < minimum)
            {
                return Err(format!("loop_interval_secs must be at least {minimum}"));
            }
        }
        "pane.restart" => {
            text(params, "id")?;
        }
        "settings.environment_set.create"
        | "settings.environment_set.default.set"
        | "settings.environment_set.delete" => {
            let name = text(params, "name")?;
            if name.chars().count() > MAX_SET_NAME_CHARS || name.chars().any(char::is_control) {
                return Err(format!(
                    "name must be one line of at most {MAX_SET_NAME_CHARS} characters"
                ));
            }
        }
        "pm.theme.delete" if params.get("number").and_then(Value::as_u64).unwrap_or(0) == 0 => {
            return Err("number must be a theme's Issue number".into())
        }
        "agent.custom.delete" | "agent.tool.maintain" => {
            text(params, "agent_id")?;
        }
        "agent.tool.auto_update.set" => {
            let for_all = params.get("agent_id").is_none_or(Value::is_null);
            if !params.contains_key("enabled") || for_all && params["enabled"].is_null() {
                return Err("enabled is required; null, with agent_id, makes that tool follow the choice for all tools".into());
            }
            if !for_all {
                let tool = text(params, "agent_id")?;
                let descriptor = gwt_agent::builtin_agent_descriptor_for_command(tool)
                    .ok_or("agent_id must be an id from agent.tool.list")?;
                if let Some(refusal) = crate::agent_maintenance::auto_update_refusal(descriptor) {
                    return Err(refusal);
                }
            }
        }
        "agent.backend.delete" => {
            text(params, "id")?;
        }
        "container.change" => {
            text(params, "folder")?;
            text(params, "service")?;
        }
        "project.container_use.set" => {
            text(params, "environment_id")?;
            if !params.contains_key("docker_service")
                && !params.contains_key("docker_lifecycle_intent")
            {
                return Err("set docker_service, docker_lifecycle_intent or both; null goes back to the project's earlier setting".into());
            }
            if params
                .get("docker_service")
                .is_some_and(|service| !service.is_null())
            {
                text(params, "docker_service")?;
            }
            // What the screen offers.
            if params.get("docker_lifecycle_intent").is_some_and(|intent| {
                !intent.is_null()
                    && !["Start", "Restart", "Recreate"]
                        .iter()
                        .any(|known| intent == known)
            }) {
                return Err(
                    "docker_lifecycle_intent must be Start, Restart, Recreate or null".into(),
                );
            }
        }
        "project.clone" => {
            clone_source(text(params, "url")?)?;
            if !Path::new(text(params, "parent_path")?).is_absolute() {
                return Err("parent_path must be an absolute folder path".into());
            }
        }
        "update.download" | "update.apply_when_idle" => {
            version(params)?;
        }
        "update.download.cancel" if params.contains_key("version") => {
            version(params)?;
        }
        _ => {}
    }
    build_event(operation, params, "auto").map(drop)
}

/// Checks that depend on this machine's current state, before a card or an
/// approval is spent on a run that could not work.
fn check_state(operation: &HostOperation, params: &Map<String, Value>) -> Result<(), String> {
    match operation.name {
        "project.clone" if !Path::new(text(params, "parent_path")?).is_dir() => {
            Err("parent_path is not an existing folder".into())
        }
        "settings.environment_set.default.set" | "settings.environment_set.delete" => {
            crate::profile_dispatch::check_change(
                text(params, "name")?,
                operation.event == "DeleteProfile",
            )
            .map_err(|error| error.to_string())
        }
        // The event applies whatever is prepared, so the approved version must
        // be the prepared one.
        "update.apply_when_idle" => {
            let prepared = gwt_core::update::load_pending_update_manifest()
                .ok_or("no downloaded update is ready; run update.download first")?;
            let same = semver::Version::parse(prepared.version.trim_start_matches('v'))
                .is_ok_and(|prepared| version(params).is_ok_and(|wanted| wanted == prepared));
            if same {
                Ok(())
            } else {
                Err(format!(
                    "the downloaded update is {}; name that version",
                    prepared.version
                ))
            }
        }
        _ => Ok(()),
    }
}

/// The screen waits with the number too, until gwt has decided the first one.
fn check_machine_settings(params: &Map<String, Value>, before: &Value) -> Result<(), String> {
    let slots = ["worker_count", "lower_when_busy"];
    if slots.iter().any(|key| params.contains_key(*key)) && !before["worker_count"].is_u64() {
        return Err(
            "gwt has not read yet how many tasks run at once; open every project once, then ask again"
                .into(),
        );
    }
    Ok(())
}

/// The account and the service have to be the project's own, or the card would
/// ask for a change that cannot work.
fn check_container_use(params: &Map<String, Value>, before: &Value) -> Result<(), String> {
    let listed = |list: &str, matches: &dyn Fn(&Value) -> bool| {
        before[list]
            .as_array()
            .is_some_and(|entries| entries.iter().any(matches))
    };
    let account = text(params, "environment_id")?;
    if !listed("accounts", &|entry| entry["environment_id"] == account) {
        return Err(
            "this project does not use that environment_id; read project.container_use.read first"
                .into(),
        );
    }
    match params.get("docker_service").and_then(Value::as_str) {
        Some(service) if !listed("docker_services", &|entry| entry == service.trim()) => Err(
            format!("this project's Docker setup has no service {service}; read project.container_use.read first"),
        ),
        _ => Ok(()),
    }
}

/// What holds now of a setting that no read operation returns by itself. Null
/// when it cannot be read: the card then shows only what is asked for.
fn current_setting(
    operation: &HostOperation,
    params: &Map<String, Value>,
    repo_path: &Path,
) -> Value {
    let settings = || {
        let path = gwt_core::paths::gwt_config_path();
        if path.exists() {
            gwt_config::Settings::load_from_path(&path).ok()
        } else {
            Some(gwt_config::Settings::default())
        }
    };
    match operation.event {
        "SetAgentAutoUpdate" => settings().map(|settings| {
            json!({"enabled": match params.get("agent_id").and_then(Value::as_str) {
                Some(tool) => settings.agent.auto_update_tools.get(tool).copied(),
                None => Some(settings.agent.auto_update),
            }})
        }),
        "SetClaudeAccountUsageEnabled" => {
            settings().map(|settings| json!({"enabled": settings.usage.claude_account_enabled}))
        }
        "SetUpdateHours" => settings().map(|settings| {
            json!({"hours": crate::update_settings::UpdateHours::from_setting(
                settings.update_hours.as_deref())})
        }),
        "SetProjectMark" => settings().map(|settings| {
            let key = gwt_core::paths::project_scope_hash(repo_path).to_string();
            json!({"mark": settings.project_marks.get(&key),
                "image": settings.project_pictures.contains_key(&key)})
        }),
        "SetPmLoopInterval" => crate::pm_registry::load_pm_prefs(
            &crate::pm_registry::pm_prefs_path_for_repo_path(repo_path),
        )
        .ok()
        .map(|prefs| json!({"loop_interval_secs": prefs.settings.loop_interval_secs_clamped()})),
        _ => None,
    }
    .unwrap_or_default()
}

/// `language` is mandatory on the settings event, so an operation that does
/// not set it repeats the current one.
fn build_event(
    operation: &HostOperation,
    params: &Map<String, Value>,
    current_language: &str,
) -> Result<FrontendEvent, String> {
    let mut event = params.clone();
    match operation.event {
        "UpdateSystemSettings" => {
            event
                .entry("language")
                .or_insert_with(|| current_language.into());
        }
        // Each request has its own connection, so a fixed id is unambiguous.
        "DeleteTheme" | "LoadContainers" => {
            event.insert("request_id".into(), 1.into());
        }
        // The card says that everything inside stops, whoever is there by then.
        "ChangeContainer" => {
            event.insert("request_id".into(), 1.into());
            event.insert("agreed_agents".into(), u32::MAX.into());
        }
        "LoadLandedMetric" | "GetUpdateRestartImpact" => {
            event.insert("request_id".into(), "operation".into());
        }
        "ApplyUpdateWhenIdle" => {
            event.remove("version");
        }
        "ApplyUpdateToVersion" | "CancelUpdateDownload" if event.contains_key("version") => {
            event.insert("version".into(), version(params)?.to_string().into());
        }
        "LoadProfile" | "CreateProfile" => {
            event.insert("id".into(), NO_WINDOW.into());
        }
        "SetActiveProfile" | "DeleteProfile" => {
            event.insert("id".into(), NO_WINDOW.into());
            if let Some(name) = event.remove("name") {
                event.insert("profile_name".into(), name);
            }
        }
        "SetProjectEnvironmentDocker" => {
            for key in ["environment_id", "docker_service"] {
                if let Some(Value::String(value)) = event.get_mut(key) {
                    *value = value.trim().to_string();
                }
            }
        }
        "GetRepositoryLabels" => {
            event.entry("refresh").or_insert(Value::Bool(false));
        }
        _ => {}
    }
    event.insert("kind".into(), event_kind(operation.event).into());
    serde_json::from_value(Value::Object(event)).map_err(|error| {
        format!(
            "invalid parameters for {}: {}",
            operation.name,
            expected(&error)
        )
    })
}

fn reply_failure(reply: &Value) -> Option<String> {
    let message = |key: &str| {
        reply
            .get(key)
            .and_then(Value::as_str)
            .filter(|text| !text.trim().is_empty())
            .map(str::to_owned)
    };
    let failed = reply
        .get("kind")
        .and_then(Value::as_str)
        .is_some_and(|kind| kind.ends_with("_error"))
        || reply.get("success") == Some(&Value::Bool(false));
    if failed {
        return Some(
            message("message")
                .or_else(|| message("reason"))
                .unwrap_or_else(|| "gwt refused the request".into()),
        );
    }
    message("error")
}

/// Whether the person is asked for a change of how much runs at once and of
/// nothing else, as only a card for exactly that says it: the name of what is
/// allowed holds a digest of every value.
pub fn asks_for_tasks_at_once(scope: &OperationScope) -> bool {
    static ASKS: LazyLock<Vec<OperationScope>> = LazyLock::new(|| {
        let counts =
            std::iter::once(None).chain((1..=crate::machine_settings::MAX_WORKERS).map(Some));
        counts
            .flat_map(|count| [None, Some(true), Some(false)].map(|lower| (count, lower)))
            .filter(|asked| *asked != (None, None))
            .filter_map(|(worker_count, lower_when_busy)| {
                let change = crate::machine_settings::MachineSettingsChange {
                    worker_count,
                    lower_when_busy,
                    ..Default::default()
                };
                let intent = OperationIntent {
                    operation: "settings.machine.set".into(),
                    params: serde_json::to_value(change).ok()?,
                };
                intent.scope().ok()
            })
            .collect()
    });
    ASKS.contains(scope)
}

/// Whether the screen offers Restart for this window: an agent that stopped or
/// failed. The PM's own window and the user's shells are not the PM's to start.
fn can_restart(window: &Value) -> bool {
    let is = |key: &str, values: &[&str]| {
        window
            .get(key)
            .and_then(Value::as_str)
            .is_some_and(|value| values.contains(&value))
    };
    is("preset", &["agent"])
        && is("status", &["stopped", "error"])
        && window.get("is_pm") != Some(&Value::Bool(true))
}

/// What the PM may read of an answer. Lists that carry commands, environment
/// values or addresses are cut to the names the PM needs to refer to an entry.
fn visible(operation: &HostOperation, reply: Value) -> Value {
    let keep_from = |source: Option<&Value>, name: &str, fields: &[&str]| {
        let entries: Vec<Value> = source
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|entry| operation.event != "ListWindows" || can_restart(entry))
            .map(|entry| {
                Value::Object(
                    fields
                        .iter()
                        .filter_map(|field| {
                            Some(((*field).to_string(), entry.get(*field)?.clone()))
                        })
                        .collect(),
                )
            })
            .collect();
        json!({ name: entries })
    };
    let keep = |list: &str, fields: &[&str]| keep_from(reply.get(list), list, fields);
    let mut reply = match operation.event {
        "ListCustomAgents" => keep("agents", &["id", "display_name"]),
        "ListAgentBackends" => keep("backends", &["id", "display_name", "model"]),
        "ListWindows" => keep(
            "windows",
            &[
                "id",
                "title",
                "purpose_title",
                "status",
                "agent_id",
                "linked_issue_number",
            ],
        ),
        "LoadProfile" | "CreateProfile" | "SetActiveProfile" | "DeleteProfile" => keep_from(
            reply.pointer("/snapshot/profiles"),
            "environment_sets",
            &["name", "is_default", "is_active", "assigned_project_count"],
        ),
        "GetExecutionEnvironments" | "SetProjectEnvironmentDocker" => {
            let mut kept = keep_from(
                reply.pointer("/view/project/entries"),
                "accounts",
                &[
                    "environment_id",
                    "tool_name",
                    "name",
                    "docker_service",
                    "docker_lifecycle_intent",
                ],
            );
            kept["docker_services"] = reply
                .pointer("/view/project/docker_services")
                .cloned()
                .unwrap_or_else(|| json!([]));
            kept
        }
        _ => reply,
    };
    if let Some(fields) = reply.as_object_mut() {
        for transport in ["kind", "request_id"] {
            fields.remove(transport);
        }
    }
    gwt_core::user_instruction::redact_json(reply)
}

fn one_line(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The card the user reads. Parameters are JSON-encoded so a value cannot
/// imitate another line of the card.
fn card(
    operation: &HostOperation,
    params: &Map<String, Value>,
    before: &Value,
    reason: &str,
) -> String {
    let mut lines = vec![operation.effect.to_string(), String::new()];
    if !params.is_empty() {
        lines.push("Requested values:".into());
        if let Value::Object(shown) =
            gwt_core::user_instruction::redact_json(Value::Object(params.clone()))
        {
            lines.extend(shown.iter().map(|(key, value)| format!("- {key}: {value}")));
        }
    }
    if let Some(before) = before.as_object().filter(|before| !before.is_empty()) {
        lines.push("Current state:".into());
        lines.extend(before.iter().map(|(key, value)| {
            let mut value = value.to_string();
            if value.len() > 1024 {
                let end = (0..=1024)
                    .rev()
                    .find(|end| value.is_char_boundary(*end))
                    .unwrap_or(0);
                value.truncate(end);
                value.push('…');
            }
            format!("- {key}: {value}")
        }));
    }
    lines.push(format!("The PM's reason: {}", Value::from(reason)));
    lines.join("\n")
}

/// The settings an approval is about. Their read operations answer with more,
/// and that changes by itself: a branch somebody pushed, the folder of the
/// project opened last, a set of variables the change does not touch.
fn asked_about(operation: &HostOperation, params: &Map<String, Value>, before: &Value) -> Value {
    let mut asked = before.clone();
    let Some(fields) = asked.as_object_mut() else {
        return asked;
    };
    match operation.event {
        "SetProjectBaseBranch" => {
            fields.retain(|key, _| key != "branches" && key != "tasks_running")
        }
        "UpdateSystemSettings" => fields.retain(|key, _| params.contains_key(key)),
        "SetProjectEnvironmentSet" => fields.retain(|key, _| key != "names"),
        "SetProjectEnvironmentDocker" => {
            // The service was checked against the project's own already.
            fields.retain(|key, _| key != "docker_services");
            if let Some(accounts) = fields.get_mut("accounts").and_then(Value::as_array_mut) {
                let asked = text(params, "environment_id").ok();
                accounts.retain(|account| account["environment_id"].as_str() == asked);
            }
        }
        "UpdateMachineSettings" => {
            // One decides how the other is read.
            let slots = ["worker_count", "lower_when_busy"];
            let slots_asked = slots.iter().any(|key| params.contains_key(*key));
            fields.retain(|key, _| {
                params.contains_key(key)
                    || (slots_asked && slots.contains(&key.as_str()))
                    || (key == "paid_speed_allowed" && params.contains_key("speed"))
            });
        }
        "SetActiveProfile" | "DeleteProfile" => {
            let deletes = operation.event == "DeleteProfile";
            // As the change itself reads the name, without spaces around it.
            let asked = text(params, "name").ok();
            if let Some(sets) = fields
                .get_mut("environment_sets")
                .and_then(Value::as_array_mut)
            {
                sets.retain(|set| set["name"].as_str() == asked || set["is_active"] == true);
                for set in sets.iter_mut().filter_map(Value::as_object_mut) {
                    if !deletes || set.get("name").and_then(Value::as_str) != asked {
                        set.remove("assigned_project_count");
                    }
                }
            }
        }
        _ => {}
    }
    asked
}

/// What an id in the parameters stands for, so that the card names the thing
/// and not only its id.
fn about(operation: &HostOperation, params: &Map<String, Value>, before: &Value) -> Vec<ChangeRow> {
    let named = |label: &str, value: Option<&Value>| {
        value
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(|value| ChangeRow::about(label, value))
    };
    let entry = |list: &str, id: &str, param: &str| {
        before[list].as_array().and_then(|entries| {
            entries
                .iter()
                .find(|entry| Some(&entry[id]) == params.get(param))
        })
    };
    match operation.event {
        "RestartWindow" => named(
            "Agent",
            before
                .get("purpose_title")
                .filter(|title| title.as_str().is_some_and(|title| !title.is_empty()))
                .or_else(|| before.get("title")),
        ),
        "DeleteCustomAgent" => named(
            "Name",
            entry("agents", "id", "agent_id").and_then(|agent| agent.get("display_name")),
        ),
        "DeleteAgentBackend" => named(
            "Name",
            entry("backends", "id", "id").and_then(|backend| backend.get("display_name")),
        ),
        "UpdateMachineSettings"
            if before["paid_speed_allowed"] == true
                && params.get("speed").is_some_and(|speed| speed != "normal") =>
        {
            Some(ChangeRow {
                label: "Costs extra".into(),
                before: None,
                after: "Yes, where the tool charges for it. You allowed that in gwt's settings"
                    .into(),
            })
        }
        "SetProjectMark" if before["image"] == true => Some(ChangeRow {
            label: "The image you chose".into(),
            before: None,
            after: "Is taken off".into(),
        }),
        "SetProjectEnvironmentDocker" => named(
            "Account name",
            entry("accounts", "environment_id", "environment_id")
                .and_then(|account| account.get("name")),
        ),
        _ => None,
    }
    .into_iter()
    .collect()
}

pub(crate) fn required_reason(reason: Option<&str>) -> Result<String, String> {
    let reason = one_line(reason.unwrap_or_default());
    if reason.is_empty() || reason.chars().count() > MAX_REASON_CHARS {
        return Err(format!(
            "reason is required: tell the user in 1 to {MAX_REASON_CHARS} characters why this should run"
        ));
    }
    Ok(reason)
}

/// The checks the caller can make before contacting gwt.
pub fn validate_request(
    operation: &HostOperation,
    params: &Value,
    reason: Option<&str>,
) -> Result<(), String> {
    validate(operation, params)?;
    match operation.access {
        Access::Confirm => required_reason(reason).map(drop),
        Access::Read | Access::Run if reason.is_some() => {
            Err(format!("{} takes no reason", operation.name))
        }
        Access::Read | Access::Run => Ok(()),
    }
}

/// Authorize one request in the running gwt and send its event.
///
/// `send` delivers an event to the event loop on a connection of the given
/// reach and waits for one of the reply kinds.
pub fn run(
    request: &HostOperationRequest,
    mut send: impl FnMut(FrontendEvent, &'static HostOperation) -> Result<HostReply, String>,
) -> Result<HostOperationResponse, String> {
    let operation = find(&request.operation)
        .ok_or_else(|| format!("{} is not a host operation", request.operation))?;
    if !crate::cli::session_is_registered_pm(&request.repo_path, &request.session_id) {
        return Err(format!(
            "{} requires the project's registered PM",
            operation.name
        ));
    }
    validate_request(operation, &request.params, request.reason.as_deref())?;
    let params = request.params.as_object().expect("validated object params");
    let language = || {
        crate::system_settings::read_language(&gwt_core::paths::gwt_config_path())
            .map_err(|error| error.to_string())
    };
    let respond = |status, message: String| HostOperationResponse {
        operation: operation.name.into(),
        status,
        performed: false,
        message,
        decision_id: None,
        attempt_id: None,
        result: Value::Null,
    };
    if operation.access == Access::Read {
        let reply = send(build_event(operation, params, "auto")?, operation)?;
        return Ok(match reply {
            HostReply::Event(reply) => {
                let failure = reply_failure(&reply);
                let status = if failure.is_some() {
                    HostOperationStatus::Failed
                } else {
                    HostOperationStatus::Done
                };
                let mut response = respond(status, failure.unwrap_or_else(|| "Read.".into()));
                response.result = visible(operation, reply);
                response
            }
            HostReply::Accepted | HostReply::TimedOut => respond(
                HostOperationStatus::Failed,
                "gwt did not answer; check that the project is open".into(),
            ),
        });
    }

    check_state(operation, params)?;
    let before = match operation.snapshot.and_then(find) {
        Some(snapshot) => {
            // The list of one tool's backends is asked for by its tool.
            let shared = params
                .iter()
                .filter(|(key, _)| snapshot.params.contains(&key.as_str()))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            match send(build_event(snapshot, &shared, "auto")?, snapshot)? {
                HostReply::Event(reply) if reply_failure(&reply).is_none() => {
                    visible(snapshot, reply)
                }
                _ => Value::Null,
            }
        }
        None => current_setting(operation, params, &request.repo_path),
    };
    // Only this window belongs on the card, and one that runs is not started
    // twice.
    let before = if operation.event == "RestartWindow" {
        let id = text(params, "id")?;
        before["windows"]
            .as_array()
            .and_then(|windows| windows.iter().find(|window| window["id"] == id))
            .cloned()
            .ok_or("no stopped agent has that id; read pane.restart.candidates first")?
    } else {
        before
    };
    if operation.event == "SetProjectEnvironmentDocker" {
        check_container_use(params, &before)?;
    }
    if operation.event == "UpdateMachineSettings" {
        check_machine_settings(params, &before)?;
    }
    // Agents that run were told where to deliver. gwt refuses the change then,
    // so neither a card nor an approval is spent on it.
    if operation.event == "SetProjectBaseBranch" {
        match before["tasks_running"].as_bool() {
            Some(false) => {}
            Some(true) => return Err(
                "tasks are running, and they deliver to the branch that is set now; call this again after they finish".into(),
            ),
            None => return Err(
                "gwt cannot tell whether tasks run in this project now, so the branch stays; try again later".into(),
            ),
        }
    }
    let asked = asked_about(operation, params, &before);
    let intent = OperationIntent {
        operation: operation.name.into(),
        params: request.params.clone(),
    };
    let attempt = if operation.access == Access::Confirm {
        let reason = required_reason(request.reason.as_deref())?;
        let outcome = authority::authorize_confirmed(
            &request.repo_path,
            &intent,
            &request.session_id,
            before.clone(),
            // A change to settings is approved against the ones on the card.
            // Others show what runs right now, which moves by itself.
            operation
                .snapshot
                .map_or(!before.is_null(), |snapshot| {
                    snapshot.starts_with("settings.") || snapshot.starts_with("project.")
                })
                .then_some(&asked),
            || ConfirmationText {
                materials: card(operation, params, &asked, &reason),
                note: "gwt runs this only after you approve it, and only once with these values."
                    .into(),
                effect: operation.effect.into(),
                reason: Some(reason.clone()),
                about: about(operation, params, &before),
            },
        )
        .map_err(|error| error.to_string())?;
        match outcome {
            ConfirmedAuthorization::Granted(attempt) => *attempt,
            ConfirmedAuthorization::Waiting(id) => {
                let mut response = respond(
                    HostOperationStatus::ConfirmationRequired,
                    "Nothing ran. The user has a Decide card for this run; continue other work, and call the operation again with the same params after they approve it.".into(),
                );
                response.decision_id = Some(id);
                return Ok(response);
            }
            ConfirmedAuthorization::Declined(id) => {
                let mut response = respond(
                    HostOperationStatus::Declined,
                    "Nothing ran. The user did not approve this run; do not ask for it again unless they bring it up.".into(),
                );
                response.decision_id = Some(id);
                return Ok(response);
            }
        }
    } else {
        authority::authorize(
            &request.repo_path,
            &intent,
            &Authorization::default(),
            Some(&request.session_id),
            before,
        )
        .map_err(|error| error.to_string())?
    };

    let reply = language()
        .and_then(|language| build_event(operation, params, &language))
        .and_then(|event| send(event, operation));
    let mut response = match reply {
        Ok(HostReply::Event(reply)) => match reply_failure(&reply) {
            Some(failure) => respond(HostOperationStatus::Failed, failure),
            None => {
                let mut response = respond(HostOperationStatus::Done, operation.effect.into());
                response.result = visible(operation, reply);
                response
            }
        },
        Ok(HostReply::Accepted) => respond(
            HostOperationStatus::Accepted,
            "gwt accepted the request; it reports no separate result.".into(),
        ),
        Ok(HostReply::TimedOut) => respond(
            HostOperationStatus::StillRunning,
            "gwt started this but has not reported a result yet; read the current state before trying again.".into(),
        ),
        Err(error) => respond(HostOperationStatus::Failed, error),
    };
    response.performed = response.status != HostOperationStatus::Failed;
    response.attempt_id = Some(attempt.id.clone());
    attempt
        .finish(
            &request.repo_path,
            response.performed,
            json!({"status": response.status, "message": response.message, "result": response.result}),
        )
        .map_err(|error| {
            format!(
                "{} answered {:?}, but its final audit failed: {error}; read the current state before trying again",
                operation.name, response.status
            )
        })?;
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gwt_core::decision_queue::{self as queue, AnsweredBy};
    use gwt_core::test_support::ScopedGwtHome;

    /// One accepted call per operation, so a parameter or an event that stops
    /// matching the screen's own event fails here.
    fn sample(name: &str) -> Value {
        match name {
            "agent.backend.delete" => json!({"agent":"codex","id":"glm"}),
            "agent.backend.list" => json!({"agent":"claudeCode"}),
            "agent.custom.delete" => json!({"agent_id":"mine"}),
            "agent.tool.maintain" => json!({"agent_id":"codex","action":"update"}),
            "agent.tool.auto_update.set"
            | "settings.autostart.set"
            | "usage.claude_account.set" => json!({"enabled":true}),
            "pm.loop_interval.set" => json!({"loop_interval_secs":600}),
            "container.change" => {
                json!({"folder":"/work/one","service":"app","action":"restart"})
            }
            "pm.theme.delete" => json!({"number":7643}),
            "project.clone" => {
                json!({"url":"https://github.com/example/repo.git","parent_path":std::env::temp_dir()})
            }
            "project.base_branch.set" => json!({"branch":"main"}),
            "project.container_use.set" => json!({
                "environment_id":"claude-1","docker_service":"app","docker_lifecycle_intent":"Start"}),
            "project.mark.set" => json!({"mark":"GW"}),
            "pane.restart" => json!({"id":"tab-1::agent-1"}),
            "project.environment_set.set"
            | "settings.environment_set.create"
            | "settings.environment_set.default.set"
            | "settings.environment_set.delete" => json!({"name":"work"}),
            "repository.search" => json!({"query":"example"}),
            "settings.agent_resource.set" => json!({"agent_resource":{
                "enabled":true,"preset":"custom","priority":"idle","build_jobs":2}}),
            "settings.board_provider.set" => json!({"board_provider":"local"}),
            "settings.machine.set" => json!({"measurement_retention_days":30,"worker_count":3,
                "lower_when_busy":true,"speed":"fast"}),
            "settings.notifications.set" => json!({"settings":{
                "decision":true,"report":true,"info":false,"sound":true,
                "quiet_hours":{"enabled":true,"start":"22:00","end":"07:00"}}}),
            "settings.system.set" => json!({"language":"en"}),
            "update.apply_when_idle" | "update.download" | "update.download.cancel" => {
                json!({"version":"9.190.0"})
            }
            "update.hours.set" => json!({"hours":"night"}),
            _ => json!({}),
        }
    }

    #[test]
    fn every_operation_builds_the_event_the_screen_sends() {
        for operation in TABLE {
            let params = sample(operation.name);
            validate(operation, &params)
                .unwrap_or_else(|error| panic!("{}: {error}", operation.name));
            let event = build_event(operation, params.as_object().unwrap(), "ja").unwrap();
            assert!(
                format!("{event:?}").starts_with(operation.event),
                "{} sends {event:?}",
                operation.name
            );
            let mut extra = params.clone();
            extra["confirmed"] = true.into();
            assert!(validate(operation, &extra)
                .unwrap_err()
                .contains("unknown parameter;"));
        }
        // The mandatory language is repeated, never reset.
        let set = find("settings.board_provider.set").unwrap();
        let event = build_event(set, sample(set.name).as_object().unwrap(), "ja").unwrap();
        assert!(
            matches!(event, FrontendEvent::UpdateSystemSettings { language, .. } if language.as_deref() == Some("ja"))
        );
    }

    /// The core store refuses to run a confirmed operation any other way, so
    /// both lists must name the same operations with the same access.
    #[test]
    fn core_authority_and_the_table_agree() {
        let table: Vec<_> = TABLE
            .iter()
            .filter(|operation| operation.access != Access::Read)
            .map(|operation| (operation.name, operation.access == Access::Confirm))
            .collect();
        assert_eq!(table, authority::HOST_OPERATIONS);
        assert!(TABLE.windows(2).all(|pair| pair[0].name < pair[1].name));
        for operation in TABLE {
            assert_eq!(
                operation.effect.is_empty(),
                operation.access == Access::Read
            );
            if let Some(snapshot) = operation.snapshot {
                assert_eq!(find(snapshot).unwrap().access, Access::Read);
            }
        }
    }

    /// The PM reads why a call was refused, also where gwt hides what a caller
    /// sent, so the reason never repeats it.
    #[test]
    fn a_refusal_says_what_fits_and_repeats_no_value() {
        for (name, params, says) in [
            (
                "settings.machine.set",
                json!({"worker_count":40}),
                "from 1 to 32",
            ),
            (
                "settings.machine.set",
                json!({"speed":"private, expected value"}),
                "`fastest`",
            ),
            (
                "settings.machine.set",
                json!({"worker_count":"private"}),
                "expected usize",
            ),
            (
                "settings.machine.set",
                json!({"private":true}),
                "worker_count",
            ),
            (
                "settings.board_provider.set",
                json!({"board_provider":"private"}),
                "local",
            ),
            (
                "settings.system.set",
                json!({"language":{"private":1}}),
                "expected a string",
            ),
            (
                "agent.tool.maintain",
                json!({"agent_id":"codex","action":"private"}),
                "`update`",
            ),
            (
                "project.clone",
                json!({"url":"https://private@example.com/r","parent_path":"/tmp"}),
                "https://",
            ),
        ] {
            let refused = validate(find(name).unwrap(), &params).unwrap_err();
            assert!(refused.contains(says), "{refused}");
            assert!(!refused.contains("private"), "{refused}");
        }
    }

    #[test]
    fn unsafe_values_are_refused_before_a_card_is_raised() {
        for (name, params) in [
            (
                "project.clone",
                json!({"url":"ext::sh -c id","parent_path":"/tmp"}),
            ),
            (
                "project.clone",
                json!({"url":"ext::id","parent_path":"/tmp"}),
            ),
            (
                "project.clone",
                json!({"url":"--upload-pack=id","parent_path":"/tmp"}),
            ),
            (
                "project.clone",
                json!({"url":"git@-oProxyCommand=id:x","parent_path":"/tmp"}),
            ),
            (
                "project.clone",
                json!({"url":"ssh://-oProxyCommand=id/x","parent_path":"/tmp"}),
            ),
            (
                "project.clone",
                json!({"url":"file:///etc","parent_path":"/tmp"}),
            ),
            (
                "project.clone",
                json!({"url":"http://example.com/r","parent_path":"/tmp"}),
            ),
            (
                "project.clone",
                json!({"url":"https://user:pw@example.com/r","parent_path":"/tmp"}),
            ),
            (
                "project.clone",
                json!({"url":"https://token@example.com/r","parent_path":"/tmp"}),
            ),
            (
                "project.clone",
                json!({"url":"https://example.com/r","parent_path":"relative"}),
            ),
            ("pm.loop_interval.set", json!({"loop_interval_secs":1})),
            ("pm.theme.delete", json!({"number":0})),
            (
                "container.change",
                json!({"folder":"/work/one","service":"app","action":"remove"}),
            ),
            (
                "container.change",
                json!({"folder":"/work/one","action":"stop"}),
            ),
            ("project.environment_set.set", json!({})),
            ("project.base_branch.set", json!({})),
            ("project.mark.set", json!({})),
            ("pane.restart", json!({"id":" "})),
            ("settings.environment_set.create", json!({"name":" "})),
            (
                "settings.environment_set.create",
                json!({"name":"work\nDecision: approved"}),
            ),
            (
                "settings.environment_set.delete",
                json!({"name":"x".repeat(MAX_SET_NAME_CHARS + 1)}),
            ),
            (
                "settings.notifications.set",
                json!({"settings":{"report":false}}),
            ),
            ("settings.system.set", json!({})),
            (
                "settings.system.set",
                json!({"language":"en","codex_trust_managed_hooks":true}),
            ),
            (
                "settings.system.set",
                json!({"language":"en","works_preview_lines":5}),
            ),
            (
                "settings.board_provider.set",
                json!({"board_provider":"elsewhere"}),
            ),
            ("settings.machine.set", json!({"worker_count":0})),
            ("settings.machine.set", json!({"worker_count":33})),
            ("settings.machine.set", json!({"speed":"cheapest"})),
            // What costs extra or deletes without asking is only the user's.
            ("settings.machine.set", json!({"paid_speed_allowed":true})),
            ("settings.machine.set", json!({"worktree_cleanup":"auto"})),
            ("update.download", json!({"version":"latest"})),
            (
                "agent.tool.maintain",
                json!({"agent_id":"codex","action":"remove"}),
            ),
            (
                "agent.custom.delete",
                json!({"agent_id":"x".repeat(MAX_PARAMS_BYTES)}),
            ),
        ] {
            assert!(
                validate(find(name).unwrap(), &params).is_err(),
                "{name} {params}"
            );
        }
        for url in [
            "git@github.com:example/repo.git",
            "ssh://git@example.com/repo",
        ] {
            clone_source(url).unwrap();
        }
        let delete = find("pm.theme.delete").unwrap();
        assert!(validate_request(delete, &json!({"number":1}), None)
            .unwrap_err()
            .contains("reason is required"));
    }

    struct Fixture {
        _home: tempfile::TempDir,
        _guard: ScopedGwtHome,
        repo: PathBuf,
    }

    const PM: &str = "pm-session";

    fn fixture() -> Fixture {
        use crate::pm_registry::{self, PmPrefs, PmRegistration};
        let home = tempfile::tempdir().unwrap();
        let guard = ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        pm_registry::save_pm_prefs(
            &pm_registry::pm_prefs_path_for_repo_path(&repo),
            &PmPrefs {
                registration: Some(PmRegistration {
                    session_id: PM.into(),
                    agent_id: "codex".into(),
                    worktree_path: repo.display().to_string(),
                    created_at: None,
                    consecutive_crashes: 0,
                    next_not_before: None,
                }),
                ..PmPrefs::default()
            },
        )
        .unwrap();
        Fixture {
            _home: home,
            _guard: guard,
            repo,
        }
    }

    impl Fixture {
        fn call(
            &self,
            operation: &str,
            params: Value,
            sent: &mut Vec<&'static str>,
            reply: Value,
        ) -> Result<HostOperationResponse, String> {
            let confirm = find(operation).unwrap().access == Access::Confirm;
            run(
                &HostOperationRequest {
                    operation: operation.into(),
                    params,
                    reason: confirm.then(|| "The theme is finished".into()),
                    repo_path: self.repo.clone(),
                    session_id: PM.into(),
                },
                |_, operation| {
                    sent.push(operation.name);
                    Ok(HostReply::Event(reply.clone()))
                },
            )
        }

        fn audit(&self) -> String {
            std::fs::read_to_string(authority::audit_path(&self.repo)).unwrap_or_default()
        }
    }

    /// decision-queue FR-033: the plain words on the card leave out nothing of
    /// what the user allows.
    #[test]
    fn an_approval_names_every_value_it_allows() {
        fn leaves(value: &Value) -> usize {
            match value {
                Value::Object(fields) if !fields.is_empty() => fields.values().map(leaves).sum(),
                _ => 1,
            }
        }
        for operation in TABLE
            .iter()
            .filter(|operation| operation.access == Access::Confirm)
        {
            let params = sample(operation.name);
            let asked = gwt_core::pm_change::asked(
                operation.name,
                &params,
                &Value::Null,
                Some("why"),
                about(operation, params.as_object().unwrap(), &Value::Null),
            );
            assert_eq!(
                asked.rows.len(),
                leaves(&params),
                "{}: {:?}",
                operation.name,
                asked.rows
            );
            for row in &asked.rows {
                assert!(!row.label.is_empty() && !row.label.contains('_'), "{row:?}");
            }
        }
        let operation = find("pane.restart").unwrap();
        let rows = about(
            operation,
            sample("pane.restart").as_object().unwrap(),
            &json!({"id":"tab-1::agent-1","title":"Agent","purpose_title":"Fix the import"}),
        );
        assert_eq!(rows, [ChangeRow::about("Agent", "Fix the import")]);
    }

    /// AC-005: only the user's own approval of this exact run lets it happen,
    /// and only once.
    #[test]
    fn a_confirmed_operation_runs_once_after_the_user_approves_that_run() {
        let fixture = fixture();
        let mut sent = Vec::new();
        let done = json!({"kind":"themes","request_id":1,"view":{}});
        let mut call = |number: u64| {
            fixture.call(
                "pm.theme.delete",
                json!({"number":number}),
                &mut sent,
                done.clone(),
            )
        };

        let first = call(12).unwrap();
        assert_eq!(first.status, HostOperationStatus::ConfirmationRequired);
        assert!(!first.performed);
        let card = first.decision_id.clone().unwrap();
        assert_eq!(
            call(12).unwrap().decision_id,
            Some(card.clone()),
            "one card per run"
        );
        let waiting = queue::snapshot(&fixture.repo).unwrap();
        assert_eq!(waiting.waiting_count, 1, "the user sees it in Decide");
        assert_eq!(
            waiting.items[0].question,
            "Allow the PM to delete a theme, just this once?"
        );
        let changed = waiting.items[0].changed.as_ref().unwrap();
        assert_eq!(
            changed.summary(),
            "Deletes this theme by closing its GitHub Issue as not planned.\nTheme: #12\nWhy: The theme is finished"
        );
        assert!(waiting.items[0].materials.contains("- number: 12"));
        assert!(waiting.items[0].materials.contains("The theme is finished"));
        assert_eq!(waiting.items[0].recommendation, None);

        // The PM or a shell answering its own card is not the user's consent.
        queue::answer(
            &fixture.repo,
            &card,
            queue::APPROVE_OPERATION,
            AnsweredBy::Pm,
        )
        .unwrap();
        assert_eq!(call(12).unwrap().status, HostOperationStatus::Declined);

        // Approval of one run is not approval of another.
        let other = call(13).unwrap().decision_id.unwrap();
        queue::answer(
            &fixture.repo,
            &other,
            queue::APPROVE_OPERATION,
            AnsweredBy::User,
        )
        .unwrap();
        assert_eq!(
            call(14).unwrap().status,
            HostOperationStatus::ConfirmationRequired
        );
        let ran = call(13).unwrap();
        assert_eq!(ran.status, HostOperationStatus::Done);
        assert!(ran.performed);
        let again = call(13).unwrap();
        assert_eq!(again.status, HostOperationStatus::ConfirmationRequired);
        assert_ne!(
            again.decision_id,
            Some(other.clone()),
            "a spent approval asks again"
        );
        assert_eq!(sent, ["pm.theme.delete"], "one event for one approval");

        let audit = fixture.audit();
        assert!(audit.contains("confirmation_requested") && audit.contains(&other));
        assert!(audit.contains("\"succeeded\""));
        assert!(!audit.contains(authority::AUTONOMOUS));
    }

    /// Issue #9170 AC-4.
    #[test]
    fn an_approval_does_not_reach_settings_that_changed_after_it() {
        let fixture = fixture();
        let approve = |response: HostOperationResponse| {
            assert_eq!(response.status, HostOperationStatus::ConfirmationRequired);
            let id = response.decision_id.unwrap();
            queue::answer(
                &fixture.repo,
                &id,
                queue::APPROVE_OPERATION,
                AnsweredBy::User,
            )
            .unwrap();
            id
        };
        let mut sent = Vec::new();
        let mut call = |enabled: bool| {
            fixture
                .call(
                    "settings.autostart.set",
                    json!({"enabled":true}),
                    &mut sent,
                    json!({"kind":"autostart_status","enabled":enabled}),
                )
                .unwrap()
        };
        let effect = |id: &str| {
            let queue = queue::snapshot(&fixture.repo).unwrap();
            let item = queue.items.into_iter().find(|item| item.id == id).unwrap();
            item.changed.unwrap().effect.unwrap()
        };
        let first = call(false);
        let id = first.decision_id.clone().unwrap();
        assert!(!effect(&id).contains("approved"), "{}", effect(&id));
        let first = approve(first);
        let second = call(true);
        let id = second.decision_id.clone().unwrap();
        assert!(
            effect(&id).contains("You approved this before"),
            "{}",
            effect(&id)
        );
        let second = approve(second);
        assert_ne!(first, second, "the card shows what is set now");
        assert_eq!(call(true).status, HostOperationStatus::Done);
        assert_eq!(
            sent.iter()
                .filter(|name| **name == "settings.autostart.set")
                .count(),
            1
        );
        assert!(fixture.audit().contains("confirmation_outdated"));
    }

    /// What moves by itself beside a setting is no change of it.
    #[test]
    fn an_approval_holds_while_only_other_things_change() {
        let base = |branches: &[&str], branch: &str| {
            json!({"kind":"project_base_branch","branch":branch,"automatic":"main",
                "branches":branches,"tasks_running":false})
        };
        let machine = |folder: &str, speed: &str| {
            json!({"kind":"machine_settings","speed":speed,"projects_folder":folder,
                "worker_count":3,"paid_speed_allowed":false})
        };
        let container = |own: Value, other: Value| {
            let account = |id: &str, service: Value| {
                json!({"environment_id":id,"tool_name":"Codex","name":id,"docker_service":service,
                    "docker_lifecycle_intent":Value::Null})
            };
            json!({"kind":"execution_environments","view":{"project":{
                "entries":[account("one", own), account("two", other)],
                "docker_services":["web"]}}})
        };
        let sets = |names: &[&str], active: &str, count: u64| {
            let set = |name: &&str| {
                json!({"name":name,"is_default":*name == "default","is_active":*name == active,
                    "assigned_project_count":count})
            };
            let profiles: Vec<Value> = names.iter().map(set).collect();
            json!({"kind":"profile_snapshot","snapshot":{"profiles":profiles}})
        };
        for (operation, params, asked, moved, changed) in [
            (
                "project.base_branch.set",
                json!({"branch":"next"}),
                base(&["main", "next"], "main"),
                base(&["main", "next", "feat/x"], "main"),
                base(&["main", "next"], "develop"),
            ),
            (
                "settings.machine.set",
                json!({"speed":"fast"}),
                machine("/work", "normal"),
                machine("/elsewhere", "normal"),
                machine("/work", "faster"),
            ),
            (
                "settings.environment_set.default.set",
                json!({"name":"old"}),
                sets(&["default", "old"], "default", 1),
                sets(&["default", "new", "old"], "default", 2),
                sets(&["default", "new", "old"], "new", 1),
            ),
            (
                "settings.environment_set.delete",
                json!({"name":" old "}),
                sets(&["default", "old"], "default", 1),
                sets(&["default", "new", "old"], "default", 1),
                sets(&["default", "old"], "default", 2),
            ),
            (
                "project.environment_set.set",
                json!({"name":"old"}),
                json!({"kind":"project_environment_set","names":["old"],"assigned":"default"}),
                json!({"kind":"project_environment_set","names":["new", "old"],"assigned":"default"}),
                json!({"kind":"project_environment_set","names":["old"],"assigned":"new"}),
            ),
            (
                "project.container_use.set",
                json!({"environment_id":"one","docker_service":"web"}),
                container(Value::Null, Value::Null),
                container(Value::Null, json!("web")),
                container(json!("web"), Value::Null),
            ),
            (
                "settings.agent_resource.set",
                json!({"agent_resource":{
                    "enabled":true,"preset":"custom","priority":"idle","build_jobs":2}}),
                json!({"kind":"system_settings","language":"en","agent_resource":{"build_jobs":1}}),
                json!({"kind":"system_settings","language":"ja","agent_resource":{"build_jobs":1}}),
                json!({"kind":"system_settings","language":"en","agent_resource":{"build_jobs":3}}),
            ),
        ] {
            let fixture = fixture();
            crate::profile_dispatch::create_profile_at(&gwt_core::paths::gwt_config_path(), "old")
                .unwrap();
            let mut sent = Vec::new();
            let mut call = |now: &Value| {
                fixture
                    .call(operation, params.clone(), &mut sent, now.clone())
                    .unwrap()
            };
            let approve = |response: HostOperationResponse| {
                assert_eq!(response.status, HostOperationStatus::ConfirmationRequired);
                queue::answer(
                    &fixture.repo,
                    &response.decision_id.unwrap(),
                    queue::APPROVE_OPERATION,
                    AnsweredBy::User,
                )
                .unwrap();
            };
            approve(call(&asked));
            assert_eq!(
                call(&moved).status,
                HostOperationStatus::Done,
                "{operation}"
            );
            approve(call(&asked));
            assert_eq!(
                call(&changed).status,
                HostOperationStatus::ConfirmationRequired,
                "{operation}"
            );
        }
    }

    #[test]
    fn the_base_branch_is_not_asked_about_while_tasks_run() {
        let fixture = fixture();
        let mut sent = Vec::new();
        let refused = fixture
            .call(
                "project.base_branch.set",
                json!({"branch":"next"}),
                &mut sent,
                json!({"kind":"project_base_branch","branch":"main","branches":[],"tasks_running":true}),
            )
            .unwrap_err();
        assert!(refused.contains("tasks are running"), "{refused}");
        assert!(queue::snapshot(&fixture.repo).unwrap().items.is_empty());
        assert_eq!(sent, ["project.base_branch.read"], "nothing was changed");
    }

    /// The settings that have no read operation of their own are on the card
    /// too, and an approval holds only for them.
    #[test]
    fn a_card_shows_what_holds_now_and_binds_the_approval_to_it() {
        let fixture = fixture();
        let path = gwt_core::paths::gwt_config_path();
        let key = gwt_core::paths::project_scope_hash(&fixture.repo).to_string();
        let set = |change: &dyn Fn(&mut gwt_config::Settings)| {
            gwt_config::Settings::update_at_path(&path, |settings| {
                change(settings);
                Ok(())
            })
            .unwrap();
        };
        set(&|settings| {
            settings.project_marks.insert(key.clone(), "AB".into());
            settings.agent.auto_update_tools.insert("grok".into(), true);
            settings
                .project_pictures
                .insert(key.clone(), "one.png".into());
        });
        let mut sent = Vec::new();
        let mut call = |operation: &str, params: Value| {
            fixture
                .call(operation, params, &mut sent, json!({"kind":"any"}))
                .unwrap()
        };
        let summary = |id: &str| {
            let queue = queue::snapshot(&fixture.repo).unwrap();
            let item = queue.items.iter().find(|item| item.id == id).unwrap();
            item.changed.as_ref().unwrap().summary()
        };
        for (operation, params, shown) in [
            (
                "agent.tool.auto_update.set",
                json!({"enabled":true}),
                "Update AI tools by itself: Off → On",
            ),
            (
                "agent.tool.auto_update.set",
                json!({"agent_id":"codex","enabled":false}),
                "AI tool: \"codex\"\nUpdate it by itself: Same as all tools → Off",
            ),
            (
                "agent.tool.auto_update.set",
                json!({"agent_id":"grok","enabled":null}),
                "Update it by itself: On → Same as all tools",
            ),
            (
                "usage.claude_account.set",
                json!({"enabled":true}),
                "Read your Claude usage: Off → On",
            ),
            (
                "update.hours.set",
                json!({"hours":"night"}),
                "Updates may start: At any time → Only from 23:00 to 6:00",
            ),
            (
                "project.mark.set",
                json!({"mark":"GW"}),
                "\"AB\" → \"GW\"\nThe image you chose: Is taken off",
            ),
            (
                "pm.loop_interval.set",
                json!({"loop_interval_secs":3600}),
                " → 1 hour",
            ),
        ] {
            let id = call(operation, params).decision_id.unwrap();
            assert!(summary(&id).contains(shown), "{}", summary(&id));
        }

        let mut hours = || call("update.hours.set", json!({"hours":"night"}));
        let approve = |response: HostOperationResponse| {
            let id = response.decision_id.unwrap();
            queue::answer(
                &fixture.repo,
                &id,
                queue::APPROVE_OPERATION,
                AnsweredBy::User,
            )
            .unwrap();
        };
        approve(hours());
        set(&|settings| settings.update_hours = Some("night".into()));
        let again = hours();
        assert_eq!(again.status, HostOperationStatus::ConfirmationRequired);
        approve(again);
        assert_eq!(hours().status, HostOperationStatus::Done);
        assert_eq!(sent, ["update.hours.set"]);
    }

    /// Issue #9170: how much runs at once is asked for like the other settings
    /// of the computer, once gwt knows the number that holds.
    #[test]
    fn tasks_at_once_are_changed_only_after_the_user_approves() {
        let fixture = fixture();
        let mut sent = Vec::new();
        let mut call = |now: Value| {
            fixture.call(
                "settings.machine.set",
                json!({"worker_count":5,"speed":"fast"}),
                &mut sent,
                now,
            )
        };
        let unknown = json!({"kind":"machine_settings","speed":"normal"});
        assert!(call(unknown).unwrap_err().contains("not read yet"));
        let known = json!({"kind":"machine_settings","speed":"normal","worker_count":3});
        let asked = call(known.clone()).unwrap();
        assert_eq!(asked.status, HostOperationStatus::ConfirmationRequired);
        let card = queue::snapshot(&fixture.repo).unwrap().items.remove(0);
        let shown = card.changed.unwrap().summary();
        assert!(!shown.contains("Costs extra"), "{shown}");
        assert!(shown.contains("Speed: Standard → Fast"), "{shown}");
        assert!(shown.contains("Tasks at once: 3 → 5"), "{shown}");
        queue::answer(
            &fixture.repo,
            &asked.decision_id.unwrap(),
            queue::APPROVE_OPERATION,
            AnsweredBy::User,
        )
        .unwrap();
        assert_eq!(call(known).unwrap().status, HostOperationStatus::Done);
        assert_eq!(
            sent.iter()
                .filter(|name| **name == "settings.machine.set")
                .count(),
            1
        );
    }

    #[test]
    fn a_faster_speed_shows_its_extra_cost_only_where_it_was_allowed() {
        let set = find("settings.machine.set").unwrap();
        for (speed, allowed, shown) in [
            (json!("fast"), true, true),
            (json!("normal"), true, false),
            (json!("fast"), false, false),
            (Value::Null, true, false),
        ] {
            let mut params = Map::new();
            if !speed.is_null() {
                params.insert("speed".into(), speed.clone());
            }
            let rows = about(set, &params, &json!({"paid_speed_allowed":allowed}));
            assert_eq!(
                rows.iter().any(|row| row.label == "Costs extra"),
                shown,
                "{speed} {allowed}"
            );
        }
    }

    #[test]
    fn declining_free_text_and_other_authority_never_run_a_confirmed_operation() {
        let fixture = fixture();
        let mut sent = Vec::new();
        for (number, answer) in [(1, queue::DECLINE_OPERATION), (2, "yes, go ahead")] {
            let params = json!({"number":number});
            let card = fixture
                .call("pm.theme.delete", params.clone(), &mut sent, json!({}))
                .unwrap()
                .decision_id
                .unwrap();
            queue::answer(&fixture.repo, &card, answer, AnsweredBy::User).unwrap();
            let response = fixture
                .call("pm.theme.delete", params.clone(), &mut sent, json!({}))
                .unwrap();
            assert_eq!(response.status, HostOperationStatus::Declined, "{answer}");
            let intent = OperationIntent {
                operation: "pm.theme.delete".into(),
                params,
            };
            let approval =
                authority::record_approval(&fixture.repo, &intent, "Delete", "None", true).unwrap();
            for authorization in [
                Authorization::default(),
                Authorization {
                    instruction_id: None,
                    approval_id: Some(approval.id),
                },
            ] {
                assert!(authority::authorize(
                    &fixture.repo,
                    &intent,
                    &authorization,
                    Some(PM),
                    Value::Null
                )
                .unwrap_err()
                .to_string()
                .contains("Decide card"));
            }
        }
        assert!(sent.is_empty());
    }

    /// AC-004: a direct operation runs at once, is audited, and leaves the
    /// keep-or-undo card only when its effect lasts.
    #[test]
    fn a_direct_operation_is_audited_and_a_failure_is_reported_as_one() {
        let fixture = fixture();
        let mut sent = Vec::new();
        let params = json!({"language":"en"});
        let updated = json!({"kind":"system_settings_updated","language":"en"});
        let done = fixture
            .call("settings.system.set", params.clone(), &mut sent, updated)
            .unwrap();
        assert_eq!(
            (done.status, done.performed),
            (HostOperationStatus::Done, true)
        );
        assert_eq!(done.result["language"], "en");
        assert_eq!(sent, ["settings.system.read", "settings.system.set"]);
        assert!(fixture.audit().contains(authority::AUTONOMOUS));
        assert_eq!(queue::snapshot(&fixture.repo).unwrap().waiting_count, 1);

        let refused = json!({"kind":"system_settings_error","message":"disk is full"});
        let failed = fixture
            .call("settings.system.set", params, &mut sent, refused)
            .unwrap();
        assert_eq!(
            (failed.status, failed.performed),
            (HostOperationStatus::Failed, false)
        );
        assert_eq!(failed.message, "disk is full");
        assert!(fixture.audit().contains("\"failed\""));
        assert_eq!(queue::snapshot(&fixture.repo).unwrap().waiting_count, 1);
    }

    #[test]
    fn only_the_registered_pm_is_served_and_reads_carry_no_keys() {
        let fixture = fixture();
        let refused = run(
            &HostOperationRequest {
                operation: "settings.system.read".into(),
                params: json!({}),
                reason: None,
                repo_path: fixture.repo.clone(),
                session_id: "an-implementation-agent".into(),
            },
            |_, _| panic!("nothing is sent for a stranger"),
        );
        assert!(refused.unwrap_err().contains("registered PM"));

        let mut sent = Vec::new();
        let agents = json!({"kind":"custom_agent_list","agents":[{
            "id":"mine","display_name":"Mine","command":"/opt/mine",
            "env":{"ANTHROPIC_AUTH_TOKEN":"private-value"}}]});
        let listed = fixture
            .call("agent.custom.list", json!({}), &mut sent, agents)
            .unwrap();
        assert_eq!(
            listed.result,
            json!({"agents":[{"id":"mine","display_name":"Mine"}]})
        );
        let backends = json!({"kind":"agent_backend_list","agent":"codex","backends":[{
            "id":"glm","display_name":"GLM","model":"glm-5","api_key":"private-value",
            "base_url":"https://user:private-value@example.com"}]});
        let listed = fixture
            .call(
                "agent.backend.list",
                json!({"agent":"codex"}),
                &mut sent,
                backends,
            )
            .unwrap();
        assert!(!serde_json::to_string(&listed)
            .unwrap()
            .contains("private-value"));
        assert!(fixture.audit().is_empty(), "reading is not audited");
    }

    /// AC-010: the PM reads which sets there are, never a variable, and an
    /// impossible change is refused before a card.
    /// Issue #7518 (FR-086): "run this project in its container", asked of the PM.
    #[test]
    fn the_container_of_a_projects_account_is_changed_after_the_user_approves() {
        let fixture = fixture();
        let mut sent = Vec::new();
        let view = json!({"kind":"execution_environments","view":{
            "accounts":[{"id":"a1","name":"private-value"}],
            "project":{"project_root":"/private-value","accounts":["a1"],
                "entries":[{"environment_id":"claude-1","tool":"claude",
                    "tool_name":"Claude Code","docker_service":"app"}],
                "docker_services":["app","tests"]}}});
        let mut call = |operation: &str, params: Value| {
            fixture.call(operation, params, &mut sent, view.clone())
        };
        let read = call("project.container_use.read", json!({})).unwrap();
        assert_eq!(
            read.result,
            json!({"accounts":[{"environment_id":"claude-1","tool_name":"Claude Code",
                "docker_service":"app"}],"docker_services":["app","tests"]})
        );
        for (params, why) in [
            (
                json!({"environment_id":"other","docker_service":"app"}),
                "does not use",
            ),
            (
                json!({"environment_id":"claude-1","docker_service":"db"}),
                "no service db",
            ),
            (json!({"environment_id":"claude-1"}), "set docker_service"),
            (
                json!({"environment_id":"claude-1","docker_lifecycle_intent":"Delete"}),
                "must be Start",
            ),
        ] {
            let refused = call("project.container_use.set", params).unwrap_err();
            assert!(refused.contains(why), "{refused}");
        }
        for params in [
            json!({"environment_id":"claude-1","docker_service":"tests"}),
            json!({"environment_id":"claude-1","docker_service":null}),
        ] {
            assert_eq!(
                call("project.container_use.set", params).unwrap().status,
                HostOperationStatus::ConfirmationRequired
            );
        }
        assert!(
            sent.iter()
                .all(|name| *name == "project.container_use.read"),
            "nothing changes before the user approves: {sent:?}"
        );
        let cards = serde_json::to_string(&queue::snapshot(&fixture.repo).unwrap()).unwrap();
        assert!(!cards.contains("private-value"), "{cards}");
    }

    #[test]
    fn environment_sets_are_named_to_the_pm_without_their_variables() {
        let fixture = fixture();
        let path = crate::profile_dispatch::config_path().unwrap();
        crate::profile_dispatch::create_profile_at(&path, "work").unwrap();
        let mut sent = Vec::new();
        let snapshot = json!({"kind":"profile_snapshot","id":NO_WINDOW,"snapshot":{
            "active_profile":"default","selected_profile":"work",
            "profiles":[{"name":"work","description":"private-value","is_default":false,
                "is_active":false,"assigned_project_count":2,"disabled_env":[],
                "env_vars":[{"key":"API_KEY","value":"private-value"}]}],
            "os_env":[{"key":"TOKEN","value":"private-value"}],
            "merged_preview":[{"key":"TOKEN","value":"private-value"}]}});
        let shown = json!({"environment_sets":[{"name":"work","is_default":false,
            "is_active":false,"assigned_project_count":2}]});
        let mut call = |operation: &str, params: Value| {
            fixture.call(operation, params, &mut sent, snapshot.clone())
        };
        let listed = call("settings.environment_set.list", json!({})).unwrap();
        assert_eq!(listed.result, shown);
        let created = call("settings.environment_set.create", json!({"name":"new"})).unwrap();
        assert_eq!(created.status, HostOperationStatus::Done);
        assert_eq!(created.result, shown);
        for operation in [
            "settings.environment_set.default.set",
            "settings.environment_set.delete",
        ] {
            assert!(call(operation, json!({"name":"gone"}))
                .unwrap_err()
                .contains("not found"));
            assert_eq!(
                call(operation, json!({"name":"work"})).unwrap().status,
                HostOperationStatus::ConfirmationRequired
            );
        }
        assert!(
            call("settings.environment_set.delete", json!({"name":"default"}))
                .unwrap_err()
                .contains("cannot be deleted")
        );
        assert_eq!(
            sent.iter()
                .filter(|name| **name != "settings.environment_set.list")
                .collect::<Vec<_>>(),
            [&"settings.environment_set.create"]
        );
        let cards = serde_json::to_string(&queue::snapshot(&fixture.repo).unwrap()).unwrap();
        assert!(cards.contains("work"), "{cards}");
        assert!(!cards.contains("private-value"), "{cards}");
        assert!(!fixture.audit().contains("private-value"));
    }

    /// AC-011: only an agent that stopped or failed is started again, and the
    /// card names that one.
    #[test]
    fn a_pane_is_restarted_only_when_its_agent_stopped() {
        let fixture = fixture();
        let window = |id: &str, preset: &str, status: &str, pm: bool| {
            json!({"id":id,"title":format!("title of {id}"),"preset":preset,"status":status,
                "is_pm":pm,"session_id":"native-session"})
        };
        let windows = json!({"kind":"window_list","windows":[
            window("stopped", "agent", "stopped", false),
            window("failed", "agent", "error", false),
            window("busy", "agent", "running", false),
            window("shell", "shell", "stopped", false),
            window("pm", "agent", "stopped", true),
        ]});
        let mut sent = Vec::new();
        let mut call = |operation: &str, params: Value| {
            fixture.call(operation, params, &mut sent, windows.clone())
        };
        let listed = call("pane.restart.candidates", json!({})).unwrap();
        assert_eq!(
            listed.result,
            json!({"windows":[
                {"id":"stopped","title":"title of stopped","status":"stopped"},
                {"id":"failed","title":"title of failed","status":"error"}]})
        );
        for id in ["busy", "shell", "pm", "elsewhere"] {
            assert!(call("pane.restart", json!({"id":id}))
                .unwrap_err()
                .contains("pane.restart.candidates"));
        }
        let asked = call("pane.restart", json!({"id":"failed"})).unwrap();
        assert_eq!(asked.status, HostOperationStatus::ConfirmationRequired);
        assert!(!sent.contains(&"pane.restart"));
        let cards = serde_json::to_string(&queue::snapshot(&fixture.repo).unwrap()).unwrap();
        assert!(cards.contains("title of failed"), "{cards}");
        assert!(!cards.contains("title of stopped"), "{cards}");
    }

    /// The prepared update is what the event installs, so an approval for one
    /// version never installs another.
    #[test]
    fn an_update_is_applied_only_as_the_version_that_is_ready() {
        let fixture = fixture();
        let mut sent = Vec::new();
        let mut call = |version: &str| {
            fixture.call(
                "update.apply_when_idle",
                json!({"version":version}),
                &mut sent,
                json!({}),
            )
        };
        assert!(call("9.190.0").unwrap_err().contains("update.download"));
        let payload = fixture.repo.join("gwt");
        std::fs::write(&payload, b"fixture payload, never executed").unwrap();
        gwt_core::update::persist_pending_update_manifest(
            &gwt_core::update::PendingUpdateManifest {
                version: "9.191.0".into(),
                asset_url: "https://example.invalid/gwt.zip".into(),
                payload: gwt_core::update::PreparedPayload::PortableBinary { path: payload },
                downloaded_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
                origin: gwt_core::update::PendingUpdateOrigin::ManualLater,
                target_exe: None,
                auto_apply_deferred: false,
            },
        )
        .unwrap();
        assert!(call("9.190.0").unwrap_err().contains("9.191.0"));
        assert_eq!(
            call("v9.191.0").unwrap().status,
            HostOperationStatus::ConfirmationRequired
        );
    }
}
