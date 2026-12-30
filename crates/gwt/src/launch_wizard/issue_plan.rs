//! Issue #7771 (SPEC #7007 mock v3): a new launch that starts work on an
//! Issue is planned in three stages — Issue & tool, Launch plan, Confirm —
//! after the start method is chosen.
//!
//! The stages are the wizard's existing phases shown differently: the tool
//! stage is the Settings phase, the plan stage is the Runtime phase and the
//! confirm stage is the Confirm phase. Every other launch keeps the settings
//! form.

use super::*;

const STAGE_TOOL: &str = "tool";
const STAGE_PLAN: &str = "plan";
const STAGE_CONFIRM: &str = "confirm";

fn tool_name(tool: &str) -> String {
    gwt_agent::resolve_agent_id(tool).map_or_else(
        || tool.to_string(),
        |agent| agent.display_name().to_string(),
    )
}

impl LaunchWizardState {
    /// Offer `tools` for this launch, which then plans the Issue's work in
    /// three stages and starts in `place`. A launch with no Issue, a mode that
    /// is not a new launch on a branch, or no tools keeps the settings form.
    pub fn enable_issue_plan(
        &mut self,
        place: Option<String>,
        tools: Vec<LaunchWizardToolCandidate>,
    ) {
        let applies = self.linked_issue_number.is_some()
            && matches!(
                self.wizard_mode,
                LaunchWizardMode::Branch | LaunchWizardMode::Knowledge
            )
            && !self.preserve_profile_launch_preferences;
        self.issue_tools = if applies { tools } else { Vec::new() };
        self.issue_place = place.filter(|_| applies);
        // The first one that can start is the default, and gwt's own choice
        // comes before every tool.
        self.issue_tool = self
            .issue_tools
            .iter()
            .position(|candidate| candidate.unavailable_reason.is_none());
    }

    pub(super) fn issue_plan_enabled(&self) -> bool {
        !self.issue_tools.is_empty()
    }

    /// Whether the three stages are what the wizard is showing: the user
    /// chose to configure a new agent launch.
    pub(super) fn issue_plan_active(&self) -> bool {
        self.issue_plan_enabled()
            && self.launch_target_is_agent()
            && self.launch_path == LaunchWizardLaunchPath::ManualSetup
            && self.manual_setup_initialized
            && self.start_method_selected
    }

    fn selected_issue_tool(&self) -> Option<&LaunchWizardToolCandidate> {
        self.issue_tools.get(self.issue_tool?)
    }

    /// The place this launch takes. `None` for every launch that does not go
    /// through the three stages.
    pub fn issue_plan_place(&self) -> Option<&str> {
        self.issue_plan_active()
            .then_some(self.issue_place.as_deref())
            .flatten()
    }

    pub(super) fn issue_plan_blocks_submit(&self) -> bool {
        self.issue_plan_active() && self.selected_issue_tool().is_none()
    }

    pub(super) fn select_issue_tool(&mut self, tool: Option<&str>) {
        let Some((index, candidate)) = self
            .issue_tools
            .iter()
            .enumerate()
            .find(|(_, candidate)| candidate.tool.as_deref() == tool)
        else {
            return;
        };
        if let Some(reason) = candidate.unavailable_reason.clone() {
            self.error = Some(reason);
            return;
        }
        self.issue_tool = Some(index);
        self.apply_issue_tool_profile();
    }

    /// Start on the tool, model and reasoning the Issue's work gets. Nobody
    /// chooses a model here (agent-presets FR-032).
    pub(super) fn apply_issue_tool_profile(&mut self) {
        let Some(profile) = self
            .selected_issue_tool()
            .and_then(|candidate| candidate.profile.clone())
        else {
            return;
        };
        if self.agent_id != profile.agent_id {
            self.set_agent_id(&profile.agent_id);
        }
        self.apply_previous_agent_preferences(profile);
    }

    /// Take the whole sheet of a start by hand. What is left is one submit:
    /// the branch, the tool and the place are what the person chose.
    pub fn start_in_one_go(
        &mut self,
        ask: &crate::start_by_hand::StartByHandAsk,
        tool: Option<LaunchWizardToolCandidate>,
    ) {
        use crate::start_by_hand::StartByHandTarget;
        self.apply(LaunchWizardAction::UseStartMethod {
            method: LaunchWizardStartMethodKind::ConfigureAndStart,
        });
        if ask.target == StartByHandTarget::Terminal {
            self.set_launch_target(LaunchTargetKind::Shell);
        } else if self.issue_plan_enabled() {
            self.select_issue_tool(ask.tool.as_deref());
        } else if let Some(profile) = tool.and_then(|candidate| candidate.profile) {
            if self.agent_id != profile.agent_id {
                self.set_agent_id(&profile.agent_id);
            }
            self.apply_previous_agent_preferences(profile);
        }
        if self.error.is_some() {
            return;
        }
        if ask.target == StartByHandTarget::OneOff {
            self.initial_prompt = ask.request.trim().to_string();
        }
        if let Some(branch) = ask.branch.as_deref() {
            self.select_existing_branch(branch);
        }
        self.from_queue = ask.queued_issue().is_some();
        self.one_go = Some(if ask.docker {
            gwt_agent::LaunchRuntimeTarget::Docker
        } else {
            gwt_agent::LaunchRuntimeTarget::Host
        });
    }

    /// The place was chosen on the sheet, so nothing asks to confirm it.
    pub(super) fn place_one_go(&mut self) {
        let Some(target) = self.one_go else { return };
        if target == gwt_agent::LaunchRuntimeTarget::Docker && !self.has_docker_workflow() {
            self.error = Some("This branch does not say how to run in Docker.".to_string());
            return;
        }
        self.set_runtime_target(target);
        self.runtime_confirmed = true;
    }

    /// One sheet carries the whole start, and nothing asks again.
    pub fn starts_in_one_go(&self) -> bool {
        self.one_go.is_some()
    }

    /// A launch that was sent and has not ended yet.
    pub fn is_starting(&self) -> bool {
        self.runtime_resolution_pending || self.launch_materialization_pending
    }

    pub(super) fn issue_plan_stage(&self) -> Option<&'static str> {
        if !self.issue_plan_active() {
            return None;
        }
        match self.current_phase() {
            WizardPhase::Confirm => Some(STAGE_CONFIRM),
            WizardPhase::Runtime => Some(STAGE_PLAN),
            WizardPhase::Settings if self.runtime_resolution_pending => Some(STAGE_PLAN),
            WizardPhase::Settings => Some(STAGE_TOOL),
            WizardPhase::Path => None,
        }
    }

    /// Whether the progress rail names the three stages: while they are
    /// shown, and on the start-method screen in front of them.
    pub(super) fn issue_plan_rail(&self) -> bool {
        self.issue_plan_active() || (self.issue_plan_enabled() && !self.start_method_selected)
    }

    pub(super) fn issue_plan_primary_action_label(&self) -> Option<&'static str> {
        self.issue_plan_stage().map(|stage| match stage {
            STAGE_TOOL => "Continue to launch plan",
            STAGE_PLAN => "Continue to confirm",
            _ => "Start",
        })
    }

    pub(super) fn issue_plan_progress_steps_view(&self) -> Vec<LaunchWizardProgressStepView> {
        let stage = self.issue_plan_stage();
        let tool = match stage {
            Some(STAGE_TOOL) => "active",
            Some(_) => "done",
            None => "pending",
        };
        let plan = match stage {
            Some(STAGE_PLAN) => "active",
            Some(STAGE_CONFIRM) => "done",
            Some(_) if self.runtime_context_resolved => "done",
            _ => "pending",
        };
        let confirm = if stage == Some(STAGE_CONFIRM) || self.launch_materialization_pending {
            "active"
        } else {
            "pending"
        };
        let step = |key: &str, label: &str, state: &str, detail: Option<String>| {
            LaunchWizardProgressStepView {
                key: key.to_string(),
                label: label.to_string(),
                state: state.to_string(),
                detail,
            }
        };
        vec![
            step(STAGE_TOOL, "Issue & tool", tool, None),
            step(
                STAGE_PLAN,
                "Launch plan",
                plan,
                self.runtime_resolution_message.clone(),
            ),
            step(
                STAGE_CONFIRM,
                "Confirm",
                confirm,
                self.launch_materialization_message.clone(),
            ),
        ]
    }

    pub(super) fn issue_plan_view(&self) -> Option<LaunchWizardIssuePlanView> {
        if !self.issue_plan_enabled() {
            return None;
        }
        Some(LaunchWizardIssuePlanView {
            stage: self.issue_plan_stage().map(str::to_string),
            issue_number: self.linked_issue_number?,
            tools: self
                .issue_tools
                .iter()
                .enumerate()
                .map(|(index, candidate)| {
                    let starts = candidate.profile.as_ref().map(|profile| {
                        [
                            candidate
                                .tool
                                .is_none()
                                .then(|| format!("Now {}", tool_name(&profile.agent_id))),
                            profile.model.clone(),
                            profile.reasoning.clone(),
                        ]
                        .into_iter()
                        .flatten()
                        .collect::<Vec<_>>()
                        .join(" · ")
                    });
                    LaunchWizardToolView {
                        tool: candidate.tool.clone(),
                        name: candidate
                            .tool
                            .as_deref()
                            .map_or_else(|| "Let gwt choose".to_string(), tool_name),
                        selected: self.issue_tool == Some(index),
                        available: candidate.unavailable_reason.is_none(),
                        status: candidate
                            .unavailable_reason
                            .clone()
                            .or(starts)
                            .unwrap_or_default(),
                    }
                })
                .collect(),
            branch: self.branch_name.clone(),
            branch_detail: if self.is_new_branch {
                format!(
                    "Created from {}",
                    self.base_branch_name
                        .as_deref()
                        .unwrap_or(&self.context.selected_branch.name)
                )
            } else {
                "Existing branch".to_string()
            },
            permissions: if self.effective_skip_permissions() {
                "Skips permission prompts".to_string()
            } else {
                "Asks before risky actions".to_string()
            },
        })
    }

    /// The Issue, which leads the confirm stage's summary.
    pub(super) fn issue_plan_summary_view(&self) -> Vec<LaunchWizardSummaryView> {
        self.linked_issue_number
            .filter(|_| self.issue_plan_active())
            .map(|number| LaunchWizardSummaryView {
                label: "Issue".to_string(),
                value: format!("#{number}"),
            })
            .into_iter()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::super::test_support::*;
    use super::*;

    fn profile(agent_id: &str, reasoning: Option<&str>) -> LaunchWizardPreviousProfile {
        LaunchWizardPreviousProfile {
            agent_id: agent_id.to_string(),
            model: None,
            reasoning: reasoning.map(str::to_string),
            session_mode: gwt_agent::SessionMode::Normal,
            skip_permissions: false,
            fast_mode: false,
            codex_speed: gwt_agent::CodexSpeed::Off,
            runtime_target: gwt_agent::LaunchRuntimeTarget::Host,
            docker_service: None,
            docker_lifecycle_intent: Default::default(),
            windows_shell: None,
            hermes: Default::default(),
        }
    }

    fn candidates() -> Vec<LaunchWizardToolCandidate> {
        let codex = LaunchWizardPreviousProfile {
            codex_speed: gwt_agent::CodexSpeed::Ultrafast,
            ..profile("codex", Some("high"))
        };
        vec![
            LaunchWizardToolCandidate {
                tool: None,
                unavailable_reason: None,
                profile: Some(codex.clone()),
            },
            LaunchWizardToolCandidate {
                tool: Some("claude".to_string()),
                unavailable_reason: None,
                profile: Some(profile("claude", None)),
            },
            LaunchWizardToolCandidate {
                tool: Some("codex".to_string()),
                unavailable_reason: None,
                profile: Some(codex),
            },
            LaunchWizardToolCandidate {
                tool: Some("grok".to_string()),
                unavailable_reason: Some("Grok Build is at its usage limit.".to_string()),
                profile: None,
            },
        ]
    }

    fn choose(tool: Option<&str>) -> LaunchWizardAction {
        LaunchWizardAction::SetIssueTool {
            tool: tool.map(str::to_string),
        }
    }

    fn issue_wizard() -> LaunchWizardState {
        let mut state = LaunchWizardState::open_knowledge_launch_with_previous_profiles(
            context_with_linked_issue(
                branch("develop"),
                "work/issue-5561",
                LinkedIssueKind::Issue,
                5561,
            ),
            "develop".to_string(),
            sample_agent_options(),
            Vec::new(),
            Default::default(),
        );
        state.mark_runtime_context_unresolved();
        state.enable_issue_plan(Some("place".to_string()), candidates());
        state
    }

    fn hydration(docker: bool) -> LaunchWizardHydration {
        LaunchWizardHydration {
            selected_branch: None,
            normalized_branch_name: "work/issue-5561".to_string(),
            worktree_path: None,
            quick_start_root: PathBuf::from("/tmp/repo"),
            docker_context: docker.then(|| DockerWizardContext {
                services: vec!["app".to_string()],
                suggested_service: Some("app".to_string()),
            }),
            docker_service_status: if docker {
                gwt_docker::ComposeServiceStatus::Running
            } else {
                gwt_docker::ComposeServiceStatus::NotFound
            },
            agent_options: sample_agent_options(),
            quick_start_entries: Vec::new(),
            previous_profiles: None,
            open_branch_candidates: Vec::new(),
        }
    }

    fn configure(state: &mut LaunchWizardState) {
        state.apply(LaunchWizardAction::UseStartMethod {
            method: LaunchWizardStartMethodKind::ConfigureAndStart,
        });
    }

    /// Stage 1 → stage 2: the submit asks for the place to run, and the
    /// answer arrives without a worktree having been created.
    fn to_plan_stage(state: &mut LaunchWizardState, docker: bool) {
        configure(state);
        state.apply(LaunchWizardAction::Submit);
        assert!(matches!(
            state.completion.take(),
            Some(LaunchWizardCompletion::ResolveRuntime(_))
        ));
        state.apply_runtime_context(hydration(docker));
    }

    fn stage(state: &LaunchWizardState) -> Option<String> {
        state.view().issue_plan.and_then(|plan| plan.stage)
    }

    fn rail(state: &LaunchWizardState) -> Vec<(String, String, String)> {
        state
            .view()
            .progress_steps
            .into_iter()
            .map(|step| (step.key, step.label, step.state))
            .collect()
    }

    use crate::start_by_hand::{StartByHandAsk, StartByHandTarget};

    fn ask(target: StartByHandTarget) -> StartByHandAsk {
        StartByHandAsk {
            target,
            issue_number: None,
            request: String::new(),
            tool: None,
            branch: None,
            docker: false,
            from_queue: false,
        }
    }

    /// One submit reaches the place to run, and the next one launches.
    fn go(state: &mut LaunchWizardState, docker: bool) -> LaunchWizardLaunchRequest {
        assert_eq!(state.error, None);
        state.apply(LaunchWizardAction::Submit);
        assert!(matches!(
            state.completion.take(),
            Some(LaunchWizardCompletion::ResolveRuntime(_))
        ));
        state.apply_runtime_context(hydration(docker));
        assert_eq!(state.error, None);
        state.apply(LaunchWizardAction::Submit);
        match state.completion.take() {
            Some(LaunchWizardCompletion::Launch(request)) => *request,
            other => panic!("one press launches, not {other:?}: {:?}", state.error),
        }
    }

    #[test]
    fn one_sheet_starts_a_task_without_asking_again() {
        let mut state = issue_wizard();
        state.start_in_one_go(
            &StartByHandAsk {
                tool: Some("claude".to_string()),
                docker: true,
                ..ask(StartByHandTarget::Task)
            },
            None,
        );
        assert!(state.view().one_go);
        let LaunchWizardLaunchRequest::Agent(config) = go(&mut state, true) else {
            panic!("a task starts an agent");
        };
        assert_eq!(config.agent_id, gwt_agent::AgentId::ClaudeCode);
        assert_eq!(config.linked_issue_number, Some(5561));
        assert!(config.place_once, "the place holds for this start alone");
        assert_eq!(
            config.runtime_target,
            gwt_agent::LaunchRuntimeTarget::Docker
        );
        assert_eq!(config.docker_service.as_deref(), Some("app"));
        assert_eq!(state.issue_plan_place(), Some("place"));
    }

    #[test]
    fn one_sheet_says_when_the_chosen_tool_or_place_is_not_there() {
        let mut state = issue_wizard();
        state.start_in_one_go(
            &StartByHandAsk {
                tool: Some("grok".to_string()),
                ..ask(StartByHandTarget::Task)
            },
            None,
        );
        assert!(state.error.is_some());

        let mut state = issue_wizard();
        state.start_in_one_go(
            &StartByHandAsk {
                docker: true,
                ..ask(StartByHandTarget::Task)
            },
            None,
        );
        state.apply(LaunchWizardAction::Submit);
        state.completion.take();
        state.apply_runtime_context(hydration(false));
        assert_eq!(
            state.error.as_deref(),
            Some("This branch does not say how to run in Docker.")
        );
    }

    fn start_work_wizard() -> LaunchWizardState {
        let mut state = LaunchWizardState::open_start_work_with_previous_profiles(
            context(branch("develop"), "work/20261226-1200"),
            "develop".to_string(),
            sample_agent_options(),
            Vec::new(),
            Default::default(),
        );
        state.mark_runtime_context_unresolved();
        state
    }

    #[test]
    fn one_sheet_starts_one_off_work_with_its_words() {
        let mut state = start_work_wizard();
        state.start_in_one_go(
            &StartByHandAsk {
                request: " Look at the updates \n\nand the logs".to_string(),
                branch: Some("feature/kept".to_string()),
                ..ask(StartByHandTarget::OneOff)
            },
            candidates().into_iter().nth(1),
        );
        assert_eq!(state.branch_name, "feature/kept");
        assert_eq!(state.initial_prompt, "Look at the updates \n\nand the logs");
        let LaunchWizardLaunchRequest::Agent(config) = go(&mut state, false) else {
            panic!("one-off work starts an agent");
        };
        assert_eq!(config.agent_id, gwt_agent::AgentId::ClaudeCode);
        assert_eq!(config.linked_issue_number, None);
        assert_eq!(config.purpose.as_deref(), Some("Look at the updates"));
        assert_eq!(config.runtime_target, gwt_agent::LaunchRuntimeTarget::Host);
    }

    #[test]
    fn one_sheet_opens_a_terminal_without_an_agent() {
        let mut state = start_work_wizard();
        state.start_in_one_go(&ask(StartByHandTarget::Terminal), None);
        assert!(matches!(
            go(&mut state, false),
            LaunchWizardLaunchRequest::Shell(_)
        ));
    }

    #[test]
    fn an_issue_launch_completes_through_the_three_stages() {
        let mut state = issue_wizard();
        // The start-method screen stays in front of the three stages.
        let view = state.view();
        assert!(view.show_start_methods);
        assert_eq!(stage(&state), None);
        assert_eq!(
            rail(&state),
            vec![
                ("tool".into(), "Issue & tool".into(), "pending".into()),
                ("plan".into(), "Launch plan".into(), "pending".into()),
                ("confirm".into(), "Confirm".into(), "pending".into()),
            ]
        );

        configure(&mut state);
        assert_eq!(stage(&state).as_deref(), Some("tool"));
        let view = state.view();
        assert_eq!(view.primary_action_label, "Continue to launch plan");
        assert!(view.primary_action_enabled);
        // The settings form is replaced, not shown next to the stage.
        assert!(!view.show_agent_settings);
        assert!(!view.show_reasoning);
        assert_eq!(rail(&state)[0].2, "active");

        state.apply(LaunchWizardAction::Submit);
        assert!(matches!(
            state.completion.take(),
            Some(LaunchWizardCompletion::ResolveRuntime(_))
        ));
        state.apply_runtime_context(hydration(false));
        assert_eq!(stage(&state).as_deref(), Some("plan"));
        let view = state.view();
        assert_eq!(view.primary_action_label, "Continue to confirm");
        assert_eq!(
            rail(&state)
                .into_iter()
                .map(|step| step.2)
                .collect::<Vec<_>>(),
            vec!["done", "active", "pending"]
        );
        let plan = view.issue_plan.expect("issue plan");
        assert_eq!(plan.issue_number, 5561);
        assert_eq!(plan.branch, "work/issue-5561");
        assert_eq!(plan.branch_detail, "Created from develop");

        state.apply(LaunchWizardAction::Submit);
        assert!(state.completion.is_none(), "the plan stage does not launch");
        assert_eq!(stage(&state).as_deref(), Some("confirm"));
        let view = state.view();
        assert!(view.show_confirm);
        assert_eq!(view.primary_action_label, "Start");
        assert_eq!(
            rail(&state)
                .into_iter()
                .map(|step| step.2)
                .collect::<Vec<_>>(),
            vec!["done", "done", "active"]
        );
        let labels: Vec<_> = view
            .launch_summary
            .iter()
            .map(|item| item.label.as_str())
            .collect();
        assert_eq!(labels[..2], ["Issue", "Branch"]);
        assert_eq!(view.launch_summary[0].value, "#5561");
        assert!(view
            .launch_summary
            .iter()
            .any(|item| item.label == "Agent" && item.value == "Codex"));

        state.apply(LaunchWizardAction::Submit);
        let Some(LaunchWizardCompletion::Launch(request)) = state.completion.take() else {
            panic!("the confirm stage launches");
        };
        let LaunchWizardLaunchRequest::Agent(config) = *request else {
            panic!("an Issue plan launches an agent");
        };
        assert_eq!(config.agent_id, gwt_agent::AgentId::Codex);
        assert_eq!(config.linked_issue_number, Some(5561));
        assert_eq!(config.branch.as_deref(), Some("work/issue-5561"));
        assert_eq!(state.issue_plan_place(), Some("place"));
    }

    #[test]
    fn stage_one_offers_the_tools_and_lets_gwt_choose_at_first() {
        let mut state = issue_wizard();
        configure(&mut state);
        let plan = state.view().issue_plan.expect("issue plan");
        assert_eq!(
            plan.tools
                .iter()
                .map(|tool| (
                    tool.name.as_str(),
                    tool.selected,
                    tool.available,
                    tool.status.as_str()
                ))
                .collect::<Vec<_>>(),
            vec![
                ("Let gwt choose", true, true, "Now Codex · high"),
                ("Claude Code", false, true, ""),
                ("Codex", false, true, "high"),
                (
                    "Grok Build",
                    false,
                    false,
                    "Grok Build is at its usage limit."
                ),
            ]
        );
        // The Issue's work decides the model and its reasoning; the plan has
        // nothing that overrides them.
        assert_eq!(state.agent_id, "codex");
        assert_eq!(state.reasoning, "high");
        assert_eq!(state.codex_speed, gwt_agent::CodexSpeed::Ultrafast);

        state.apply(choose(Some("claude")));
        assert_eq!(state.agent_id, "claude");
        assert_eq!(state.codex_speed, gwt_agent::CodexSpeed::Off);
        assert_eq!(state.issue_plan_place(), Some("place"));

        state.apply(choose(Some("grok")));
        assert_eq!(state.agent_id, "claude");
        assert_eq!(
            state.error.as_deref(),
            Some("Grok Build is at its usage limit.")
        );

        state.apply(choose(None));
        assert_eq!(state.agent_id, "codex");
    }

    #[test]
    fn stage_one_cannot_continue_without_a_tool_that_can_start() {
        let mut state = issue_wizard();
        state.enable_issue_plan(None, candidates().into_iter().skip(3).collect());
        configure(&mut state);
        assert!(!state.view().primary_action_enabled);
        state.apply(LaunchWizardAction::Submit);
        assert!(state.completion.is_none());
        assert_eq!(
            state.error.as_deref(),
            Some("No tool can start this work now")
        );
    }

    #[test]
    fn the_place_to_run_is_chosen_in_the_plan_stage() {
        let mut state = issue_wizard();
        to_plan_stage(&mut state, true);
        let view = state.view();
        assert_eq!(stage(&state).as_deref(), Some("plan"));
        assert!(view.show_runtime_confirmation);
        assert!(view.show_runtime_target, "Docker is offered when detected");
        assert!(view.runtime_target_note.is_some());

        let mut host_only = issue_wizard();
        to_plan_stage(&mut host_only, false);
        assert!(!host_only.view().show_runtime_target);
    }

    #[test]
    fn the_stages_are_walked_back_and_forth_without_asking_again() {
        let mut state = issue_wizard();
        to_plan_stage(&mut state, false);
        state.apply(LaunchWizardAction::Back);
        assert_eq!(stage(&state).as_deref(), Some("tool"));
        // Changing the tool does not change where the session runs.
        state.apply(choose(Some("claude")));
        state.apply(LaunchWizardAction::Submit);
        assert!(state.completion.is_none());
        assert_eq!(stage(&state).as_deref(), Some("plan"));

        state.apply(LaunchWizardAction::Submit);
        assert_eq!(stage(&state).as_deref(), Some("confirm"));
        state.apply(LaunchWizardAction::GotoStep {
            phase: WizardPhase::Settings,
        });
        assert_eq!(stage(&state).as_deref(), Some("tool"));
        state.apply(LaunchWizardAction::Back);
        assert!(state.view().show_start_methods);
        assert_eq!(stage(&state), None);
    }

    #[test]
    fn a_branch_changed_in_the_plan_stage_asks_for_the_place_to_run_again() {
        let mut state = LaunchWizardState::open_with(
            context_with_linked_issue(
                branch("feature/current"),
                "feature/current",
                LinkedIssueKind::Issue,
                5561,
            ),
            sample_agent_options(),
            Vec::new(),
        );
        state.mark_runtime_context_unresolved();
        state.enable_issue_plan(Some("place".to_string()), candidates());
        configure(&mut state);
        assert!(!state.view().show_branch_controls);
        state.apply(LaunchWizardAction::Submit);
        state.completion = None;
        state.apply_runtime_context(LaunchWizardHydration {
            normalized_branch_name: "feature/current".to_string(),
            ..hydration(false)
        });
        assert!(state.view().show_branch_controls);

        state.apply(LaunchWizardAction::SetBranchMode { create_new: true });
        state.apply(LaunchWizardAction::SetBranchName {
            value: "feature/next".to_string(),
        });
        state.apply(LaunchWizardAction::Submit);
        assert!(matches!(
            state.completion.take(),
            Some(LaunchWizardCompletion::ResolveRuntime(_))
        ));
        state.apply_runtime_context(LaunchWizardHydration {
            normalized_branch_name: "feature/next".to_string(),
            ..hydration(false)
        });
        assert_eq!(stage(&state).as_deref(), Some("plan"));
        state.apply(LaunchWizardAction::Submit);
        assert_eq!(stage(&state).as_deref(), Some("confirm"));
    }

    #[test]
    fn the_other_start_methods_keep_working_from_the_start_method_screen() {
        let state = issue_wizard();
        let kinds: Vec<_> = state
            .view()
            .start_methods
            .into_iter()
            .map(|method| method.kind)
            .collect();
        for kind in [
            "configure_and_start",
            "start_with_last_settings",
            "continue_last_session",
            "focus_running_session",
            "open_shell",
        ] {
            assert!(kinds.contains(&kind.to_string()), "{kind} is offered");
        }

        // A shell goes through the settings form, as before.
        let mut shell = issue_wizard();
        shell.apply(LaunchWizardAction::UseStartMethod {
            method: LaunchWizardStartMethodKind::OpenShell,
        });
        let view = shell.view();
        assert_eq!(view.selected_launch_target, "shell");
        assert!(view.show_manual_setup);
        assert_eq!(view.issue_plan.and_then(|plan| plan.stage), None);
        assert_eq!(
            rail(&shell)
                .into_iter()
                .map(|step| step.0)
                .collect::<Vec<_>>(),
            vec!["path", "setup", "runtime", "start"]
        );
        shell.apply(LaunchWizardAction::Submit);
        let Some(LaunchWizardCompletion::ResolveRuntime(request)) = shell.completion.take() else {
            panic!("a shell asks for the place to run");
        };
        assert!(matches!(*request, LaunchWizardLaunchRequest::Shell(_)));
    }

    #[test]
    fn a_launch_without_an_issue_or_a_tool_keeps_the_settings_form() {
        let mut no_issue = LaunchWizardState::open_with(
            context(branch("feature/current"), "feature/current"),
            sample_agent_options(),
            Vec::new(),
        );
        no_issue.enable_issue_plan(None, candidates());
        let mut no_tools = issue_wizard();
        no_tools.enable_issue_plan(None, Vec::new());
        let mut start_work = LaunchWizardState::open_start_work_with_previous_profile(
            context(branch("develop"), "develop"),
            "develop".to_string(),
            sample_agent_options(),
            Vec::new(),
            None,
        );
        start_work.enable_issue_plan(None, candidates());

        for mut state in [no_issue, no_tools, start_work] {
            state.mark_runtime_context_unresolved();
            assert!(state
                .view()
                .start_methods
                .iter()
                .all(|method| method.kind != "open_shell"));
            configure(&mut state);
            let view = state.view();
            assert!(view.issue_plan.is_none());
            assert!(view.show_agent_settings);
            assert_eq!(view.progress_steps.len(), 4);
            assert_eq!(state.issue_plan_place(), None);
        }
    }
}
