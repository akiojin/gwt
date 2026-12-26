use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use crate::BranchListEntry;

pub mod codex_models;
mod issue_plan;
mod launch_request;
mod memory_cache;
pub(crate) mod model_ranks;
mod options;
mod profiles;
mod quick_start;
mod state;
#[cfg(test)]
mod test_support;
mod view_model;

use options::*;

pub use memory_cache::LaunchWizardMemoryCache;
pub(crate) use options::{apply_agent_speed, apply_reasoning, default_launch_tuning};

pub use options::{
    agent_setup_affordance, build_agent_options, build_builtin_agent_options, load_agent_options,
    AgentSetupAffordance, AgentSetupKind,
};
pub use profiles::{
    load_previous_launch_profile, load_previous_launch_profiles,
    previous_launch_profile_from_sessions, previous_launch_profiles_for_repo_from_sessions,
    previous_launch_profiles_from_sessions, quick_start_entries_from_sessions,
};
pub use quick_start::{load_quick_start_entries, load_sessions};

const DEFAULT_NEW_BRANCH_BASE_BRANCH: &str = "develop";
const BRANCH_TYPE_PREFIXES: [&str; 4] = ["feature/", "bugfix/", "hotfix/", "release/"];

/// Distinguishes the source bridge so branch names seed as `issue-{n}` vs
/// `spec-{n}` (kept independent of `linked_issue_number` because Branches-window
/// callers can know the number from a linkage store but not the source kind).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkedIssueKind {
    #[default]
    Issue,
    Spec,
}

impl LinkedIssueKind {
    fn branch_kind_segment(self) -> &'static str {
        "issue"
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LaunchWizardMode {
    Branch,
    StartWork,
    Knowledge,
    /// SPEC-3214 FR-010: standalone existing-branch picker (US-83
    /// SelectExistingBranch) that continues on a remote branch without
    /// minting a new work/* branch.
    ExistingBranch,
}

pub fn knowledge_launch_target_branch_name(_kind: LinkedIssueKind, number: u64) -> String {
    format!("work/issue-{number}")
}

#[cfg(test)]
mod work_item_unification_tests {
    use super::{knowledge_launch_target_branch_name, LinkedIssueKind};

    #[test]
    fn spec_compatibility_kind_uses_unified_work_issue_branch_for_new_launches() {
        assert_eq!(
            knowledge_launch_target_branch_name(LinkedIssueKind::Spec, 2014),
            "work/issue-2014"
        );
    }

    #[test]
    fn issue_kind_keeps_unified_work_issue_branch_for_new_launches() {
        assert_eq!(
            knowledge_launch_target_branch_name(LinkedIssueKind::Issue, 42),
            "work/issue-42"
        );
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LaunchWizardStep {
    QuickStart,
    FocusExistingSession,
    BranchAction,
    BranchTypeSelect,
    BranchNameInput,
    LaunchTarget,
    AgentSelect,
    ModelSelect,
    ReasoningLevel,
    RuntimeTarget,
    WindowsShell,
    DockerServiceSelect,
    DockerLifecycle,
    ExecutionMode,
}

/// SPEC-2014 FR-126/FR-128: progress rail クリックジャンプ（GotoStep）の対象フェーズ。
/// ManualSetup（ConfigureAndStart）の Setup 3ステップ + 入口を表す。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WizardPhase {
    Path,
    Settings,
    Runtime,
    Confirm,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct LaunchWizardOptionView {
    pub value: String,
    pub label: String,
    pub description: Option<String>,
    /// Agent-specific color hint used by the frontend for candidate rows.
    /// `agent_options` から派生した option のみが `Some` を持ち、branch
    /// type や model など agent 非関連の他選択肢は常に `None`。
    /// SPEC #2133 FR-009.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<gwt_agent::AgentColor>,
}

/// Read-only input assistance for the saved Issues candidate pool.
/// These choices do not normalize or replace any saved profile fields.
#[derive(Debug, Clone, serde::Serialize)]
pub struct SchedulerProfileChoices {
    pub agents: Vec<SchedulerAgentChoices>,
    pub docker_services: Vec<String>,
    pub default_docker_service: Option<String>,
    pub windows_shell_supported: bool,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct SchedulerAgentChoices {
    pub id: String,
    pub name: String,
    pub is_custom: bool,
    pub models: Vec<SchedulerModelChoices>,
    /// Issue #9052: the model of each proficiency level, `null` where the
    /// tool does not list one. Empty when gwt does not choose its model.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub level_models: std::collections::BTreeMap<String, Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_catalog_warning: Option<String>,
    pub model_suggestions: Vec<String>,
    pub default_model: String,
    pub reasoning_options: Vec<LaunchWizardOptionView>,
    pub default_reasoning: Option<String>,
    pub supports_model_input: bool,
    pub supports_fast_mode: bool,
    pub supports_skip_permissions: bool,
    pub session_modes: Vec<gwt_agent::SessionMode>,
}

/// An account that work uses only when the person chooses it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchWizardAccount {
    pub id: String,
    pub name: String,
    pub model: String,
    pub tools: Vec<&'static str>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct SchedulerModelChoices {
    pub value: String,
    pub label: String,
    pub reasoning_options: Vec<LaunchWizardOptionView>,
    pub default_reasoning: Option<String>,
    /// Codex only: why Ultrafast is not offered; `null` when it is available.
    pub ultrafast_unavailable_reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LaunchTargetKind {
    Agent,
    Shell,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuickStartLaunchMode {
    Resume,
    StartNew,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LaunchWizardLaunchPath {
    QuickStart,
    ManualSetup,
    FocusSession,
}

impl LaunchWizardLaunchPath {
    fn value(self) -> &'static str {
        match self {
            LaunchWizardLaunchPath::QuickStart => "quick_start",
            LaunchWizardLaunchPath::ManualSetup => "manual_setup",
            LaunchWizardLaunchPath::FocusSession => "focus_session",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LaunchWizardStartMethodKind {
    ConfigureAndStart,
    StartWithLastSettings,
    ContinueLastSession,
    OpenSessionPicker,
    FocusRunningSession,
    /// Issue #7771: open a plain shell from a launch that plans an Issue's
    /// agent in three stages, where the settings form is not shown.
    OpenShell,
}

impl LaunchWizardStartMethodKind {
    fn value(self) -> &'static str {
        match self {
            LaunchWizardStartMethodKind::ConfigureAndStart => "configure_and_start",
            LaunchWizardStartMethodKind::StartWithLastSettings => "start_with_last_settings",
            LaunchWizardStartMethodKind::ContinueLastSession => "continue_last_session",
            LaunchWizardStartMethodKind::OpenSessionPicker => "open_session_picker",
            LaunchWizardStartMethodKind::FocusRunningSession => "focus_running_session",
            LaunchWizardStartMethodKind::OpenShell => "open_shell",
        }
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct LaunchWizardQuickStartView {
    pub index: usize,
    pub tool_label: String,
    pub summary: String,
    pub resume_session_id: Option<String>,
    pub reuse_action_label: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct LaunchWizardStartMethodView {
    pub kind: String,
    pub label: String,
    pub badge: String,
    pub group: String,
    pub recommended: bool,
    pub summary: String,
    pub detail: Option<String>,
    pub enabled: bool,
    pub disabled_reason: Option<String>,
}

/// SPEC-2359 US-42 — Workspace Resume Picker entry.
///
/// One row in the modal that appears when the user clicks Resume on a
/// Workspace card. Each entry maps to a previously-assigned agent whose
/// `session_id` we can spawn with `claude --resume <uuid>` or
/// `codex resume <uuid>`. We deliberately keep this view backend-driven
/// so the picker can render without re-deriving runtime metadata from
/// storage on the client.
#[derive(Debug, Clone, serde::Serialize, PartialEq, Eq)]
pub struct ResumableAgentView {
    pub session_id: String,
    pub agent_id: String,
    pub display_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worktree_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_activity_at: Option<String>,
    /// `"session"` means we found a Session toml on disk with a non-empty
    /// `agent_session_id`, so the launcher can pass `--resume <uuid>` and
    /// the agent will pick up the previous conversation. `"metadata_only"`
    /// means we only have Workspace projection metadata (no Session toml
    /// for that id), so a fresh agent will be started while preserving
    /// the Workspace title / owner.
    pub resume_kind: ResumableAgentResumeKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lifecycle_status: Option<ResumableAgentLifecycleStatus>,
}

#[derive(Debug, Clone, Copy, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ResumableAgentResumeKind {
    Session,
    NativePicker,
    MetadataOnly,
}

#[derive(Debug, Clone, Copy, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ResumableAgentLifecycleStatus {
    Active,
    Interrupted,
    Running,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct LaunchWizardLiveSessionView {
    pub index: usize,
    pub name: String,
    pub detail: Option<String>,
    pub active: bool,
    pub runtime_status: String,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct LaunchWizardSummaryView {
    pub label: String,
    pub value: String,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct LaunchWizardHolderDecisionView {
    pub fingerprint: String,
    pub holder_session_id: String,
    pub holder_window_id: Option<String>,
    pub holder_summary: String,
    pub stop_available: bool,
    pub stop_unavailable_reason: Option<String>,
    pub move_available: bool,
    pub move_unavailable_reason: Option<String>,
}

/// SPEC-3864 FR-005..FR-007: wire form of [`AgentSetupAffordance`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct LaunchWizardAgentSetupView {
    pub agent_id: String,
    /// `"install"`, `"update"` or `"configure"`.
    pub kind: String,
    pub title: String,
    pub detail: String,
    /// Button label; absent when gwt cannot run the setup itself.
    pub action_label: Option<String>,
    pub pending: bool,
    pub status: Option<String>,
}

#[derive(Debug, Clone)]
struct AgentUpdateState {
    agent_id: String,
    pending: bool,
    status: String,
}

/// Issue #4079 AC-2: what an Issues Agent Settings save will do to the
/// candidate pool. Absent for every other wizard.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct LaunchWizardSchedulerPoolImpactView {
    /// `replace_head` — the save overwrites candidate index 0. Agent Settings
    /// never appends; adding a candidate is a `profiles.set` operation.
    pub action: String,
    /// Provider this save writes to index 0.
    pub agent_id: String,
    /// Provider currently at index 0, when the save switches it out.
    pub replaced_agent_id: Option<String>,
    pub title: String,
    pub detail: String,
    /// The `launch_profile_summary` the Monitor will report after the save.
    pub resulting_summary: String,
}

/// Issue #4911: the Agent Settings sets of Issues settings form, in
/// launch order. Absent for every other wizard.
#[derive(Debug, Clone, serde::Serialize)]
pub struct LaunchWizardSchedulerPoolView {
    /// The set the form is editing.
    pub active_index: usize,
    pub sets: Vec<LaunchWizardSchedulerPoolSetView>,
    /// Why no further set can be added; `None` while `＋` is available.
    pub add_disabled_reason: Option<String>,
    /// Why a set cannot be removed; `None` while `−` is available.
    pub remove_disabled_reason: Option<String>,
    /// The `launch_profile_summary` the Monitor will report after the save.
    pub resulting_summary: String,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct LaunchWizardSchedulerPoolSetView {
    pub agent_member_id: Option<String>,
    pub agent_id: String,
    /// Read-only rows for a set the form is not editing.
    pub summary: Vec<LaunchWizardSummaryView>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct LaunchWizardProgressStepView {
    pub key: String,
    pub label: String,
    pub state: String,
    pub detail: Option<String>,
}

/// Issue #7652 (SPEC #7007 items 243 and 251): the execution environment a
/// launch with the selected tool runs on, where it stands on the project's
/// list, and why each entry ahead of it is not the one used.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct LaunchWizardExecutionEnvironmentView {
    pub name: String,
    pub via_tool_name: String,
    /// Place on the project's list, counted from 1. `None` when the tool is
    /// not on that list.
    pub priority: Option<usize>,
    pub list_len: usize,
    pub note: String,
    pub skipped: Vec<LaunchWizardSkippedEnvironmentView>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct LaunchWizardSkippedEnvironmentView {
    pub priority: usize,
    pub name: String,
    pub reason: String,
}

/// A tool offered for a launch that starts work on an Issue (work-slots
/// FR-002: nobody registers an agent, so there is none to choose).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchWizardToolCandidate {
    /// `None` leaves the choice to gwt.
    pub tool: Option<String>,
    /// Why this tool cannot take the launch now. `None` when it can.
    pub unavailable_reason: Option<String>,
    /// The tool, model and reasoning the Issue's work gets on it.
    pub profile: Option<LaunchWizardPreviousProfile>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct LaunchWizardToolView {
    /// `None` leaves the choice to gwt.
    pub tool: Option<String>,
    pub name: String,
    pub selected: bool,
    pub available: bool,
    pub status: String,
}

/// Issue #7771 (SPEC #7007 mock v3): the three stages of a launch that
/// starts work on an Issue.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct LaunchWizardIssuePlanView {
    /// `"tool"`, `"plan"` or `"confirm"`. `None` while the start method
    /// is still being chosen.
    pub stage: Option<String>,
    pub issue_number: u64,
    pub tools: Vec<LaunchWizardToolView>,
    pub branch: String,
    pub branch_detail: String,
    pub permissions: String,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct LaunchWizardView {
    pub title: String,
    pub mode: LaunchWizardMode,
    pub holder_decision: Option<LaunchWizardHolderDecisionView>,
    pub branch_name: String,
    pub selected_branch_name: String,
    /// SPEC-2359 US-83 / FR-444: existing remote branches offered by the "open
    /// existing branch" picker (each dispatches `SelectExistingBranch`).
    pub open_branch_candidates: Vec<String>,
    pub linked_issue_number: Option<u64>,
    pub is_hydrating: bool,
    pub runtime_context_resolved: bool,
    pub hydration_error: Option<String>,
    pub start_methods: Vec<LaunchWizardStartMethodView>,
    pub quick_start_entries: Vec<LaunchWizardQuickStartView>,
    pub live_sessions: Vec<LaunchWizardLiveSessionView>,
    pub selected_launch_path: String,
    pub selected_quick_start_index: Option<usize>,
    pub selected_live_session_index: Option<usize>,
    pub branch_mode: String,
    pub branch_type_options: Vec<LaunchWizardOptionView>,
    pub selected_branch_type: Option<String>,
    pub launch_target_options: Vec<LaunchWizardOptionView>,
    pub selected_launch_target: String,
    pub agent_options: Vec<LaunchWizardOptionView>,
    /// Which place the open settings belong to. The screen names tools only.
    #[serde(skip_serializing)]
    pub selected_agent_member_id: Option<String>,
    pub selected_agent_id: String,
    /// The accounts that are used only when the person chooses them, for the
    /// selected tool. Without a choice gwt picks the account.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub account_options: Vec<LaunchWizardOptionView>,
    /// The value of the chosen one, empty when gwt picks.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub selected_account: String,
    /// The model that belongs to the chosen account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_model: Option<String>,
    /// gwt starts the model and reasoning of the work itself, so the form
    /// shows the choice and offers none.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub model_is_chosen: bool,
    pub model_options: Vec<LaunchWizardOptionView>,
    pub selected_model: String,
    pub reasoning_options: Vec<LaunchWizardOptionView>,
    pub selected_reasoning: String,
    pub runtime_target_options: Vec<LaunchWizardOptionView>,
    pub selected_runtime_target: String,
    /// Issue #7652 (item 197): whether the place the session runs is the one
    /// this project used last or a change made for this launch. `None` until
    /// the runtime step is shown.
    pub runtime_target_note: Option<String>,
    pub windows_shell_options: Vec<LaunchWizardOptionView>,
    pub selected_windows_shell: Option<String>,
    pub docker_service_options: Vec<LaunchWizardOptionView>,
    pub selected_docker_service: Option<String>,
    pub docker_lifecycle_options: Vec<LaunchWizardOptionView>,
    pub selected_docker_lifecycle: String,
    pub execution_mode_options: Vec<LaunchWizardOptionView>,
    pub selected_execution_mode: String,
    pub skip_permissions: bool,
    pub show_agent_settings: bool,
    pub show_reasoning: bool,
    pub show_runtime_target: bool,
    pub show_windows_shell: bool,
    pub show_docker_service: bool,
    pub show_docker_lifecycle: bool,
    pub show_execution_mode: bool,
    pub show_skip_permissions: bool,
    pub show_fast_mode: bool,
    pub show_codex_speed: bool,
    /// Why the selected Codex model has no Ultrafast; `null` when it does.
    pub codex_ultrafast_unavailable_reason: Option<String>,
    /// SPEC-3152: render the Hermes launch-options section (provider / model /
    /// profile / advanced) in the Settings form.
    pub show_hermes_options: bool,
    pub hermes_needs_setup: bool,
    /// SPEC-3151 FR-008: render the OpenCode launch-options section (free-text
    /// `provider/model`) in the Settings form.
    pub show_opencode_options: bool,
    /// SPEC-3151 FR-009: `true` when OpenCode has no AI provider configured, so
    /// the wizard shows a non-blocking "OpenCode is not set up" hint with an
    /// in-pane setup launcher. Only meaningful for the OpenCode agent.
    pub opencode_needs_setup: bool,
    /// SPEC-3864 FR-005..FR-007: agent-independent setup affordance for the
    /// selected built-in (install when no `Installed` / `latest` route exists,
    /// configure when first-time setup is missing). `None` when launchable.
    pub agent_setup: Option<LaunchWizardAgentSetupView>,
    /// Issue #9054: set when gwt's safety hooks do not run in the selected
    /// agent, so the operator knows before launching it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub safety_hooks_notice: Option<String>,
    /// Issue #4079 AC-2: filled by the app runtime when this wizard is the
    /// Issues Agent Settings form, so the operator sees which candidate
    /// the save writes before committing it.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(rename = "issue_monitor_pool_impact")]
    pub scheduler_pool_impact: Option<LaunchWizardSchedulerPoolImpactView>,
    /// Issue #4911: filled by the app runtime when this wizard is the Issue
    /// Monitor settings form, which edits every Agent Settings set.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(rename = "issue_monitor_pool")]
    pub scheduler_pool: Option<LaunchWizardSchedulerPoolView>,
    /// Issue #7652: filled by the app runtime, which knows the project's
    /// list, for a launch that starts an agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub execution_environment: Option<LaunchWizardExecutionEnvironmentView>,
    /// Issue #7771: present when this launch plans an Issue's agent in three
    /// stages. Absent for every other launch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issue_plan: Option<LaunchWizardIssuePlanView>,
    pub hermes_provider: String,
    pub hermes_provider_options: Vec<String>,
    /// Issue #3863: model candidates for the selected provider (blank
    /// provider = config default provider), from `providers.<id>.models`.
    pub hermes_model_options: Vec<String>,
    pub hermes_profile: String,
    /// Issue #3863: `agent.personalities` keys.
    pub hermes_profile_options: Vec<String>,
    pub hermes_toolsets: String,
    /// Issue #3863: toolset names known to the user's Hermes config.
    pub hermes_toolset_options: Vec<String>,
    pub hermes_skills: String,
    /// Issue #3863: installed skill names under the user's Hermes home.
    pub hermes_skill_options: Vec<String>,
    pub hermes_max_turns: String,
    pub hermes_safe_mode: bool,
    pub show_branch_controls: bool,
    pub show_start_methods: bool,
    pub show_back_button: bool,
    pub show_manual_setup: bool,
    pub show_runtime_confirmation: bool,
    /// SPEC-2014 FR-127: ManualSetup の Confirm ステップ（読み取りサマリ + Launch）。
    pub show_confirm: bool,
    // SPEC-2014 Amendment 2026-05-20 (FR-057): gate the Linked issue section
    // so it only renders when the wizard was opened through the Knowledge
    // Issue Bridge (linked_issue_kind == Some(Issue) AND number is some).
    pub show_linked_issue: bool,
    pub runtime_resolution_pending: bool,
    pub runtime_resolution_message: Option<String>,
    pub launch_materialization_pending: bool,
    /// Actions of the page answered so far. Until its own action is counted
    /// here, the page keeps showing what was just chosen (launch-wizard FR-188).
    pub answered_actions: u64,
    /// It was started from the one sheet, which asks for nothing more
    /// (launch-wizard FR-192).
    pub one_go: bool,
    pub launch_materialization_message: Option<String>,
    pub primary_action_label: String,
    pub primary_action_enabled: bool,
    pub progress_steps: Vec<LaunchWizardProgressStepView>,
    pub fast_mode: bool,
    pub codex_speed: gwt_agent::CodexSpeed,
    pub launch_summary: Vec<LaunchWizardSummaryView>,
    /// SPEC-2014 FR-126/FR-128: 現在のウィザードフェーズ（rail 表示・クリック判定用）。
    pub phase: WizardPhase,
    pub error: Option<String>,
    /// Issue #3962 AC-5: non-blocking hint shown when a restored model is no
    /// longer offered by the agent and the wizard fell back to the default.
    pub model_fallback_notice: Option<String>,
}

#[derive(Debug, Clone)]
pub struct AgentOption {
    pub id: String,
    pub name: String,
    pub available: bool,
    pub installed_version: Option<String>,
    pub custom_agent: Option<gwt_agent::CustomCodingAgent>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickStartEntry {
    pub session_id: String,
    /// Execution owner persisted with the durable gwt Session. Provider
    /// resume ids are not sufficient authority lineage on their own.
    pub linked_issue_number: Option<u64>,
    pub agent_id: String,
    pub tool_label: String,
    pub model: Option<String>,
    pub reasoning: Option<String>,
    pub resume_session_id: Option<String>,
    pub live_window_id: Option<String>,
    pub skip_permissions: bool,
    pub codex_fast_mode: bool,
    pub codex_speed: gwt_agent::CodexSpeed,
    pub runtime_target: gwt_agent::LaunchRuntimeTarget,
    pub docker_service: Option<String>,
    pub docker_lifecycle_intent: gwt_agent::DockerLifecycleIntent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchWizardPreviousProfile {
    pub agent_id: String,
    pub model: Option<String>,
    pub reasoning: Option<String>,
    pub session_mode: gwt_agent::SessionMode,
    pub skip_permissions: bool,
    /// Issue #4228: Fast Mode for `agent_id`. The wizard restores it only onto
    /// that same agent, so a Codex opt-in can never decide a Claude launch.
    pub fast_mode: bool,
    pub codex_speed: gwt_agent::CodexSpeed,
    pub runtime_target: gwt_agent::LaunchRuntimeTarget,
    pub docker_service: Option<String>,
    pub docker_lifecycle_intent: gwt_agent::DockerLifecycleIntent,
    pub windows_shell: Option<gwt_agent::WindowsShellKind>,
    /// Issue #3863 AC-7: Hermes-specific values from the previous Hermes
    /// launch. Always default for other agents.
    pub hermes: HermesLaunchPreferences,
}

/// Issue #3863 AC-7: the Hermes launch options worth restoring across
/// launches. Safe mode is deliberately excluded — it disables gwt hooks, so
/// it must be re-chosen per launch.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HermesLaunchPreferences {
    pub provider: Option<String>,
    pub profile: Option<String>,
    pub toolsets: Option<String>,
    pub skills: Option<String>,
    pub max_turns: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LaunchWizardPreviousProfiles {
    default_agent_id: Option<String>,
    by_agent: HashMap<String, LaunchWizardPreviousProfile>,
    /// SPEC-2014 FR-032/FR-035: repo-local 最新 successful session から得られる
    /// runtime_target / docker_service / docker_lifecycle_intent の復元元。
    /// agent 識別系 (by_agent) は cross-repo の global preference を表すのに対し、
    /// repo_local は per-repo の runtime/Docker 永続化を担う。
    repo_local: Option<LaunchWizardPreviousProfile>,
}

impl LaunchWizardPreviousProfiles {
    pub fn from_profile(profile: Option<LaunchWizardPreviousProfile>) -> Self {
        let Some(profile) = profile else {
            return Self::default();
        };
        let default_agent_id = Some(profile.agent_id.clone());
        let by_agent = HashMap::from([(profile.agent_id.clone(), profile.clone())]);
        Self {
            default_agent_id,
            by_agent,
            repo_local: Some(profile),
        }
    }

    /// SPEC-2014 FR-032: repo-local previous profile を別途差し込む。
    /// テスト・production 双方で agent map とは独立に runtime 復元元を構成できる。
    pub fn with_repo_local(mut self, profile: Option<LaunchWizardPreviousProfile>) -> Self {
        self.repo_local = profile;
        self
    }

    /// Agent Settings override model/reasoning/speed defaults; session runtime
    /// and exact Resume inputs remain owned by their existing paths.
    pub fn with_agent_defaults(
        mut self,
        profiles: impl IntoIterator<Item = LaunchWizardPreviousProfile>,
    ) -> Self {
        let mut seen = std::collections::HashSet::new();
        for profile in profiles {
            if !seen.insert(profile.agent_id.clone()) {
                continue;
            }
            if self.default_agent_id.is_none() {
                self.default_agent_id = Some(profile.agent_id.clone());
            }
            if let Some(existing) = self.by_agent.get_mut(&profile.agent_id) {
                existing.model = profile.model;
                existing.reasoning = profile.reasoning;
                existing.fast_mode = profile.fast_mode;
                existing.codex_speed = profile.codex_speed;
            } else {
                self.by_agent.insert(profile.agent_id.clone(), profile);
            }
        }
        self
    }

    pub fn preferred_agent_id(&self) -> Option<&str> {
        self.default_agent_id.as_deref()
    }

    pub fn profile_for(&self, agent_id: &str) -> Option<&LaunchWizardPreviousProfile> {
        self.by_agent.get(agent_id)
    }

    /// SPEC-2014 FR-032/FR-035: repo-local previous profile を返す。
    pub fn repo_local(&self) -> Option<&LaunchWizardPreviousProfile> {
        self.repo_local.as_ref()
    }

    pub fn preferred_profile(&self) -> Option<&LaunchWizardPreviousProfile> {
        self.preferred_agent_id()
            .and_then(|agent_id| self.profile_for(agent_id))
            .or_else(|| self.repo_local())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AgentLaunchDraft {
    model: String,
    reasoning: String,
    /// SPEC-1921 US-20 / FR-123: whether `reasoning` was an explicit user or
    /// restored selection (preserve/clamp on model change) rather than an
    /// untouched model default (follow the target model's default).
    reasoning_explicit: bool,
    mode: String,
    resume_session_id: Option<String>,
    skip_permissions: bool,
    codex_fast_mode: bool,
    codex_speed: gwt_agent::CodexSpeed,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ShellLaunchConfig {
    pub working_dir: Option<PathBuf>,
    pub branch: Option<String>,
    pub base_branch: Option<String>,
    pub display_name: String,
    pub runtime_target: gwt_agent::LaunchRuntimeTarget,
    pub docker_service: Option<String>,
    pub docker_lifecycle_intent: gwt_agent::DockerLifecycleIntent,
    pub windows_shell: Option<gwt_agent::WindowsShellKind>,
    pub env_vars: HashMap<String, String>,
    pub remove_env: Vec<String>,
    /// SPEC-3151 FR-010: when `Some`, run this command on the host instead of
    /// the detected interactive shell (e.g. `bunx`/`opencode` for the OpenCode
    /// setup launcher). `None` keeps the default shell behavior.
    pub command_override: Option<String>,
    /// SPEC-3151 FR-010: arguments for `command_override`. Ignored when
    /// `command_override` is `None`.
    pub command_args_override: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveSessionEntry {
    pub session_id: String,
    pub window_id: String,
    pub agent_id: String,
    pub kind: String,
    pub name: String,
    pub detail: Option<String>,
    pub active: bool,
    pub runtime_status: crate::WindowProcessStatus,
}

impl QuickStartEntry {
    fn reuse_action_label(&self) -> Option<&'static str> {
        if self.live_window_id.is_some() {
            Some("Focus")
        } else if self.resume_session_id.is_some() {
            Some("Resume")
        } else {
            None
        }
    }

    fn can_reuse(&self) -> bool {
        self.reuse_action_label().is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DockerWizardContext {
    pub services: Vec<String>,
    pub suggested_service: Option<String>,
}

#[derive(Debug, Clone)]
pub struct LaunchWizardContext {
    pub selected_branch: BranchListEntry,
    pub normalized_branch_name: String,
    pub worktree_path: Option<PathBuf>,
    pub quick_start_root: PathBuf,
    pub live_sessions: Vec<LiveSessionEntry>,
    pub docker_context: Option<DockerWizardContext>,
    pub docker_service_status: gwt_docker::ComposeServiceStatus,
    pub linked_issue_number: Option<u64>,
    /// Source kind of the SPEC/Issue knowledge bridge that opened this wizard.
    /// `None` for Branches-window callers, preserving non-breaking behavior.
    pub linked_issue_kind: Option<LinkedIssueKind>,
    /// Whether the locally installed Claude Code can offer the opt-in
    /// `ultracode` reasoning option. Defaults to `false`.
    pub ultracode_supported: bool,
    /// Whether Claude Code dynamic workflows are enabled in the current
    /// environment.
    pub claude_workflows_enabled: bool,
}

impl LaunchWizardContext {
    /// Returns the auto-seeded suffix `"{kind}-{number}"` (e.g. `"issue-42"`,
    /// `"spec-2014"`) when both `linked_issue_kind` and `linked_issue_number`
    /// are present. Used during `BranchAction::CreateNew` and `BranchTypeSelect`
    /// to pre-fill `branch_name` per SPEC-2014 FR-025.
    pub fn linked_issue_branch_suffix(&self) -> Option<String> {
        let number = self.linked_issue_number?;
        let kind = self.linked_issue_kind?;
        Some(format!("{}-{}", kind.branch_kind_segment(), number))
    }
}

#[derive(Debug, Clone)]
pub struct LaunchWizardHydration {
    pub selected_branch: Option<BranchListEntry>,
    pub normalized_branch_name: String,
    pub worktree_path: Option<PathBuf>,
    pub quick_start_root: PathBuf,
    pub docker_context: Option<DockerWizardContext>,
    pub docker_service_status: gwt_docker::ComposeServiceStatus,
    pub agent_options: Vec<AgentOption>,
    pub quick_start_entries: Vec<QuickStartEntry>,
    pub previous_profiles: Option<LaunchWizardPreviousProfiles>,
    /// SPEC-2359 US-83 / FR-444: eligible existing remote branches the user can
    /// pick to continue on (the "open existing branch" picker). Empty when no
    /// branch listing was available. Preserved across runtime re-resolution.
    pub open_branch_candidates: Vec<String>,
}

#[derive(Debug, Clone)]
pub enum LaunchWizardLaunchRequest {
    Agent(Box<gwt_agent::LaunchConfig>),
    Shell(Box<ShellLaunchConfig>),
}

impl LaunchWizardLaunchRequest {
    /// SPEC #3200 T-040/FR-006: when the project opted into unattended autonomous
    /// mode, force `skip_permissions` on a monitor-launched implementation agent
    /// so it runs without stalling on a permission prompt. A no-op when
    /// autonomous mode is off (preserves SPEC #3165 human-gated behavior exactly)
    /// and for non-agent (shell) launches.
    pub fn force_skip_permissions_for_autonomous(&mut self, autonomous_mode: bool) {
        if autonomous_mode {
            if let LaunchWizardLaunchRequest::Agent(config) = self {
                config.skip_permissions = true;
            }
        }
    }

    /// Issue #4543 AC-6: record which launch surface this request came from,
    /// and re-run the shared validator against the argv and environment the
    /// request actually carries.
    ///
    /// Issues identifies itself — and may force skip-permissions —
    /// only after the wizard has already built the config. Without this the
    /// recorded decision would describe the wizard's guess rather than the
    /// launch that ships, and a post-build `skip_permissions = true` on a
    /// provider with no mapping would go back to being invisible.
    ///
    /// A no-op for non-agent (shell) launches.
    pub fn record_permission_launch_source(&mut self, source: gwt_agent::PermissionLaunchSource) {
        if let LaunchWizardLaunchRequest::Agent(config) = self {
            config.permission_decision = gwt_agent::redecide_for_materialized_launch(
                &config.permission_decision,
                source,
                config.skip_permissions,
                &config.args,
                &config.env_vars,
            );
        }
    }

    /// Issue #3478 (AC-1): inject the machine-readable autonomous execution
    /// context so the agent's hooks can recognize an unattended session and
    /// convert its confirmation questions into NeedsHuman handoffs.
    ///
    /// A no-op when autonomous mode is off and for non-agent (shell) launches,
    /// so every human-driven launch keeps its exact current environment.
    pub fn set_autonomous_execution_context(&mut self, autonomous_mode: bool, issue_number: u64) {
        if !autonomous_mode {
            return;
        }
        if let LaunchWizardLaunchRequest::Agent(config) = self {
            config.env_vars.insert(
                crate::autonomous_handoff::GWT_AUTONOMOUS_EXECUTION_ENV.to_string(),
                "1".to_string(),
            );
            config.env_vars.insert(
                crate::autonomous_handoff::GWT_AUTONOMOUS_ISSUE_ENV.to_string(),
                issue_number.to_string(),
            );
        }
    }

    /// Issue #4217 (AC-2): record that Issues started this launch.
    ///
    /// Unconditional on purpose. `set_autonomous_execution_context` below is
    /// gated on the project's `autonomous_mode` preference, which answers a
    /// different question — whether the project opted into unattended
    /// operation — and a monitor launch made while that preference reads false
    /// therefore looked human-driven to every gate downstream. The launch then
    /// stalled waiting for a human who was never asked to be there (#3777,
    /// #3697). Nobody is watching a monitor-started launch either way, so the
    /// route is a fact about how it started, not a setting.
    ///
    /// A no-op for non-agent (shell) launches.
    pub fn set_scheduler_launch_route(&mut self) {
        if let LaunchWizardLaunchRequest::Agent(config) = self {
            config.launch_route = gwt_agent::LaunchRoute::Autonomous;
        }
    }

    /// Issue #3984 (AC-1): mark an independent-review dispatch launch.
    ///
    /// SPEC-3248 P8a already keeps the reviewer out of the implementer's
    /// Execution Control Record via `suppress_execution_control`; that flag is
    /// launch-local and invisible to the hooks, so the same decision is also
    /// published into the review agent's environment. Without it the identity
    /// and obligation gates treat the reviewer as a producing session whose
    /// settlement paths it can never reach, and the finished verdict never
    /// leaves the window.
    ///
    /// A no-op for non-agent (shell) launches.
    pub fn set_review_dispatch_context(&mut self, reviewed_sha: &str) {
        if let LaunchWizardLaunchRequest::Agent(config) = self {
            config.suppress_execution_control = true;
            config.is_ephemeral = true;
            config.ephemeral_base_ref = Some(reviewed_sha.to_string());
            // Hydration selected the implementation worktree. The existing
            // ephemeral resolver must materialize the review's detached cwd.
            config.working_dir = None;
            config.branch = None;
            config.base_branch = None;
            config.display_name = format!(
                "Review · Issue #{}",
                config.linked_issue_number.unwrap_or_default()
            );
            config.env_vars.insert(
                crate::scheduler_review::GWT_REVIEW_DISPATCH_ENV.to_string(),
                "1".to_string(),
            );
        }
    }
}

#[cfg(test)]
mod autonomous_launch_tests {
    use super::LaunchWizardLaunchRequest;

    fn agent_request(skip_permissions: bool) -> LaunchWizardLaunchRequest {
        let mut config = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::ClaudeCode).build();
        config.skip_permissions = skip_permissions;
        LaunchWizardLaunchRequest::Agent(Box::new(config))
    }

    #[test]
    fn autonomous_launch_forces_skip_permissions() {
        // SPEC #3200 T-040/FR-006: autonomous mode forces skip_permissions on an
        // agent launch so the unattended agent never stalls on a prompt.
        let mut request = agent_request(false);
        request.force_skip_permissions_for_autonomous(true);
        match request {
            LaunchWizardLaunchRequest::Agent(config) => assert!(config.skip_permissions),
            LaunchWizardLaunchRequest::Shell(_) => panic!("expected agent request"),
        }
    }

    /// Issue #3478 (AC-1): the autonomous execution context is machine-readable
    /// in the launched agent's environment.
    #[test]
    fn autonomous_launch_injects_the_execution_context() {
        let mut request = agent_request(false);
        request.set_autonomous_execution_context(true, 3478);
        match request {
            LaunchWizardLaunchRequest::Agent(config) => {
                assert_eq!(
                    config
                        .env_vars
                        .get(crate::autonomous_handoff::GWT_AUTONOMOUS_EXECUTION_ENV)
                        .map(String::as_str),
                    Some("1")
                );
                assert_eq!(
                    config
                        .env_vars
                        .get(crate::autonomous_handoff::GWT_AUTONOMOUS_ISSUE_ENV)
                        .map(String::as_str),
                    Some("3478")
                );
            }
            LaunchWizardLaunchRequest::Shell(_) => panic!("expected agent request"),
        }
    }

    /// Issue #4217 AC-2: Issues stamps the route it launched
    /// through, and it does so whatever the project's `autonomous_mode`
    /// preference says. That preference records an opt-in; it does not record
    /// who pressed the button, and conflating the two is what let a
    /// monitor-launched window classify itself as human-driven and stall
    /// (#3777, #3697).
    #[test]
    fn an_scheduler_launch_records_the_autonomous_route_regardless_of_the_preference() {
        for autonomous_mode in [true, false] {
            let mut request = agent_request(false);
            request.set_scheduler_launch_route();
            request.set_autonomous_execution_context(autonomous_mode, 4217);
            match request {
                LaunchWizardLaunchRequest::Agent(config) => {
                    assert_eq!(
                        config.launch_route,
                        gwt_agent::LaunchRoute::Autonomous,
                        "the route is a fact about the launch, not a setting \
                         (autonomous_mode = {autonomous_mode})"
                    );
                    assert!(!config.launch_route.is_attended());
                }
                LaunchWizardLaunchRequest::Shell(_) => panic!("expected agent request"),
            }
        }
    }

    /// AC-7: a launch nobody stamped stays attended, so every human-driven
    /// route keeps its visual-verification gate.
    #[test]
    fn an_unstamped_launch_stays_attended() {
        let request = agent_request(false);
        match request {
            LaunchWizardLaunchRequest::Agent(config) => {
                assert_eq!(config.launch_route, gwt_agent::LaunchRoute::Manual);
                assert!(config.launch_route.is_attended());
            }
            LaunchWizardLaunchRequest::Shell(_) => panic!("expected agent request"),
        }
    }

    /// Issue #3984 (AC-1): the review dispatch launch publishes both halves of
    /// the review contract — the P8a execution suppression and the marker its
    /// hooks read.
    #[test]
    fn review_dispatch_launch_marks_the_review_contract() {
        let mut request = agent_request(false);
        if let LaunchWizardLaunchRequest::Agent(config) = &mut request {
            config.working_dir = Some(std::path::PathBuf::from("implementation"));
            config.branch = Some("work/issue-42".to_string());
            config.base_branch = Some("develop".to_string());
            config.linked_issue_number = Some(42);
        }
        request.set_review_dispatch_context("reviewed-commit");
        match request {
            LaunchWizardLaunchRequest::Agent(config) => {
                assert!(
                    config.suppress_execution_control,
                    "the reviewer never owns the implementer's execution"
                );
                assert_eq!(
                    config
                        .env_vars
                        .get(crate::scheduler_review::GWT_REVIEW_DISPATCH_ENV)
                        .map(String::as_str),
                    Some("1")
                );
                assert!(config.is_ephemeral, "review must leave the owner worktree");
                assert_eq!(
                    config.ephemeral_base_ref.as_deref(),
                    Some("reviewed-commit")
                );
                assert!(config.working_dir.is_none());
                assert!(config.branch.is_none());
                assert!(
                    config.base_branch.is_none(),
                    "review must not start owner Work"
                );
                assert!(config.display_name.contains("Review"));
            }
            LaunchWizardLaunchRequest::Shell(_) => panic!("expected agent request"),
        }
    }

    /// Non-regression: an implementation launch is never marked as a review,
    /// so it keeps the producing-session gates in full.
    #[test]
    fn an_implementation_launch_carries_no_review_marker() {
        let request = agent_request(false);
        match request {
            LaunchWizardLaunchRequest::Agent(config) => {
                assert!(!config.suppress_execution_control);
                assert!(!config
                    .env_vars
                    .contains_key(crate::scheduler_review::GWT_REVIEW_DISPATCH_ENV));
            }
            LaunchWizardLaunchRequest::Shell(_) => panic!("expected agent request"),
        }
    }

    /// AC-1/AC-6 non-regression: a human-driven launch's environment is
    /// untouched, so nothing intercepts its question UI.
    #[test]
    fn non_autonomous_launch_leaves_the_environment_untouched() {
        let mut request = agent_request(false);
        request.set_autonomous_execution_context(false, 3478);
        match request {
            LaunchWizardLaunchRequest::Agent(config) => assert!(
                !config
                    .env_vars
                    .contains_key(crate::autonomous_handoff::GWT_AUTONOMOUS_EXECUTION_ENV),
                "off ⇒ no autonomous marker (SPEC #3165 preserved)"
            ),
            LaunchWizardLaunchRequest::Shell(_) => panic!("expected agent request"),
        }
    }

    #[test]
    fn non_autonomous_launch_leaves_skip_permissions_untouched() {
        // Default OFF must not change the human-gated launch's skip_permissions.
        let mut request = agent_request(false);
        request.force_skip_permissions_for_autonomous(false);
        match request {
            LaunchWizardLaunchRequest::Agent(config) => assert!(
                !config.skip_permissions,
                "off ⇒ unchanged (SPEC #3165 preserved)"
            ),
            LaunchWizardLaunchRequest::Shell(_) => panic!("expected agent request"),
        }
    }
}

#[derive(Debug, Clone)]
pub enum LaunchWizardCompletion {
    Launch(Box<LaunchWizardLaunchRequest>),
    UpdateAgent {
        agent_id: String,
        config: Box<ShellLaunchConfig>,
    },
    ResolveRuntime(Box<LaunchWizardLaunchRequest>),
    FocusWindow {
        window_id: String,
    },
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LaunchWizardAction {
    Select {
        index: usize,
    },
    Back,
    Cancel,
    SubmitText {
        value: String,
    },
    ApplyQuickStart {
        index: usize,
        mode: QuickStartLaunchMode,
    },
    UseStartMethod {
        method: LaunchWizardStartMethodKind,
    },
    SetLaunchPath {
        path: LaunchWizardLaunchPath,
    },
    SelectQuickStart {
        index: usize,
    },
    SelectLiveSession {
        index: usize,
    },
    FocusExistingSession {
        index: usize,
    },
    StopAndStartSuccessor {
        fingerprint: String,
        window_id: String,
    },
    MoveExistingPane {
        fingerprint: String,
        window_id: String,
    },
    SetBranchMode {
        create_new: bool,
    },
    SetBranchType {
        prefix: String,
    },
    SetBranchName {
        value: String,
    },
    /// SPEC-2359 US-83 / FR-444: pick an existing branch to continue on it. The
    /// worktree materializes on `<branch_name>` (tracking origin/<branch_name>
    /// when only the remote exists) without minting a new work/* branch, by
    /// switching the wizard out of the "new work branch" mode. `branch_name`
    /// may arrive as `origin/X` / `refs/remotes/origin/X` and is normalized.
    SelectExistingBranch {
        branch_name: String,
    },
    /// SPEC-2359 US-80: the optional Start Work intake prompt describing the
    /// work about to begin. Drives the duplicate-work advisory query.
    SetInitialPrompt {
        value: String,
    },
    SetLaunchTarget {
        target: LaunchTargetKind,
    },
    SetAgent {
        agent_id: String,
    },
    SetAgentMember {
        agent_member_id: String,
    },
    /// The tool a launch on an Issue starts on; `None` lets gwt choose.
    SetIssueTool {
        tool: Option<String>,
    },
    SetModel {
        model: String,
    },
    SetReasoning {
        reasoning: String,
    },
    SetRuntimeTarget {
        target: gwt_agent::LaunchRuntimeTarget,
    },
    SetWindowsShell {
        shell: gwt_agent::WindowsShellKind,
    },
    SetDockerService {
        service: String,
    },
    SetDockerLifecycle {
        intent: gwt_agent::DockerLifecycleIntent,
    },
    SetExecutionMode {
        mode: String,
    },
    SetLinkedIssue {
        issue_number: u64,
    },
    ClearLinkedIssue,
    SetSkipPermissions {
        enabled: bool,
    },
    SetFastMode {
        enabled: bool,
    },
    SetCodexSpeed {
        speed: gwt_agent::CodexSpeed,
    },
    SetCodexFastMode {
        enabled: bool,
    },
    /// Use one of `account_options`, or none so that gwt picks the account.
    SetAccount {
        #[serde(default)]
        account_id: String,
    },
    /// SPEC-3152: set a Hermes free-text launch option by field key
    /// (`provider` | `profile` | `toolsets` | `skills` | `max_turns`).
    SetHermesOption {
        field: String,
        value: String,
    },
    /// SPEC-3152: toggle Hermes `--safe-mode`.
    SetHermesSafeMode {
        enabled: bool,
    },
    /// SPEC-3864 FR-006 / FR-007: run the selected agent's setup affordance
    /// in an in-pane host shell — the descriptor's install command when the
    /// agent is missing, or `<runner> <setup_args>` (e.g. `opencode auth
    /// login`) when first-time configuration is missing. Setup state is
    /// host-global, so this always runs on the host.
    ///
    /// The SPEC-3151 wire tag `run_opencode_setup` stays accepted as an alias.
    #[serde(rename = "run_agent_setup", alias = "run_opencode_setup")]
    RunAgentSetup,
    Submit,
    /// SPEC-2014 FR-128: progress rail クリックで指定フェーズへ直接移動する。
    GotoStep {
        phase: WizardPhase,
    },
    /// Issue #4911: Issues Agent Settings form holds an ordered
    /// list of sets, one per launch candidate. The list lives in the app
    /// runtime next to the saved pool, so the runtime handles these four and
    /// the wizard state ignores them.
    AddAgentSettingsSet,
    RemoveAgentSettingsSet {
        index: usize,
    },
    MoveAgentSettingsSet {
        index: usize,
        to: usize,
    },
    /// Open another set in the form; the open one is kept as edited.
    SelectAgentSettingsSet {
        index: usize,
    },
}

#[derive(Debug, Clone)]
pub struct LaunchWizardState {
    pub context: LaunchWizardContext,
    pub wizard_mode: LaunchWizardMode,
    pub holder_decision: Option<LaunchWizardHolderDecisionView>,
    pub step: LaunchWizardStep,
    pub selected: usize,
    pub launch_path: LaunchWizardLaunchPath,
    pub selected_quick_start_index: Option<usize>,
    pub selected_live_session_index: Option<usize>,
    pub detected_agents: Vec<AgentOption>,
    pub quick_start_entries: Vec<QuickStartEntry>,
    previous_profiles: LaunchWizardPreviousProfiles,
    pub is_new_branch: bool,
    pub base_branch_name: Option<String>,
    pub launch_target: LaunchTargetKind,
    pub agent_id: String,
    agent_drafts: HashMap<String, AgentLaunchDraft>,
    pub model: String,
    pub reasoning: String,
    /// SPEC-1921 US-20 / FR-123: distinguishes an untouched model-default
    /// reasoning stop from an explicit user or restored selection so model
    /// changes can pick the target default vs. preserve/clamp respectively.
    reasoning_explicit: bool,
    pub mode: String,
    pub resume_session_id: Option<String>,
    pub runtime_target: gwt_agent::LaunchRuntimeTarget,
    pub windows_shell: gwt_agent::WindowsShellKind,
    pub docker_service: Option<String>,
    pub docker_lifecycle_intent: gwt_agent::DockerLifecycleIntent,
    pub skip_permissions: bool,
    pub codex_fast_mode: bool,
    pub codex_speed: gwt_agent::CodexSpeed,
    /// SPEC-3152: Hermes-specific launch options. Free-text fields map to
    /// `--provider` / `--profile` / `--toolsets` / `--skills` / `--max-turns`;
    /// `hermes_safe_mode` maps to `--safe-mode`. Only consumed for the Hermes
    /// agent; ignored otherwise.
    pub hermes_provider: String,
    pub hermes_profile: String,
    pub hermes_toolsets: String,
    pub hermes_skills: String,
    pub hermes_max_turns: String,
    pub hermes_safe_mode: bool,
    /// SPEC-3152 / Issue #3863: launch-option candidates enumerated from the
    /// user's `~/.hermes` (providers, models per provider, profiles,
    /// toolsets, skills), populated at wizard open. Empty in tests / when no
    /// config exists; the wizard then offers only the "use config default"
    /// and free-text "Other" entries.
    pub hermes_choices: gwt_skills::HermesLaunchChoices,
    /// Local models and keys of other companies, populated by the app runtime
    /// at wizard open (tools-and-accounts FR-035).
    pub(crate) accounts: Vec<LaunchWizardAccount>,
    pub(crate) account_id: String,
    /// SPEC-3864 FR-006: built-in agent ids (command keys) whose first-time
    /// configuration is missing, populated by the app runtime at wizard open
    /// (Hermes credentials, OpenCode provider auth, ...). Drives the
    /// `configure` setup affordance; never blocks launch.
    pub needs_configuration: std::collections::BTreeSet<String>,
    agent_update: Option<AgentUpdateState>,
    pub branch_name: String,
    /// SPEC-2359 US-80: optional Start Work intake prompt (always skippable).
    /// Empty string means the step was skipped or left blank.
    pub initial_prompt: String,
    /// What the user left for the agent that starts on the linked Issue
    /// (issue-window-sole-work-surface FR-072). It follows the prompt.
    pub start_note: String,
    pub completion: Option<LaunchWizardCompletion>,
    pub error: Option<String>,
    /// Issue #3962 AC-5: set when a restored model left the agent's catalog and
    /// the wizard silently fell back to the current default. A non-blocking
    /// hint, never an error — the launch still proceeds with the default model.
    pub model_fallback_notice: Option<String>,
    pub is_hydrating: bool,
    pub runtime_context_resolved: bool,
    pub runtime_resolution_pending: bool,
    pub runtime_resolution_message: Option<String>,
    pub launch_materialization_pending: bool,
    /// Actions of the page answered so far. Until its own action is counted
    /// here, the page keeps showing what was just chosen (launch-wizard FR-188).
    pub answered_actions: u64,
    pub launch_materialization_message: Option<String>,
    pub hydration_error: Option<String>,
    pub linked_issue_number: Option<u64>,
    start_method_selected: bool,
    /// Issue #4543 AC-3: which stored preference this wizard's permission
    /// setting came from. Recorded on the launch so a forced skip names the
    /// setting it overrode instead of appearing out of nowhere.
    permission_launch_source: gwt_agent::PermissionLaunchSource,
    /// Monitor profile editing and silent launches retain their own preferences.
    /// Ordinary wizard launches interpret legacy inputs as skip on / Fast off.
    preserve_profile_launch_preferences: bool,
    manual_setup_initialized: bool,
    /// SPEC-2014 FR-126/FR-127: ManualSetup で Runtime ステップから Confirm へ
    /// 進んだか。Runtime(編集) と Confirm(サマリ+Launch) を区別する。QuickStart /
    /// 即起動系では使用しない（常に false）。
    runtime_confirmed: bool,
    /// SPEC-2014 FR-128: 解決済み状態のまま Settings フォームへ戻った（Back/rail）か。
    /// resolved を破棄せず Settings を再表示し、branch 不変なら再解決を避ける（SC-082）。
    settings_revisited: bool,
    /// SPEC-2014 FR-128: 最後に runtime を解決した branch 名。branch 変更検出に使う。
    resolved_branch_name: Option<String>,
    /// SPEC-2359 US-83 / FR-444: eligible existing remote branches offered by the
    /// "open existing branch" picker. Set at hydration / Start Work open.
    pub open_branch_candidates: Vec<String>,
    /// Issue #7771: the tools offered for work on an Issue. Non-empty only
    /// for a launch that is planned in the three stages.
    issue_tools: Vec<LaunchWizardToolCandidate>,
    /// Which of them is chosen.
    issue_tool: Option<usize>,
    /// The place that a launch on an Issue takes.
    issue_place: Option<String>,
    /// Where a start from the one sheet runs. It is not asked about again
    /// (launch-wizard FR-192).
    one_go: Option<gwt_agent::LaunchRuntimeTarget>,
}
