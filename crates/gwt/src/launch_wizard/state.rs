use super::*;

impl LaunchWizardState {
    fn hydrate_live_window_ids(
        context: &LaunchWizardContext,
        quick_start_entries: &mut [QuickStartEntry],
    ) {
        for entry in quick_start_entries {
            entry.live_window_id = context
                .live_sessions
                .iter()
                .find(|session| session.session_id == entry.session_id)
                .map(|session| session.window_id.clone());
        }
    }

    fn new_with(
        context: LaunchWizardContext,
        agent_options: Vec<AgentOption>,
        mut quick_start_entries: Vec<QuickStartEntry>,
        previous_profiles: LaunchWizardPreviousProfiles,
        is_hydrating: bool,
    ) -> Self {
        Self::hydrate_live_window_ids(&context, &mut quick_start_entries);
        // SPEC-2014 FR-032..FR-035: 初期 runtime_target / docker_service / docker_lifecycle_intent は
        // open Wizard draft (= 開いた直後はまだ無い) → repo-local previous session → context default
        // の順で決定する。runtime/Docker の復元は agent map ではなく `repo_local` 経路に閉じ込め、
        // global agent preference path (apply_previous_agent_preferences) は触れない。
        let (runtime_target, docker_service, docker_lifecycle_intent) =
            resolve_initial_runtime_selection(&context, previous_profiles.repo_local());
        let has_quick_start = !quick_start_entries.is_empty() || !context.live_sessions.is_empty();
        let step = if has_quick_start {
            LaunchWizardStep::QuickStart
        } else {
            LaunchWizardStep::BranchAction
        };
        let launch_path = default_launch_path(&context, &quick_start_entries);

        let mut state = Self {
            context: context.clone(),
            wizard_mode: LaunchWizardMode::Branch,
            holder_decision: None,
            step,
            selected: 0,
            launch_path,
            selected_quick_start_index: (!quick_start_entries.is_empty()).then_some(0),
            selected_live_session_index: (!context.live_sessions.is_empty()).then_some(0),
            detected_agents: agent_options,
            quick_start_entries,
            previous_profiles,
            is_new_branch: false,
            base_branch_name: None,
            launch_target: LaunchTargetKind::Agent,
            agent_id: String::new(),
            agent_drafts: HashMap::new(),
            model: String::new(),
            reasoning: String::new(),
            reasoning_explicit: false,
            mode: "normal".to_string(),
            resume_session_id: None,
            runtime_target,
            windows_shell: default_windows_shell_kind(),
            docker_service,
            docker_lifecycle_intent,
            skip_permissions: false,
            codex_fast_mode: false,
            codex_speed: Default::default(),
            hermes_provider: String::new(),
            hermes_profile: String::new(),
            hermes_toolsets: String::new(),
            hermes_skills: String::new(),
            hermes_max_turns: String::new(),
            hermes_safe_mode: false,
            hermes_choices: Default::default(),
            accounts: Vec::new(),
            account_id: String::new(),
            needs_configuration: std::collections::BTreeSet::new(),
            agent_update: None,
            branch_name: String::new(),
            initial_prompt: String::new(),
            start_note: String::new(),
            completion: None,
            error: None,
            model_fallback_notice: None,
            is_hydrating,
            runtime_context_resolved: true,
            runtime_resolution_pending: false,
            runtime_resolution_message: None,
            launch_materialization_pending: false,
            answered_actions: 0,
            launch_materialization_message: None,
            hydration_error: None,
            linked_issue_number: context.linked_issue_number,
            start_method_selected: false,
            permission_launch_source: gwt_agent::PermissionLaunchSource::StartWork,
            preserve_profile_launch_preferences: false,
            manual_setup_initialized: false,
            runtime_confirmed: false,
            settings_revisited: false,
            resolved_branch_name: None,
            open_branch_candidates: Vec::new(),
            issue_tools: Vec::new(),
            issue_tool: None,
            issue_place: None,
            one_go: None,
            from_queue: false,
        };
        state.branch_name = state.context.normalized_branch_name.clone();
        state.sync_selected_agent_options();
        state.apply_preferred_agent_profile();
        state.sync_docker_lifecycle_default();
        state.selected = step_default_selection(state.step, &state);
        state
    }

    pub fn open_with(
        context: LaunchWizardContext,
        agent_options: Vec<AgentOption>,
        quick_start_entries: Vec<QuickStartEntry>,
    ) -> Self {
        Self::new_with(
            context,
            agent_options,
            quick_start_entries,
            LaunchWizardPreviousProfiles::default(),
            false,
        )
    }

    pub fn open_with_previous_profiles(
        context: LaunchWizardContext,
        agent_options: Vec<AgentOption>,
        quick_start_entries: Vec<QuickStartEntry>,
        previous_profiles: LaunchWizardPreviousProfiles,
    ) -> Self {
        Self::new_with(
            context,
            agent_options,
            quick_start_entries,
            previous_profiles,
            false,
        )
    }

    pub fn open_with_previous_profile(
        context: LaunchWizardContext,
        agent_options: Vec<AgentOption>,
        quick_start_entries: Vec<QuickStartEntry>,
        previous_profile: Option<LaunchWizardPreviousProfile>,
    ) -> Self {
        Self::open_with_previous_profiles(
            context,
            agent_options,
            quick_start_entries,
            LaunchWizardPreviousProfiles::from_profile(previous_profile),
        )
    }

    pub fn open_start_work_with_previous_profiles(
        context: LaunchWizardContext,
        base_branch_name: String,
        agent_options: Vec<AgentOption>,
        quick_start_entries: Vec<QuickStartEntry>,
        previous_profiles: LaunchWizardPreviousProfiles,
    ) -> Self {
        let mut state = Self::new_with(
            context,
            agent_options,
            quick_start_entries,
            previous_profiles,
            false,
        );
        state.wizard_mode = LaunchWizardMode::StartWork;
        state.step = LaunchWizardStep::LaunchTarget;
        state.launch_path = LaunchWizardLaunchPath::ManualSetup;
        state.selected = step_default_selection(state.step, &state);
        state.is_new_branch = true;
        state.base_branch_name = Some(base_branch_name);
        state.branch_name = state.context.normalized_branch_name.clone();
        state
    }

    pub fn open_start_work_with_previous_profile(
        context: LaunchWizardContext,
        base_branch_name: String,
        agent_options: Vec<AgentOption>,
        quick_start_entries: Vec<QuickStartEntry>,
        previous_profile: Option<LaunchWizardPreviousProfile>,
    ) -> Self {
        Self::open_start_work_with_previous_profiles(
            context,
            base_branch_name,
            agent_options,
            quick_start_entries,
            LaunchWizardPreviousProfiles::from_profile(previous_profile),
        )
    }

    pub fn open_knowledge_launch_with_previous_profiles(
        context: LaunchWizardContext,
        base_branch_name: String,
        agent_options: Vec<AgentOption>,
        quick_start_entries: Vec<QuickStartEntry>,
        previous_profiles: LaunchWizardPreviousProfiles,
    ) -> Self {
        let mut state = Self::new_with(
            context,
            agent_options,
            quick_start_entries,
            previous_profiles,
            false,
        );
        state.wizard_mode = LaunchWizardMode::Knowledge;
        state.step = LaunchWizardStep::LaunchTarget;
        state.launch_path = LaunchWizardLaunchPath::ManualSetup;
        state.selected = step_default_selection(state.step, &state);
        state.is_new_branch = true;
        state.base_branch_name = Some(base_branch_name);
        state.branch_name = state.context.normalized_branch_name.clone();
        state
    }

    /// SPEC-3214 FR-010: open the wizard as a standalone existing-branch
    /// picker. No work/* branch is reserved; `SelectExistingBranch` flips the
    /// state into the normal continue-on-branch launch (US-83 mechanics).
    pub fn open_existing_branch_with_previous_profiles(
        context: LaunchWizardContext,
        agent_options: Vec<AgentOption>,
        quick_start_entries: Vec<QuickStartEntry>,
        previous_profiles: LaunchWizardPreviousProfiles,
    ) -> Self {
        let mut state = Self::new_with(
            context,
            agent_options,
            quick_start_entries,
            previous_profiles,
            false,
        );
        state.wizard_mode = LaunchWizardMode::ExistingBranch;
        state.step = LaunchWizardStep::LaunchTarget;
        state.launch_path = LaunchWizardLaunchPath::ManualSetup;
        state.selected = step_default_selection(state.step, &state);
        state.is_new_branch = false;
        state.base_branch_name = None;
        state.branch_name = String::new();
        state.context.normalized_branch_name = String::new();
        state
    }

    pub fn open_loading(context: LaunchWizardContext, agent_options: Vec<AgentOption>) -> Self {
        Self::new_with(
            context,
            agent_options,
            Vec::new(),
            LaunchWizardPreviousProfiles::default(),
            true,
        )
    }

    pub fn open(context: LaunchWizardContext, sessions_dir: &Path) -> Self {
        let agent_options = load_agent_options();
        let quick_start_entries = load_quick_start_entries(
            &context.quick_start_root,
            sessions_dir,
            &context.normalized_branch_name,
        );
        let previous_profiles = load_previous_launch_profiles(sessions_dir);
        Self::open_with_previous_profiles(
            context,
            agent_options,
            quick_start_entries,
            previous_profiles,
        )
    }

    pub fn apply_hydration(&mut self, hydration: LaunchWizardHydration) {
        let was_hydrating = self.is_hydrating;
        let preserve_runtime_selection = (!was_hydrating && self.runtime_context_resolved)
            || (self.runtime_resolution_pending
                && self.launch_path == LaunchWizardLaunchPath::QuickStart
                && self.selected_quick_start_index.is_some());
        let LaunchWizardHydration {
            selected_branch,
            normalized_branch_name,
            worktree_path,
            quick_start_root,
            docker_context,
            docker_service_status,
            agent_options,
            mut quick_start_entries,
            previous_profiles,
            open_branch_candidates,
        } = hydration;
        // FR-444: preserve picker candidates from the initial hydration across
        // runtime re-resolution (which carries an empty list).
        if !open_branch_candidates.is_empty() {
            self.open_branch_candidates = open_branch_candidates;
        }
        if let Some(selected_branch) = selected_branch {
            self.context.selected_branch = selected_branch;
        }
        self.context.normalized_branch_name = normalized_branch_name;
        self.context.worktree_path = worktree_path;
        self.context.quick_start_root = quick_start_root;
        self.context.docker_context = docker_context;
        self.context.docker_service_status = docker_service_status;
        self.detected_agents = agent_options;
        Self::hydrate_live_window_ids(&self.context, &mut quick_start_entries);
        self.quick_start_entries = quick_start_entries;
        self.is_hydrating = false;
        self.runtime_context_resolved = true;
        self.runtime_resolution_pending = false;
        self.runtime_resolution_message = None;
        self.launch_materialization_pending = false;
        self.launch_materialization_message = None;
        self.hydration_error = None;
        if was_hydrating {
            self.reset_default_launch_path();
        }
        self.branch_name = if self.is_new_branch {
            self.branch_name.clone()
        } else {
            self.context.normalized_branch_name.clone()
        };
        // SPEC-2014 FR-032..FR-035: hydration 経路でも初期化と同じ runtime resolver を使い、
        // open_loading -> hydration の間に repo-local Host/Docker 選好が失われないようにする。
        let refreshed_previous_profiles = previous_profiles.is_some();
        if let Some(previous_profiles) = previous_profiles {
            self.previous_profiles = previous_profiles;
        }
        if !preserve_runtime_selection {
            let (resolved_target, resolved_service, resolved_lifecycle) =
                resolve_initial_runtime_selection(
                    &self.context,
                    self.previous_profiles.repo_local(),
                );
            self.runtime_target = resolved_target;
            self.docker_service = resolved_service;
            self.docker_lifecycle_intent = resolved_lifecycle;
        }
        self.sync_selected_agent_options();
        // SPEC-2014 FR-054 / FR-056 (2026-05-15 Wizard Hydration Preserves User-Selected Agent):
        // hydration では preferred_agent_id で agent identity を上書きせず、
        // 現在選択 agent の per-agent draft / previous profile だけ refresh する。
        // preferred agent identity の適用は constructor (apply_preferred_agent_profile)
        // と set_agent_id 経由の明示的 agent 切替に限定する。
        if refreshed_previous_profiles && self.launch_path != LaunchWizardLaunchPath::QuickStart {
            self.save_current_agent_draft();
            self.restore_agent_draft_or_defaults();
            if self.manual_setup_initialized && !self.issue_plan_active() {
                self.start_on_work_model();
            }
        }
        self.sync_docker_lifecycle_default();
        self.selected = self
            .selected
            .min(self.current_options().len().saturating_sub(1));
    }

    pub fn mark_runtime_context_unresolved(&mut self) {
        self.runtime_context_resolved = false;
        self.runtime_resolution_pending = false;
        self.runtime_resolution_message = None;
        self.launch_materialization_pending = false;
        self.launch_materialization_message = None;
        self.runtime_confirmed = false;
        self.settings_revisited = false;
        self.resolved_branch_name = None;
        self.context.worktree_path = None;
        self.context.docker_context = None;
        self.context.docker_service_status = gwt_docker::ComposeServiceStatus::NotFound;
        self.runtime_target = gwt_agent::LaunchRuntimeTarget::Host;
        self.docker_service = None;
        self.docker_lifecycle_intent =
            default_docker_lifecycle_intent(self.context.docker_service_status);
        self.sync_docker_lifecycle_default();
    }

    pub fn mark_runtime_resolution_pending(&mut self, message: impl Into<String>) {
        self.runtime_context_resolved = false;
        self.runtime_resolution_pending = true;
        self.runtime_resolution_message = Some(message.into());
        self.launch_materialization_pending = false;
        self.launch_materialization_message = None;
        self.runtime_confirmed = false;
        self.settings_revisited = false;
        self.error = None;
    }

    pub fn mark_launch_materialization_pending(&mut self, message: impl Into<String>) {
        self.launch_materialization_pending = true;
        self.launch_materialization_message = Some(message.into());
        self.error = None;
    }

    pub fn clear_launch_materialization_pending(&mut self) {
        self.launch_materialization_pending = false;
        self.launch_materialization_message = None;
    }

    pub fn apply_runtime_context(&mut self, hydration: LaunchWizardHydration) {
        self.apply_hydration(hydration);
        if self.context.worktree_path.is_some() {
            self.is_new_branch = false;
            self.base_branch_name = None;
        }
        self.runtime_context_resolved = true;
        self.runtime_resolution_pending = false;
        self.runtime_resolution_message = None;
        self.launch_materialization_pending = false;
        self.launch_materialization_message = None;
        // SPEC-2014 FR-127/FR-128: 解決完了直後は Runtime ステップ（Confirm 未確認）。
        self.runtime_confirmed = false;
        self.settings_revisited = false;
        self.resolved_branch_name = Some(self.branch_name.clone());
        self.place_one_go();
    }

    pub fn set_hydration_error(&mut self, error: String) {
        self.is_hydrating = false;
        self.runtime_resolution_pending = false;
        self.runtime_resolution_message = None;
        self.launch_materialization_pending = false;
        self.launch_materialization_message = None;
        self.hydration_error = Some(error);
    }

    pub fn apply(&mut self, action: LaunchWizardAction) {
        self.error = None;
        if self.launch_materialization_pending {
            return;
        }
        if self.runtime_resolution_pending || self.agent_update_pending() {
            match action {
                LaunchWizardAction::Cancel => {
                    self.completion = Some(LaunchWizardCompletion::Cancelled);
                }
                _ => return,
            }
            return;
        }

        match action {
            LaunchWizardAction::Cancel => {
                self.completion = Some(LaunchWizardCompletion::Cancelled);
            }
            LaunchWizardAction::Submit => {
                if self.holder_decision.is_some() {
                    self.error =
                        Some("Resolve the current holder before launching a successor".to_string());
                } else {
                    self.submit_panel();
                }
            }
            LaunchWizardAction::GotoStep { phase } => {
                self.goto_phase(phase);
            }
            LaunchWizardAction::ApplyQuickStart { index, mode } => {
                self.apply_quick_start_action(index, mode);
            }
            LaunchWizardAction::UseStartMethod { method } => {
                self.use_start_method(method);
            }
            LaunchWizardAction::SetLaunchPath { path } => {
                self.set_launch_path_selection(path);
            }
            LaunchWizardAction::SelectQuickStart { index } => {
                self.select_quick_start(index);
            }
            LaunchWizardAction::SelectLiveSession { index } => {
                self.select_live_session(index);
            }
            LaunchWizardAction::FocusExistingSession { index } => {
                self.focus_existing_session(index);
            }
            LaunchWizardAction::StopAndStartSuccessor { .. }
            | LaunchWizardAction::MoveExistingPane { .. } => {
                self.error = Some("Holder decision requires runtime handling".to_string());
            }
            LaunchWizardAction::SetBranchMode { create_new } => {
                self.set_branch_mode(create_new);
            }
            LaunchWizardAction::SetBranchType { prefix } => {
                self.set_branch_type(&prefix);
            }
            LaunchWizardAction::SetBranchName { value } => {
                self.branch_name = value;
            }
            LaunchWizardAction::SelectExistingBranch { branch_name } => {
                self.select_existing_branch(&branch_name);
            }
            LaunchWizardAction::SetInitialPrompt { value } => {
                self.initial_prompt = value;
            }
            LaunchWizardAction::SetLaunchTarget { target } => {
                self.set_launch_target(target);
            }
            // Only the form with the saved agent settings has members, and it
            // takes this action itself.
            LaunchWizardAction::SetAgentMember { .. } => {}
            LaunchWizardAction::SetIssueTool { tool } => {
                self.select_issue_tool(tool.as_deref());
            }
            LaunchWizardAction::SetAgent { agent_id } => {
                self.set_agent_id(&agent_id);
                self.start_on_work_model();
            }
            LaunchWizardAction::SetAccount { account_id } => {
                self.account_id = account_id;
            }
            LaunchWizardAction::SetModel { model } => {
                self.set_model(&model);
            }
            LaunchWizardAction::SetReasoning { reasoning } => {
                self.set_reasoning(&reasoning);
            }
            LaunchWizardAction::SetRuntimeTarget { target } => {
                self.set_runtime_target(target);
            }
            LaunchWizardAction::SetWindowsShell { shell } => {
                self.windows_shell = shell;
            }
            LaunchWizardAction::SetDockerService { service } => {
                self.set_docker_service(&service);
            }
            LaunchWizardAction::SetDockerLifecycle { intent } => {
                self.set_docker_lifecycle(intent);
            }
            LaunchWizardAction::SetExecutionMode { mode } => {
                self.set_execution_mode(&mode);
            }
            LaunchWizardAction::SetSkipPermissions { enabled } => {
                self.skip_permissions = enabled;
            }
            LaunchWizardAction::SetLinkedIssue { issue_number } => {
                self.linked_issue_number = Some(issue_number);
            }
            LaunchWizardAction::ClearLinkedIssue => {
                self.linked_issue_number = None;
            }
            LaunchWizardAction::SetCodexSpeed { speed } => {
                if self.agent_is_codex() {
                    self.codex_speed = speed;
                }
            }
            LaunchWizardAction::SetFastMode { enabled } => {
                self.codex_fast_mode = enabled && self.current_agent_supports_fast_mode();
            }
            LaunchWizardAction::SetCodexFastMode { enabled } => {
                self.codex_fast_mode = enabled && self.agent_is_codex();
            }
            LaunchWizardAction::SetHermesOption { field, value } => {
                self.set_hermes_option(&field, value);
            }
            LaunchWizardAction::SetHermesSafeMode { enabled } => {
                self.hermes_safe_mode = enabled;
            }
            LaunchWizardAction::RunAgentSetup => {
                self.run_agent_setup();
            }
            LaunchWizardAction::Back => {
                if self.show_confirm() {
                    // SPEC-2014 FR-124: Confirm から Runtime ステップへ戻す。
                    self.runtime_confirmed = false;
                    return;
                }
                if self.show_runtime_confirmation() {
                    // SPEC-2014 FR-124/FR-125/FR-128: Runtime から Settings フォームへ
                    // 戻す。runtime 解決結果・選択を破棄せず（resolved 保持）Settings を
                    // 再表示する。branch 不変なら次の前進で再解決しない（SC-082）。
                    self.settings_revisited = true;
                    return;
                }
                if self.show_back_button() {
                    self.start_method_selected = false;
                    self.launch_path = LaunchWizardLaunchPath::ManualSetup;
                    self.step = LaunchWizardStep::LaunchTarget;
                    self.selected = step_default_selection(self.step, self);
                    self.completion = None;
                } else if let Some(prev) = prev_step(self.step, self) {
                    self.step = prev;
                    self.selected = step_default_selection(prev, self);
                } else {
                    self.completion = Some(LaunchWizardCompletion::Cancelled);
                }
            }
            LaunchWizardAction::SubmitText { value } => {
                if self.step != LaunchWizardStep::BranchNameInput {
                    return;
                }
                let trimmed = value.trim();
                if trimmed.is_empty() {
                    self.error = Some("Branch name is required".to_string());
                    return;
                }
                self.branch_name = trimmed.to_string();
                self.advance_after_current_step();
            }
            LaunchWizardAction::Select { index } => {
                let max_index = self.current_options().len().saturating_sub(1);
                self.selected = index.min(max_index);
                self.apply_selection();
                if self.completion.is_none() && self.error.is_none() {
                    self.advance_after_current_step();
                }
            }
            // Issue #4911: the Agent Settings set list belongs to the app
            // runtime; a wizard that is not Issues settings form
            // has no sets to edit.
            LaunchWizardAction::AddAgentSettingsSet
            | LaunchWizardAction::RemoveAgentSettingsSet { .. }
            | LaunchWizardAction::MoveAgentSettingsSet { .. }
            | LaunchWizardAction::SelectAgentSettingsSet { .. } => {}
        }
    }

    pub(super) fn advance_after_current_step(&mut self) {
        if self.completion.is_some() {
            return;
        }

        if let Some(next) = next_step(self.step, self) {
            self.step = next;
            self.selected = step_default_selection(next, self);
            return;
        }

        self.finish_launch_request();
    }

    pub(super) fn apply_selection(&mut self) {
        match self.step {
            LaunchWizardStep::QuickStart => match self.selected_quick_start_action() {
                QuickStartAction::ReuseEntry { .. } | QuickStartAction::StartNewEntry { .. } => {
                    self.apply_quick_start_selection();
                    self.sync_docker_lifecycle_default();
                }
                QuickStartAction::FocusExistingSession | QuickStartAction::ChooseDifferent => {}
            },
            LaunchWizardStep::FocusExistingSession => {
                let Some((index, _)) = self.running_live_sessions().nth(self.selected) else {
                    self.error = Some("No running session is available".to_string());
                    return;
                };
                self.focus_existing_session(index);
            }
            LaunchWizardStep::BranchAction => {
                if self.selected == 0 {
                    self.is_new_branch = false;
                    self.base_branch_name = None;
                    self.branch_name = self.context.normalized_branch_name.clone();
                } else {
                    self.is_new_branch = true;
                    self.base_branch_name = Some(self.context.normalized_branch_name.clone());
                    self.branch_name.clear();
                }
            }
            LaunchWizardStep::BranchTypeSelect => {
                if let Some(prefix) = BRANCH_TYPE_PREFIXES.get(self.selected) {
                    self.seed_branch_name_for_prefix(prefix);
                }
            }
            LaunchWizardStep::LaunchTarget => {
                self.set_launch_target(if self.selected == 0 {
                    LaunchTargetKind::Agent
                } else {
                    LaunchTargetKind::Shell
                });
            }
            LaunchWizardStep::AgentSelect => {
                if let Some(agent_id) = self
                    .detected_agents
                    .get(self.selected)
                    .map(|agent| agent.id.clone())
                {
                    self.set_agent_id(&agent_id);
                }
            }
            LaunchWizardStep::ModelSelect => {
                if let Some(model) =
                    current_model_options(self.effective_agent_id()).get(self.selected)
                {
                    self.model = model.to_string();
                }
                self.sync_reasoning_state();
            }
            LaunchWizardStep::ReasoningLevel => {
                if let Some(option) = self.current_reasoning_options().get(self.selected) {
                    self.reasoning = option.stored_value.to_string();
                    self.reasoning_explicit = true;
                }
            }
            LaunchWizardStep::RuntimeTarget => {
                self.set_runtime_target(if self.selected == 0 {
                    gwt_agent::LaunchRuntimeTarget::Host
                } else {
                    gwt_agent::LaunchRuntimeTarget::Docker
                });
            }
            LaunchWizardStep::WindowsShell => {
                if let Some(option) = WINDOWS_SHELL_OPTIONS.get(self.selected) {
                    self.windows_shell = *option;
                }
            }
            LaunchWizardStep::DockerServiceSelect => {
                if let Some(service) = self.docker_service_options().get(self.selected) {
                    self.docker_service = Some(service.clone());
                }
                self.sync_docker_lifecycle_default();
            }
            LaunchWizardStep::DockerLifecycle => {
                if let Some(option) = self.docker_lifecycle_options().get(self.selected) {
                    self.docker_lifecycle_intent = option.intent;
                }
            }
            LaunchWizardStep::ExecutionMode => {
                let options = self.execution_mode_step_options();
                if let Some(option) = options.get(self.selected) {
                    self.mode = option.value.to_string();
                }
            }
            LaunchWizardStep::BranchNameInput => {}
        }
    }

    pub(super) fn submit_panel(&mut self) {
        match self.launch_path {
            LaunchWizardLaunchPath::QuickStart => {
                self.submit_quick_start_path();
                return;
            }
            LaunchWizardLaunchPath::FocusSession => {
                match self.selected_live_session_index {
                    Some(index) => self.focus_existing_session(index),
                    None => self.error = Some("No running session is available".to_string()),
                }
                return;
            }
            LaunchWizardLaunchPath::ManualSetup => {}
        }

        if self.issue_plan_blocks_submit() {
            self.error = Some("No tool can start this work now".to_string());
            return;
        }

        if self.is_new_branch {
            let trimmed = self.branch_name.trim();
            if trimmed.is_empty() {
                self.error = Some("Branch name is required".to_string());
                return;
            }
            self.branch_name = trimmed.to_string();
        }

        // SPEC-2014 FR-128: Settings を再訪（解決済みのまま）してから Submit した場合、
        // branch が変わっていれば再解決し、不変ならそのまま Runtime ステップへ戻る。
        if self.manual_setup_initialized && self.settings_revisited {
            self.advance_settings_to_runtime();
            return;
        }

        // SPEC-2014 FR-127: ConfigureAndStart の Setup で Runtime ステップ（解決済み・
        // 未確認）から Submit すると Confirm ステップへ進む。実 Launch は Confirm での
        // み発生する。即起動系（manual_setup_initialized=false）は経由しない（FR-129）。
        if self.manual_setup_initialized && self.runtime_context_resolved && !self.runtime_confirmed
        {
            // Issue #7771: the plan stage holds the branch, so a changed
            // branch asks again where the session can run before Confirm.
            if self.issue_plan_active() && self.branch_changed_since_resolution() {
                self.runtime_context_resolved = false;
                self.finish_launch_request();
                return;
            }
            self.runtime_confirmed = true;
            return;
        }

        if self.manual_setup_initialized {
            self.mode = "normal".to_string();
            self.resume_session_id = None;
        }
        self.finish_launch_request();
    }

    /// SPEC-2014 FR-128: Settings 再訪状態から Runtime ステップへ進む。branch が
    /// 解決時から変わっていれば無副作用の再解決をトリガし、不変なら resolved を保った
    /// まま Runtime を再表示する（SC-082）。
    fn advance_settings_to_runtime(&mut self) {
        self.settings_revisited = false;
        if self.branch_changed_since_resolution() {
            self.runtime_context_resolved = false;
            self.finish_launch_request();
        }
    }

    fn branch_changed_since_resolution(&self) -> bool {
        self.resolved_branch_name.as_deref() != Some(self.branch_name.as_str())
    }

    /// SPEC-2014 FR-128: progress rail クリックで指定フェーズへ移動する。
    /// 未到達・未解決のフェーズへのジャンプは無視する。
    fn goto_phase(&mut self, target: WizardPhase) {
        if self.is_hydrating || self.runtime_resolution_pending {
            return;
        }
        match target {
            WizardPhase::Path => {
                self.start_method_selected = false;
                // What was resolved is kept, as when Back leads here, and must
                // not bring its own step back over the first choice.
                self.settings_revisited = self.runtime_context_resolved;
                self.runtime_confirmed = false;
                self.completion = None;
            }
            WizardPhase::Settings => {
                if !self.manual_setup_initialized {
                    return;
                }
                self.settings_revisited = true;
                self.runtime_confirmed = false;
            }
            WizardPhase::Runtime => {
                if !self.manual_setup_initialized || !self.runtime_context_resolved {
                    return;
                }
                if self.settings_revisited {
                    self.advance_settings_to_runtime();
                } else {
                    self.runtime_confirmed = false;
                }
            }
            WizardPhase::Confirm => {
                if !self.manual_setup_initialized || !self.runtime_context_resolved {
                    return;
                }
                if self.settings_revisited && self.branch_changed_since_resolution() {
                    return;
                }
                self.settings_revisited = false;
                self.runtime_confirmed = true;
            }
        }
    }

    pub(super) fn current_phase(&self) -> WizardPhase {
        if self.show_confirm() {
            WizardPhase::Confirm
        } else if self.show_runtime_confirmation() {
            WizardPhase::Runtime
        } else if self.show_manual_setup() {
            WizardPhase::Settings
        } else {
            WizardPhase::Path
        }
    }

    fn finish_launch_request(&mut self) {
        // Final normalization guard (SPEC-1921 US-20 / SC-029): no launch
        // request may carry a model/effort pair the model does not support.
        self.sync_reasoning_state();
        match self.build_launch_request() {
            Ok(config) => {
                self.completion = Some(if self.runtime_context_resolved {
                    LaunchWizardCompletion::Launch(Box::new(config))
                } else {
                    LaunchWizardCompletion::ResolveRuntime(Box::new(config))
                });
            }
            Err(error) => {
                self.error = Some(error);
            }
        }
    }

    fn submit_quick_start_path(&mut self) {
        let Some(index) = self.selected_quick_start_index else {
            self.error = Some("Quick start entry is unavailable".to_string());
            return;
        };
        let mode = self
            .quick_start_entries
            .get(index)
            .map(|entry| {
                if entry.can_reuse() {
                    QuickStartLaunchMode::Resume
                } else {
                    QuickStartLaunchMode::StartNew
                }
            })
            .unwrap_or(QuickStartLaunchMode::StartNew);
        if self.prepare_quick_start_launch(index, mode, self.runtime_context_resolved) {
            self.finish_launch_request();
        }
    }

    fn use_start_method(&mut self, method: LaunchWizardStartMethodKind) {
        // Issue #7771: only "Configure and start" walks the three stages. A
        // launch that reuses saved settings or a session is not one of them,
        // even after the stages were visited and left.
        if self.issue_plan_enabled()
            && !matches!(
                method,
                LaunchWizardStartMethodKind::ConfigureAndStart
                    | LaunchWizardStartMethodKind::OpenShell
            )
        {
            self.manual_setup_initialized = false;
        }
        let refusal = match method {
            LaunchWizardStartMethodKind::StartWithLastSettings => self.last_settings_refusal(),
            LaunchWizardStartMethodKind::ContinueLastSession
            | LaunchWizardStartMethodKind::OpenSessionPicker => self.last_session_refusal(),
            _ => None,
        };
        if refusal.is_some() {
            self.error = refusal;
            return;
        }
        match method {
            LaunchWizardStartMethodKind::ConfigureAndStart => {
                if !self.manual_setup_initialized {
                    self.apply_latest_start_settings();
                    self.manual_setup_initialized = true;
                    self.start_on_work_model();
                }
                self.launch_path = LaunchWizardLaunchPath::ManualSetup;
                self.start_method_selected = true;
                self.runtime_confirmed = false;
                self.settings_revisited = false;
                self.step = LaunchWizardStep::LaunchTarget;
                self.selected = step_default_selection(self.step, self);
                self.completion = None;
                if self.issue_plan_enabled() {
                    // Sets the target and the tool that is chosen.
                    self.set_launch_target(LaunchTargetKind::Agent);
                }
            }
            LaunchWizardStartMethodKind::OpenShell => {
                if !self.issue_plan_enabled() {
                    self.error = Some("Choose Configure and start to open a shell".to_string());
                    return;
                }
                self.manual_setup_initialized = true;
                self.start_method_selected = true;
                self.runtime_confirmed = false;
                self.settings_revisited = false;
                self.set_launch_target(LaunchTargetKind::Shell);
                self.step = LaunchWizardStep::LaunchTarget;
                self.selected = step_default_selection(self.step, self);
                self.completion = None;
            }
            LaunchWizardStartMethodKind::StartWithLastSettings => {
                if !self.has_previous_start_settings() {
                    self.error = Some("No previous launch settings are available".to_string());
                    return;
                }
                self.apply_latest_start_settings();
                self.start_on_work_model();
                self.launch_path = LaunchWizardLaunchPath::ManualSetup;
                self.start_method_selected = true;
                // Issue #4543 AC-3: this launch's permission preference came
                // from the stored last settings, so a forced skip can say so.
                self.permission_launch_source =
                    gwt_agent::PermissionLaunchSource::LaunchWizardLastSettings;
                self.finish_launch_request();
            }
            LaunchWizardStartMethodKind::ContinueLastSession => {
                self.continue_latest_session();
            }
            LaunchWizardStartMethodKind::OpenSessionPicker => {
                self.open_agent_session_picker();
            }
            LaunchWizardStartMethodKind::FocusRunningSession => {
                self.focus_latest_running_session();
            }
        }
    }

    fn apply_latest_start_settings(&mut self) {
        if let Some((index, _)) = self.latest_quick_start_entry() {
            let previous_completion = self.completion.take();
            let previous_error = self.error.take();
            let applied =
                self.prepare_quick_start_launch(index, QuickStartLaunchMode::StartNew, false);
            if !applied {
                self.completion = previous_completion;
                self.error = previous_error;
                return;
            }
            self.completion = previous_completion;
            self.error = previous_error;
        } else {
            self.mode = "normal".to_string();
            self.resume_session_id = None;
        }
    }

    /// Why the last session cannot go on: gwt no longer works with its tool
    /// (tools-and-accounts FR-055). Another tool would not find it either.
    pub(super) fn last_session_refusal(&self) -> Option<String> {
        let (_, entry) = self.latest_quick_start_entry()?;
        agent_id_from_key(&entry.agent_id).retired_notice()
    }

    /// The same for the settings used last.
    pub(super) fn last_settings_refusal(&self) -> Option<String> {
        if self.latest_quick_start_entry().is_some() {
            return self.last_session_refusal();
        }
        let tool = self.previous_profiles.preferred_agent_id().or_else(|| {
            let profile = self.previous_profiles.repo_local()?;
            Some(profile.agent_id.as_str())
        })?;
        agent_id_from_key(tool).retired_notice()
    }

    pub(super) fn has_previous_start_settings(&self) -> bool {
        self.latest_quick_start_entry().is_some()
            || self.previous_profiles.preferred_agent_id().is_some()
            || self.previous_profiles.repo_local().is_some()
    }

    fn continue_latest_session(&mut self) {
        let Some((index, entry)) = self
            .latest_quick_start_entry()
            .map(|(index, entry)| (index, entry.clone()))
        else {
            self.error = Some("No saved session is available".to_string());
            return;
        };
        if !self.quick_start_entry_supports_session_continuation(&entry) {
            self.error = Some("Session continuation is unavailable for this agent".to_string());
            return;
        }
        self.selected_quick_start_index = Some(index);
        self.launch_path = LaunchWizardLaunchPath::QuickStart;
        self.start_method_selected = true;
        self.launch_target = LaunchTargetKind::Agent;
        self.agent_id = entry.agent_id.clone();
        self.sync_selected_agent_options();
        self.apply_quick_start_runtime_selection(&entry);
        self.apply_saved_model(entry.model.as_deref());
        self.apply_restored_reasoning(entry.reasoning.clone());
        self.skip_permissions = entry.skip_permissions;
        self.codex_fast_mode = self.restored_fast_mode(&entry.agent_id, entry.codex_fast_mode);
        self.codex_speed = entry.codex_speed;
        if let Some(resume_session_id) = entry.resume_session_id.clone() {
            self.mode = "resume".to_string();
            self.resume_session_id = Some(resume_session_id);
        } else {
            self.mode = "continue".to_string();
            self.resume_session_id = None;
        }
        self.finish_launch_request();
    }

    fn open_agent_session_picker(&mut self) {
        self.launch_path = LaunchWizardLaunchPath::QuickStart;
        self.start_method_selected = true;
        self.launch_target = LaunchTargetKind::Agent;
        self.sync_selected_agent_options();
        if !self.current_agent_supports_resume_picker() {
            self.error = Some("Session picker is unavailable for this agent".to_string());
            return;
        }
        self.mode = "resume".to_string();
        self.resume_session_id = None;
        self.finish_launch_request();
    }

    fn focus_latest_running_session(&mut self) {
        let Some((index, _)) = self.latest_running_session() else {
            self.error = Some("No running session is available".to_string());
            return;
        };
        self.start_method_selected = true;
        self.focus_existing_session(index);
    }

    fn apply_quick_start_action(&mut self, index: usize, mode: QuickStartLaunchMode) {
        self.launch_path = LaunchWizardLaunchPath::QuickStart;
        self.start_method_selected = true;
        self.selected_quick_start_index = Some(index);
        if self.prepare_quick_start_launch(index, mode, false) {
            self.finish_launch_request();
        }
    }

    fn prepare_quick_start_launch(
        &mut self,
        index: usize,
        mode: QuickStartLaunchMode,
        preserve_runtime_selection: bool,
    ) -> bool {
        let Some(entry) = self.quick_start_entries.get(index).cloned() else {
            self.error = Some("Quick start entry is unavailable".to_string());
            return false;
        };
        let shows_its_window =
            mode == QuickStartLaunchMode::Resume && entry.live_window_id.is_some();
        if let Some(notice) = agent_id_from_key(&entry.agent_id)
            .retired_notice()
            .filter(|_| !shows_its_window)
        {
            self.error = Some(notice);
            return false;
        }

        self.launch_target = LaunchTargetKind::Agent;
        self.agent_id = entry.agent_id.clone();
        self.sync_selected_agent_options();
        if !preserve_runtime_selection {
            self.apply_quick_start_runtime_selection(&entry);
        }
        self.apply_saved_model(entry.model.as_deref());
        self.apply_restored_reasoning(entry.reasoning);
        self.skip_permissions = entry.skip_permissions;
        self.codex_fast_mode = self.restored_fast_mode(&entry.agent_id, entry.codex_fast_mode);
        self.codex_speed = entry.codex_speed;
        // Saved before the user could turn paid speed off (Issue #9052).
        if self.fast_mode_enabled_for_current_agent() {
            let allowed =
                crate::execution_environments::load().is_ok_and(|store| store.paid_speed_allowed);
            self.codex_fast_mode = crate::execution_environments::paid_speed(
                &self.agent_id,
                Some(&self.model),
                allowed,
            )
            .is_none();
        }
        match mode {
            QuickStartLaunchMode::Resume => {
                if let Some(window_id) = entry.live_window_id {
                    self.completion = Some(LaunchWizardCompletion::FocusWindow { window_id });
                    false
                } else if let Some(resume_session_id) = entry.resume_session_id {
                    self.mode = "resume".to_string();
                    self.resume_session_id = Some(resume_session_id);
                    true
                } else {
                    self.error = Some("No saved session is available".to_string());
                    false
                }
            }
            QuickStartLaunchMode::StartNew => {
                self.mode = "normal".to_string();
                self.resume_session_id = None;
                self.start_on_work_model();
                true
            }
        }
    }

    fn apply_quick_start_runtime_selection(&mut self, entry: &QuickStartEntry) {
        self.runtime_target = entry.runtime_target;
        self.docker_service = entry.docker_service.clone();
        self.docker_lifecycle_intent = entry.docker_lifecycle_intent;
        self.sync_docker_lifecycle_default();
    }

    /// Apply the locally-preferred agent identity (and matching per-agent
    /// draft) to the wizard. Constructor-only entry point for SPEC-2014
    /// FR-024 / FR-026 (Local User Agent Preferences). MUST NOT be called from
    /// `apply_hydration` or other mid-wizard refresh paths because it
    /// overwrites `self.agent_id`, which would discard the user's explicit
    /// Settings-step selection (SPEC-2014 FR-054).
    fn apply_preferred_agent_profile(&mut self) -> bool {
        if let Some(agent_id) = self
            .previous_profiles
            .preferred_agent_id()
            .map(str::to_string)
        {
            if self
                .detected_agents
                .iter()
                .any(|agent| agent.id == agent_id)
            {
                self.launch_target = LaunchTargetKind::Agent;
                self.agent_id = agent_id;
            }
        }
        self.restore_agent_draft_or_defaults()
    }

    pub(super) fn apply_previous_agent_preferences(
        &mut self,
        profile: LaunchWizardPreviousProfile,
    ) {
        self.apply_saved_model(profile.model.as_deref());
        self.apply_restored_reasoning(profile.reasoning.clone());
        self.sync_reasoning_state();
        self.mode = execution_mode_value_from_session_mode(profile.session_mode).to_string();
        self.resume_session_id = None;
        self.skip_permissions = profile.skip_permissions;
        self.codex_fast_mode = self.restored_fast_mode(&profile.agent_id, profile.fast_mode);
        self.codex_speed = profile.codex_speed;
        // Issue #3863 AC-7: Hermes-specific values. `set_hermes_option` is
        // agent-agnostic state, so these only carry values for Hermes profiles.
        let hermes = profile.hermes;
        self.hermes_provider = hermes.provider.unwrap_or_default();
        self.hermes_profile = hermes.profile.unwrap_or_default();
        self.hermes_toolsets = hermes.toolsets.unwrap_or_default();
        self.hermes_skills = hermes.skills.unwrap_or_default();
        self.hermes_max_turns = hermes.max_turns.unwrap_or_default();
    }

    fn focus_existing_session(&mut self, index: usize) {
        if let Some(entry) = self
            .context
            .live_sessions
            .get(index)
            .filter(|entry| entry.runtime_status == crate::WindowProcessStatus::Running)
        {
            self.launch_path = LaunchWizardLaunchPath::FocusSession;
            self.start_method_selected = true;
            self.selected_live_session_index = Some(index);
            self.completion = Some(LaunchWizardCompletion::FocusWindow {
                window_id: entry.window_id.clone(),
            });
        } else {
            self.error = Some("No running session is available".to_string());
        }
    }

    fn set_launch_path_selection(&mut self, path: LaunchWizardLaunchPath) {
        match path {
            LaunchWizardLaunchPath::QuickStart => {
                if self.quick_start_entries.is_empty() {
                    self.error = Some("Quick start entry is unavailable".to_string());
                    return;
                }
                self.launch_path = path;
                self.start_method_selected = true;
                self.selected_quick_start_index.get_or_insert(0);
            }
            LaunchWizardLaunchPath::ManualSetup => {
                self.launch_path = path;
                self.start_method_selected = true;
            }
            LaunchWizardLaunchPath::FocusSession => {
                let Some((index, _)) = self.latest_running_session() else {
                    self.error = Some("No running session is available".to_string());
                    return;
                };
                self.launch_path = path;
                self.start_method_selected = true;
                self.selected_live_session_index = Some(index);
            }
        }
    }

    fn select_quick_start(&mut self, index: usize) {
        if self.quick_start_entries.get(index).is_none() {
            self.error = Some("Quick start entry is unavailable".to_string());
            return;
        }
        self.launch_path = LaunchWizardLaunchPath::QuickStart;
        self.selected_quick_start_index = Some(index);
    }

    fn select_live_session(&mut self, index: usize) {
        if self
            .context
            .live_sessions
            .get(index)
            .filter(|entry| entry.runtime_status == crate::WindowProcessStatus::Running)
            .is_none()
        {
            self.error = Some("No running session is available".to_string());
            return;
        }
        self.launch_path = LaunchWizardLaunchPath::FocusSession;
        self.selected_live_session_index = Some(index);
    }

    pub(super) fn set_branch_mode(&mut self, create_new: bool) {
        self.is_new_branch = create_new;
        if create_new {
            self.base_branch_name = Some(self.context.normalized_branch_name.clone());
            if self.branch_name.is_empty()
                || self.branch_name == self.context.normalized_branch_name
            {
                self.branch_name.clear();
                self.seed_branch_name_for_prefix(BRANCH_TYPE_PREFIXES[0]);
            }
        } else {
            self.base_branch_name = None;
            self.branch_name = self.context.normalized_branch_name.clone();
        }
    }

    /// SPEC-2359 US-83 / FR-444 + FR-446: switch the wizard to "continue on an
    /// existing branch" mode. The worktree will materialize on `branch_name`
    /// (tracking `origin/<branch_name>` when only the remote exists, via the
    /// existing `resolve_launch_worktree_request` → `create_from_remote` path)
    /// without minting a new `work/*` branch. Protected base branches are
    /// rejected here as the new-path backend guard; the shared general
    /// open-wizard flow is intentionally left unchanged.
    pub(super) fn select_existing_branch(&mut self, branch_name: &str) {
        // The lib-side wizard cannot reach the bin-side `normalize_branch_name`,
        // so strip remote-tracking prefixes inline
        // (`origin/X` | `refs/remotes/origin/X` → `X`).
        let normalized = branch_name
            .strip_prefix("refs/remotes/")
            .map(|rest| rest.strip_prefix("origin/").unwrap_or(rest))
            .or_else(|| branch_name.strip_prefix("origin/"))
            .unwrap_or(branch_name)
            .to_string();
        if normalized.is_empty() {
            self.error = Some("Branch name is required".to_string());
            return;
        }
        if gwt_git::is_protected_branch(&normalized) {
            self.error = Some(format!(
                "{normalized} is a protected base branch and cannot be opened as a Work branch"
            ));
            return;
        }
        self.context.normalized_branch_name = normalized.clone();
        // Force a fresh materialization through resolve_launch_worktree_request
        // rather than reusing any stale worktree path from the prior context.
        self.context.worktree_path = None;
        self.is_new_branch = false;
        self.base_branch_name = None;
        self.branch_name = normalized;
    }

    pub(super) fn set_branch_type(&mut self, prefix: &str) {
        if !BRANCH_TYPE_PREFIXES
            .iter()
            .any(|candidate| candidate == &prefix)
        {
            self.error = Some("Branch type is unavailable".to_string());
            return;
        }
        self.seed_branch_name_for_prefix(prefix);
    }

    /// Apply `prefix` to `branch_name`. When the current name has no
    /// user-entered suffix (empty or just a known prefix), pre-fill from
    /// `LinkedIssueKind` + `linked_issue_number` per SPEC-2014 FR-024/025.
    /// User-entered suffixes are preserved (NFR-008).
    fn seed_branch_name_for_prefix(&mut self, prefix: &str) {
        let trimmed = self.branch_name.trim();
        let user_suffix = BRANCH_TYPE_PREFIXES
            .iter()
            .find_map(|known| trimmed.strip_prefix(known))
            .unwrap_or(trimmed)
            .trim_matches('/');
        if user_suffix.is_empty() {
            self.branch_name = match self.context.linked_issue_branch_suffix() {
                Some(seed) => format!("{prefix}{seed}"),
                None => prefix.to_string(),
            };
        } else {
            self.branch_name = format!("{prefix}{user_suffix}");
        }
    }

    pub(super) fn set_launch_target(&mut self, target: LaunchTargetKind) {
        self.launch_path = LaunchWizardLaunchPath::ManualSetup;
        if self.launch_target_is_agent() && target == LaunchTargetKind::Shell {
            self.save_current_agent_draft();
        }
        self.launch_target = target;
        if self.launch_target_is_shell() {
            self.mode = "normal".to_string();
            self.resume_session_id = None;
            self.skip_permissions = false;
            self.codex_fast_mode = false;
            self.codex_speed = Default::default();
        } else {
            self.restore_agent_draft_or_defaults();
            self.apply_issue_tool_profile();
        }
    }

    pub(super) fn set_agent_id(&mut self, agent_id: &str) {
        match self
            .detected_agents
            .iter()
            .position(|candidate| candidate.id == agent_id)
        {
            Some(index) => {
                self.save_current_agent_draft();
                self.agent_id = agent_id.to_string();
                if self.step == LaunchWizardStep::AgentSelect {
                    self.selected = index;
                }
                self.restore_agent_draft_or_defaults();
            }
            _ => {
                self.error = Some("Agent option is unavailable".to_string());
            }
        }
    }

    /// Whether gwt chooses the model and reasoning of the new session this
    /// form starts. Nobody picks one (Issue #9052); a tool whose models gwt
    /// does not know keeps the fields for its own settings, and so does
    /// editing a saved profile.
    pub(super) fn work_model_is_chosen(&self) -> bool {
        !self.preserve_profile_launch_preferences
            && self.launch_target_is_agent()
            && super::model_ranks::has_levels(self.effective_agent_id())
    }

    /// Start on the model and reasoning of work nobody decided a level for.
    /// What an earlier session saved stays saved and is not read. A session
    /// that goes on keeps the model it had.
    fn start_on_work_model(&mut self) {
        if !self.work_model_is_chosen() || self.mode != "normal" {
            return;
        }
        let tool = self.effective_agent_id().to_string();
        let level = super::model_ranks::first_level_offered(
            std::slice::from_ref(&tool),
            crate::scheduler::first_level(None),
        );
        let model = match super::model_ranks::model_for(&tool, level) {
            super::model_ranks::RankedModel::Model(model) => Some(model),
            _ => None,
        };
        self.apply_saved_model(model.as_deref());
        self.model_fallback_notice = None;
        self.apply_restored_reasoning(super::options::reasoning_step(
            &tool,
            Some(&self.model),
            crate::scheduler::first_reasoning(None),
        ));
        self.sync_reasoning_state();
        self.codex_fast_mode &=
            crate::execution_environments::paid_speed(&tool, Some(&self.model), true).is_none();
    }

    pub(super) fn set_model(&mut self, model: &str) {
        if current_model_options(self.effective_agent_id())
            .iter()
            .any(|candidate| candidate == model)
        {
            self.model = model.to_string();
            // Issue #3962 AC-5: an explicit pick answers the fallback hint.
            self.model_fallback_notice = None;
            self.sync_reasoning_state();
        } else if self.current_agent_supports_freetext_model() {
            // Free-text agents own their model catalog. Trim the launch value
            // so whitespace-only input delegates selection to the CLI/config.
            self.model = model.trim().to_string();
        } else if model.is_empty() && !self.agent_has_models() {
            self.model.clear();
        } else {
            self.error = Some("Model option is unavailable".to_string());
        }
    }

    pub(super) fn set_reasoning(&mut self, reasoning: &str) {
        let reasoning = reasoning.trim();
        if self.effective_agent_id() == "grok" && reasoning.is_empty() {
            self.reasoning = "auto".to_string();
            self.reasoning_explicit = false;
            return;
        }
        if self
            .current_reasoning_options()
            .iter()
            .any(|option| option.stored_value == reasoning)
        {
            self.reasoning = reasoning.to_string();
            self.reasoning_explicit = true;
        } else {
            self.error = Some("Reasoning option is unavailable".to_string());
        }
    }

    /// Apply a reasoning value restored from a saved source (Quick Start
    /// entry, previous profile, hydration). Restored values count as explicit
    /// selections so later model changes preserve/clamp instead of resetting
    /// to the model default. A source without a recorded effort counts as
    /// untouched: any stale explicit selection left in wizard memory is
    /// demoted so the target model's default applies instead of leaking a
    /// value the saved source never chose. `sync_reasoning_state` normalizes
    /// either way (SPEC-1921 US-20 / FR-123, PR #3270 review follow-up).
    fn apply_restored_reasoning(&mut self, reasoning: Option<String>) {
        match reasoning {
            Some(reasoning) if !reasoning.trim().is_empty() => {
                self.reasoning_explicit = true;
                self.reasoning = reasoning.trim().to_string();
            }
            _ => {
                self.reasoning_explicit = false;
            }
        }
        self.sync_reasoning_state();
    }

    pub(super) fn set_runtime_target(&mut self, target: gwt_agent::LaunchRuntimeTarget) {
        self.runtime_target = target;
        if self.runtime_target == gwt_agent::LaunchRuntimeTarget::Host {
            self.docker_service = None;
        } else if self.docker_service.is_none() {
            self.docker_service = self.preferred_docker_service().map(str::to_string);
        }
        self.sync_docker_lifecycle_default();
    }

    pub(super) fn set_docker_service(&mut self, service: &str) {
        if self
            .docker_service_options()
            .iter()
            .any(|candidate| candidate == service)
        {
            self.docker_service = Some(service.to_string());
            self.sync_docker_lifecycle_default();
        } else {
            self.error = Some("Docker service is unavailable".to_string());
        }
    }

    pub(super) fn set_docker_lifecycle(&mut self, intent: gwt_agent::DockerLifecycleIntent) {
        if self
            .docker_lifecycle_options()
            .iter()
            .any(|option| option.intent == intent)
        {
            self.docker_lifecycle_intent = intent;
        } else {
            self.error = Some("Docker lifecycle option is unavailable".to_string());
        }
    }

    pub(super) fn set_execution_mode(&mut self, mode: &str) {
        if EXECUTION_MODE_OPTIONS
            .iter()
            .any(|option| option.value == mode)
        {
            self.mode = mode.to_string();
            if self.mode != "resume" {
                self.resume_session_id = None;
            }
        } else {
            self.error = Some("Execution mode is unavailable".to_string());
        }
    }

    /// Use saved launch choices only for Monitor profile editing and silent
    /// Monitor launches. This purpose survives runtime hydration without
    /// rewriting the profile or changing direct Session resume semantics.
    pub fn use_profile_launch_preferences(&mut self) {
        self.preserve_profile_launch_preferences = true;
        // Issue #4777: the saved shell belongs to these launches too.
        if let Some(shell) = self
            .previous_profiles
            .preferred_profile()
            .and_then(|profile| profile.windows_shell)
        {
            self.windows_shell = shell;
        }
    }

    /// L2: ordinary wizard launches silently interpret old interactive values
    /// as the fixed permission setting, including Resume and Continue.
    pub(super) fn effective_skip_permissions(&self) -> bool {
        self.launch_target_is_agent()
            && (!self.preserve_profile_launch_preferences || self.skip_permissions)
    }

    fn reset_default_launch_path(&mut self) {
        self.launch_path = default_launch_path(&self.context, &self.quick_start_entries);
        if !self.quick_start_entries.is_empty() {
            self.selected_quick_start_index.get_or_insert(0);
        }
        if !self.context.live_sessions.is_empty() {
            self.selected_live_session_index.get_or_insert(0);
        }
    }

    pub(super) fn selected_branch_type_prefix(&self) -> Option<&'static str> {
        BRANCH_TYPE_PREFIXES
            .iter()
            .find(|prefix| self.branch_name.starts_with(**prefix))
            .copied()
    }

    fn sync_selected_agent_options(&mut self) {
        let Some(agent) = self.selected_agent().cloned() else {
            return;
        };

        if self.agent_id.is_empty() {
            self.agent_id = agent.id.clone();
        }

        let models = current_model_options(&agent.id);
        if agent.id == "codex" {
            if self.model.is_empty() {
                self.model = models.first().cloned().unwrap_or_default();
            }
            self.model_fallback_notice = (!self.model.is_empty() && !models.contains(&self.model))
                .then(|| {
                    format!(
                        "Codex no longer offers {}; the saved model is kept and not replaced.",
                        self.model
                    )
                });
        } else if models.is_empty() {
            if self.current_agent_supports_freetext_model() {
                self.model = self.model.trim().to_string();
            } else {
                self.model.clear();
            }
        } else if self.model.is_empty()
            || !models.iter().any(|model| model == &self.model) && !self.company_has(&self.model)
        {
            self.model = models[0].to_string();
        }

        if !self.current_agent_supports_fast_mode() {
            self.codex_fast_mode = false;
            self.codex_speed = Default::default();
        }
        self.sync_reasoning_state();
    }

    /// Whether `model` is one of another company's key. It decides that the
    /// work goes there (tools-and-accounts FR-046).
    fn company_has(&self, model: &str) -> bool {
        let agent = self.effective_agent_id();
        crate::execution_environments::companies::company_of(agent, Some(model)).is_some()
    }

    fn apply_saved_model(&mut self, model: Option<&str>) {
        let Some(model) = model else {
            if self.effective_agent_id() == "claude" || self.current_agent_supports_freetext_model()
            {
                self.model.clear();
            } else if self.effective_agent_id() == "codex" {
                // Codex keeps names outside its catalog, so the model of the
                // previously selected agent would otherwise pass as a saved one.
                self.model = current_model_options("codex")
                    .into_iter()
                    .next()
                    .unwrap_or_default();
                self.model_fallback_notice = None;
            }
            return;
        };
        let options = current_model_options(self.effective_agent_id());
        if self.effective_agent_id() == "codex" {
            self.model = model.to_string();
            let known = options.iter().any(|candidate| candidate == model);
            self.model_fallback_notice = (!known && !self.company_has(model)).then(|| {
                format!("Codex no longer offers {model}; the saved model is kept and not replaced.")
            });
        } else if options.iter().any(|candidate| candidate == model) || self.company_has(model) {
            self.model = model.to_string();
        } else if self.current_agent_supports_freetext_model() {
            self.model = model.trim().to_string();
        } else if let Some(fallback) = model_display_options(self.effective_agent_id()).first() {
            // Issue #3962 AC-5: the saved model left this agent's catalog
            // (`gpt-5.4` after the 2026-09-05 Codex snapshot). Never fail the
            // launch over it. Claude restoration must replace any previously
            // selected alias, even when that alias is still in the catalog.
            if self.effective_agent_id() == "claude" {
                self.model = fallback.stored_value.to_string();
            }
            self.model_fallback_notice = Some(format!(
                "{} no longer offers {model}; using {} instead.",
                self.current_agent_display_name(),
                fallback.label,
            ));
        }
    }

    /// Display name of the agent the wizard would launch, for user-facing
    /// messages. Falls back to the raw id for agents without an option row.
    fn current_agent_display_name(&self) -> String {
        let agent_id = self.effective_agent_id();
        self.detected_agents
            .iter()
            .find(|agent| agent.id == agent_id)
            .map_or_else(|| agent_id.to_string(), |agent| agent.name.clone())
    }

    /// Shared reasoning normalization (SPEC-1921 US-20 / FR-123). Every path
    /// that changes the model or restores a saved selection funnels through
    /// this helper, and `finish_launch_request` runs it as a final guard so an
    /// invalid model/effort pair can never reach a launch request (SC-029).
    fn sync_reasoning_state(&mut self) {
        let options = self.current_reasoning_options();
        if options.is_empty() {
            self.reasoning.clear();
            self.reasoning_explicit = false;
            return;
        }
        let default_value = options
            .iter()
            .find(|option| option.is_default)
            .or_else(|| options.first())
            .map(|option| option.stored_value.to_string())
            .unwrap_or_default();
        let supported = options
            .iter()
            .any(|option| option.stored_value == self.reasoning);
        if self.agent_is_codex() {
            // An untouched stop follows the selected model's default; an
            // explicit stop survives when supported and clamps to the model's
            // highest stop when it is not.
            if !self.reasoning_explicit || self.reasoning.is_empty() {
                self.reasoning = default_value;
            } else if !supported {
                self.reasoning = options
                    .last()
                    .map(|option| option.stored_value.to_string())
                    .unwrap_or_default();
            }
        } else if self.effective_agent_id() == "grok" {
            if !self.reasoning_explicit || self.reasoning.trim().is_empty() {
                self.reasoning = default_value;
            }
        } else if self.reasoning.is_empty() || !supported {
            self.reasoning = default_value;
        }
    }

    fn sync_docker_lifecycle_default(&mut self) {
        let supported = self
            .docker_lifecycle_options()
            .iter()
            .any(|option| option.intent == self.docker_lifecycle_intent);
        // Issue #4777: the service's state is unknown until launch, so the
        // choice list cannot rule out what was saved for these launches.
        let saved = self.preserve_profile_launch_preferences
            && self.context.docker_service_status == gwt_docker::ComposeServiceStatus::Unknown;
        if !supported && !saved {
            self.docker_lifecycle_intent =
                default_docker_lifecycle_intent(self.context.docker_service_status);
        }
    }

    pub(super) fn reasoning_level_for_launch(&self) -> Option<&str> {
        match self.effective_agent_id() {
            "codex" | "agy" if !self.reasoning.is_empty() => Some(self.reasoning.as_str()),
            "grok" | "muse"
                if !self.reasoning.trim().is_empty()
                    && !self.reasoning.trim().eq_ignore_ascii_case("auto") =>
            {
                Some(self.reasoning.trim())
            }
            "claude"
                if !self.reasoning.is_empty()
                    && is_claude_effort_capable_model(self.model.as_str()) =>
            {
                Some(self.reasoning.as_str())
            }
            _ => None,
        }
    }

    /// The fixed model pickers reserve `Default...` labels as provider-default
    /// sentinels. Free-text agents do not: a provider may legitimately name a
    /// model `DefaultXL`, so every non-blank value must reach the child.
    pub(super) fn explicit_model_for_launch(&self) -> Option<&str> {
        let model = self.model.trim();
        if model.is_empty() {
            return None;
        }
        if self.current_agent_supports_freetext_model() || is_explicit_model_selection(model) {
            Some(model)
        } else {
            None
        }
    }

    /// Preserve an explicit saved Grok effort even when it is outside gwt's
    /// common picker snapshot. The child CLI remains the authority and must be
    /// allowed to surface a provider/model-specific validation error.
    pub(super) fn unlisted_grok_reasoning(&self) -> Option<&str> {
        let reasoning = self.reasoning.trim();
        (self.effective_agent_id() == "grok"
            && self.reasoning_explicit
            && !reasoning.is_empty()
            && !reasoning.eq_ignore_ascii_case("auto")
            && !self
                .current_reasoning_options()
                .iter()
                .any(|option| option.stored_value == reasoning))
        .then_some(reasoning)
    }

    pub(super) fn launch_target_is_agent(&self) -> bool {
        self.launch_target == LaunchTargetKind::Agent
    }

    pub(super) fn launch_target_is_shell(&self) -> bool {
        self.launch_target == LaunchTargetKind::Shell
    }

    pub(super) fn selected_agent(&self) -> Option<&AgentOption> {
        if self.step == LaunchWizardStep::AgentSelect {
            return self.detected_agents.get(self.selected);
        }
        if self.agent_id.is_empty() {
            self.detected_agents.first()
        } else {
            self.detected_agents
                .iter()
                .find(|agent| agent.id == self.agent_id)
        }
    }

    pub(super) fn agent_option_by_id(&self, agent_id: &str) -> Option<&AgentOption> {
        self.detected_agents
            .iter()
            .find(|agent| agent.id == agent_id)
    }

    pub(super) fn effective_agent_id(&self) -> &str {
        self.selected_agent()
            .map(|agent| agent.id.as_str())
            .unwrap_or(self.agent_id.as_str())
    }

    pub(super) fn agent_is_codex(&self) -> bool {
        self.launch_target_is_agent() && self.effective_agent_id() == "codex"
    }

    pub(super) fn current_agent_supports_fast_mode(&self) -> bool {
        self.launch_target_is_agent()
            && agent_id_from_key(self.effective_agent_id()).supports_fast_mode()
    }

    /// Issue #4228: Fast Mode restored from a saved profile, quick-start entry,
    /// or draft written by `source_agent_id`.
    ///
    /// `supports_fast_mode()` answers true for Claude *and* Codex, so guarding a
    /// restore with it alone let a Codex opt-in decide a Claude launch. The
    /// setting belongs to the agent that wrote it, so it is only honored when
    /// that agent is the one being launched.
    fn restored_fast_mode(&self, source_agent_id: &str, enabled: bool) -> bool {
        enabled
            && agent_id_from_key(source_agent_id) == agent_id_from_key(self.effective_agent_id())
            && self.current_agent_supports_fast_mode()
    }

    /// SPEC-3152: whether the current agent exposes Hermes-style launch
    /// options (provider / profile / free-text model / advanced) in the
    /// Settings form.
    pub(super) fn current_agent_supports_hermes_options(&self) -> bool {
        self.launch_target_is_agent()
            && agent_id_from_key(self.effective_agent_id()).supports_provider_selection()
    }

    /// SPEC-3152: whether the current agent takes a free-text model string
    /// rather than a fixed gwt model list (Hermes / OpenCode).
    pub(super) fn current_agent_supports_freetext_model(&self) -> bool {
        self.launch_target_is_agent()
            && agent_id_from_key(self.effective_agent_id()).supports_freetext_model()
    }

    /// SPEC-3151 FR-008: whether the current agent is OpenCode, which exposes a
    /// free-text `provider/model` field and the in-pane setup launcher in the
    /// Settings form.
    pub(super) fn current_agent_is_opencode(&self) -> bool {
        self.launch_target_is_agent()
            && agent_id_from_key(self.effective_agent_id()) == gwt_agent::AgentId::OpenCode
    }

    /// The accounts that are used only when the person chooses them.
    pub fn set_accounts(&mut self, accounts: Vec<LaunchWizardAccount>) {
        self.accounts = accounts;
    }

    /// Those the new session of the selected tool can use. A session that
    /// goes on stays on its account, and a saved profile names none. They stay
    /// listed for Docker, where the launch says why it cannot use one: gwt
    /// must not take the work to another account in silence.
    pub(super) fn usable_accounts(&self) -> impl Iterator<Item = &LaunchWizardAccount> {
        let tool = (self.launch_target_is_agent()
            && self.mode == "normal"
            && !self.preserve_profile_launch_preferences
            && !self.issue_plan_active())
        .then(|| gwt_agent::resolve_agent_id(self.effective_agent_id()))
        .flatten();
        self.accounts.iter().filter(move |account| {
            tool.is_some()
                && (account.tools.iter()).any(|name| gwt_agent::resolve_agent_id(name) == tool)
        })
    }

    pub(super) fn chosen_account(&self) -> Option<&LaunchWizardAccount> {
        self.usable_accounts()
            .find(|account| account.id == self.account_id)
    }

    /// SPEC-3152 / Issue #3863: launch-option candidates enumerated from the
    /// user's Hermes home, populated by the app runtime at wizard open.
    pub fn set_hermes_launch_choices(&mut self, choices: gwt_skills::HermesLaunchChoices) {
        self.hermes_choices = choices;
    }

    /// SPEC-3152 FR-005: whether the user's global Hermes home is unconfigured,
    /// populated by the app runtime at wizard open.
    pub fn set_agent_needs_configuration(&mut self, agent_id: &str, needs_configuration: bool) {
        if needs_configuration {
            self.needs_configuration.insert(agent_id.to_string());
        } else {
            self.needs_configuration.remove(agent_id);
        }
    }

    pub(super) fn agent_needs_configuration(&self, agent_id: &str) -> bool {
        self.needs_configuration.contains(agent_id)
    }

    /// SPEC-3864 FR-005..FR-007: the setup affordance for one agent option,
    /// derived from its built-in descriptor. Custom agents never get one.
    pub(super) fn agent_setup_affordance_for(
        &self,
        agent: &AgentOption,
    ) -> Option<AgentSetupAffordance> {
        if agent.custom_agent.is_some() {
            return None;
        }
        let descriptor = agent_id_from_key(&agent.id).builtin_descriptor()?;
        agent_setup_affordance(
            descriptor,
            agent.available,
            self.agent_needs_configuration(&agent.id),
        )
    }

    /// SPEC-3864 FR-006 / FR-007: run the selected agent's setup affordance as
    /// a Host command. Updates keep the settings draft open and run separately
    /// from launch/profile saving. Install affordances run the descriptor's install
    /// command through the platform shell; configure affordances resolve the
    /// agent runner for the selected version and append the descriptor's
    /// `setup_args` (e.g. `opencode auth login`). Setup state is host-global,
    /// so the launch always runs on the host regardless of the wizard's
    /// runtime target.
    fn run_agent_setup(&mut self) {
        let Some(agent) = self.selected_agent().cloned() else {
            self.error = Some("Agent option is unavailable".to_string());
            return;
        };
        let agent_id = agent_id_from_key(&agent.id);
        let Some(descriptor) = agent_id.builtin_descriptor() else {
            self.error = Some("Setup is only available for built-in agents".to_string());
            return;
        };
        let Some(affordance) = self.agent_setup_affordance_for(&agent) else {
            self.error = Some(format!(
                "{} does not need setup right now",
                descriptor.display_name
            ));
            return;
        };
        let (command_override, args) = match affordance.kind {
            AgentSetupKind::Install | AgentSetupKind::Update => {
                let Some(install_command) = agent_install_update_command(
                    descriptor,
                    affordance.kind == AgentSetupKind::Update,
                ) else {
                    self.error = Some(format!(
                        "{} has no installer gwt can run; install it manually",
                        descriptor.display_name
                    ));
                    return;
                };
                crate::agent_maintenance::shell_command(install_command)
            }
            AgentSetupKind::Configure => (
                agent_id.command().to_string(),
                descriptor
                    .setup_args
                    .iter()
                    .map(|arg| (*arg).to_string())
                    .collect(),
            ),
        };

        let config = ShellLaunchConfig {
            working_dir: self.context.worktree_path.clone(),
            // Setup state is host-global. Naming the wizard's branch here would
            // create it, its worktree and its remote branch for an installer.
            branch: None,
            base_branch: None,
            display_name: format!("{} Setup", descriptor.display_name),
            runtime_target: gwt_agent::LaunchRuntimeTarget::Host,
            docker_service: None,
            docker_lifecycle_intent: gwt_agent::DockerLifecycleIntent::default(),
            windows_shell: self.windows_shell_for_launch(),
            env_vars: HashMap::new(),
            remove_env: match command_override.as_str() {
                "powershell" => vec![crate::agent_maintenance::POWERSHELL_MODULES.into()],
                _ => Vec::new(),
            },
            command_override: Some(command_override),
            command_args_override: Some(args),
        };
        if affordance.kind == AgentSetupKind::Update {
            self.agent_update = Some(AgentUpdateState {
                agent_id: agent.id.clone(),
                pending: true,
                status: format!("Updating {}…", descriptor.display_name),
            });
            self.completion = Some(LaunchWizardCompletion::UpdateAgent {
                agent_id: agent.id,
                config: Box::new(config),
            });
        } else {
            self.launch_target = LaunchTargetKind::Shell;
            self.completion = Some(LaunchWizardCompletion::Launch(Box::new(
                LaunchWizardLaunchRequest::Shell(Box::new(config)),
            )));
        }
    }

    pub fn agent_update_pending(&self) -> bool {
        self.agent_update
            .as_ref()
            .is_some_and(|update| update.pending)
    }

    pub fn finish_agent_update(&mut self, result: Result<AgentOption, String>) {
        let Some(update) = self.agent_update.as_mut() else {
            return;
        };
        update.pending = false;
        match result {
            Ok(agent) => {
                update.status = format!(
                    "Updated {} · {}",
                    agent.name,
                    agent
                        .installed_version
                        .as_deref()
                        .unwrap_or("version unavailable")
                );
                if let Some(existing) = self
                    .detected_agents
                    .iter_mut()
                    .find(|option| option.id == agent.id)
                {
                    *existing = agent;
                }
            }
            Err(error) => update.status = format!("Update failed: {error}"),
        }
    }

    /// SPEC-3152: persist a Hermes free-text launch option by field key.
    pub(super) fn set_hermes_option(&mut self, field: &str, value: String) {
        match field {
            "provider" => self.hermes_provider = value,
            "profile" => self.hermes_profile = value,
            "toolsets" => self.hermes_toolsets = value,
            "skills" => self.hermes_skills = value,
            "max_turns" => self.hermes_max_turns = value,
            _ => self.error = Some(format!("Unknown Hermes option: {field}")),
        }
    }

    pub(super) fn fast_mode_enabled_for_current_agent(&self) -> bool {
        !self.agent_is_codex() && self.codex_fast_mode && self.current_agent_supports_fast_mode()
    }

    /// SPEC-2014 2026-05-18 amendment FR-D: filtered Execution Mode option
    /// list seen by both the wizard-step path (`current_options`) and the
    /// default-selection helper. Mirrors the LaunchWizardView's
    /// `execution_mode_options`.
    pub(super) fn execution_mode_step_options(&self) -> Vec<LaunchWizardOptionView> {
        execution_mode_options_view(self.current_agent_supports_resume_picker())
    }

    /// SPEC-2014 2026-05-18 amendment FR-C / FR-D:
    /// Whether the current Launch target agent supports an interactive resume
    /// picker. Used by Execution Mode option filtering and `Resume → Continue`
    /// downgrade in [`Self::normalize_execution_mode`].
    pub(super) fn current_agent_supports_resume_picker(&self) -> bool {
        if !self.launch_target_is_agent() {
            return false;
        }
        if let Some(custom) = self
            .selected_agent()
            .and_then(|agent| agent.custom_agent.as_ref())
        {
            return custom.supports_resume_picker;
        }
        agent_id_from_key(self.effective_agent_id()).supports_resume_picker()
    }

    pub(super) fn agent_supports_continue_latest(&self, agent_id: &str) -> bool {
        if let Some(custom) = self
            .agent_option_by_id(agent_id)
            .and_then(|agent| agent.custom_agent.as_ref())
        {
            return custom
                .mode_args
                .as_ref()
                .is_some_and(|args| !args.continue_mode.is_empty());
        }
        agent_id_from_key(agent_id).supports_continue_latest()
    }

    pub(super) fn agent_supports_resume_session_id(&self, agent_id: &str) -> bool {
        if let Some(custom) = self
            .agent_option_by_id(agent_id)
            .and_then(|agent| agent.custom_agent.as_ref())
        {
            return custom
                .mode_args
                .as_ref()
                .is_some_and(|args| !args.resume.is_empty());
        }
        agent_id_from_key(agent_id).supports_resume_session_id()
    }

    pub(super) fn quick_start_entry_supports_session_continuation(
        &self,
        entry: &QuickStartEntry,
    ) -> bool {
        if agent_id_from_key(&entry.agent_id)
            .retired_notice()
            .is_some()
        {
            return false;
        }
        if entry.resume_session_id.is_some() {
            self.agent_supports_resume_session_id(&entry.agent_id)
        } else {
            self.agent_supports_continue_latest(&entry.agent_id)
        }
    }

    pub(super) fn agent_has_models(&self) -> bool {
        self.launch_target_is_agent()
            && matches!(self.effective_agent_id(), "claude" | "codex" | "agy")
    }

    pub(super) fn agent_uses_reasoning_step(&self) -> bool {
        if !self.launch_target_is_agent() {
            return false;
        }
        if self.agent_is_codex() {
            return true;
        }
        matches!(self.effective_agent_id(), "grok" | "muse")
            || (self.effective_agent_id() == "claude"
                && is_claude_effort_capable_model(self.model.as_str()))
            || (self.effective_agent_id() == "agy" && !self.current_reasoning_options().is_empty())
    }

    pub(super) fn has_docker_workflow(&self) -> bool {
        self.context.docker_context.is_some()
    }

    pub(super) fn show_windows_shell_selection(&self) -> bool {
        cfg!(windows) && self.windows_shell_for_launch().is_some()
    }

    pub(super) fn windows_shell_for_launch(&self) -> Option<gwt_agent::WindowsShellKind> {
        (cfg!(windows) && self.runtime_target == gwt_agent::LaunchRuntimeTarget::Host)
            .then_some(self.windows_shell)
    }

    pub(super) fn docker_service_prompt_required(&self) -> bool {
        self.context
            .docker_context
            .as_ref()
            .is_some_and(|ctx| ctx.services.len() > 1)
    }

    pub(super) fn preferred_docker_service(&self) -> Option<&str> {
        self.docker_service.as_deref().or_else(|| {
            self.context
                .docker_context
                .as_ref()
                .and_then(|ctx| ctx.suggested_service.as_deref())
        })
    }

    pub(super) fn docker_service_options(&self) -> Vec<String> {
        self.context
            .docker_context
            .as_ref()
            .map(|ctx| ctx.services.clone())
            .unwrap_or_default()
    }

    pub(super) fn docker_lifecycle_options(&self) -> &'static [DockerLifecycleOption] {
        match self.context.docker_service_status {
            gwt_docker::ComposeServiceStatus::Unknown => &[DockerLifecycleOption {
                label: "Connect or start then launch",
                description: "Resolve the Docker service state at launch time",
                intent: gwt_agent::DockerLifecycleIntent::Start,
            }],
            gwt_docker::ComposeServiceStatus::Running => &[
                DockerLifecycleOption {
                    label: "Connect only",
                    description: "Reuse the running Docker service",
                    intent: gwt_agent::DockerLifecycleIntent::Connect,
                },
                DockerLifecycleOption {
                    label: "Restart then launch",
                    description: "Restart the Docker service before launching",
                    intent: gwt_agent::DockerLifecycleIntent::Restart,
                },
                DockerLifecycleOption {
                    label: "Recreate then launch",
                    description: "Force-recreate the Docker service before launching",
                    intent: gwt_agent::DockerLifecycleIntent::Recreate,
                },
            ],
            gwt_docker::ComposeServiceStatus::Stopped
            | gwt_docker::ComposeServiceStatus::Exited => &[
                DockerLifecycleOption {
                    label: "Start then launch",
                    description: "Start the existing Docker service",
                    intent: gwt_agent::DockerLifecycleIntent::Start,
                },
                DockerLifecycleOption {
                    label: "Recreate then launch",
                    description: "Force-recreate the Docker service before launching",
                    intent: gwt_agent::DockerLifecycleIntent::Recreate,
                },
            ],
            gwt_docker::ComposeServiceStatus::NotFound => &[DockerLifecycleOption {
                label: "Create and start then launch",
                description: "Create the Docker service and launch into it",
                intent: gwt_agent::DockerLifecycleIntent::CreateAndStart,
            }],
        }
    }

    fn current_agent_draft_key(&self) -> Option<String> {
        if !self.launch_target_is_agent() {
            return None;
        }
        if !self.agent_id.is_empty() {
            return Some(self.agent_id.clone());
        }
        self.detected_agents.first().map(|agent| agent.id.clone())
    }

    fn save_current_agent_draft(&mut self) {
        let Some(agent_id) = self.current_agent_draft_key() else {
            return;
        };
        self.agent_drafts.insert(
            agent_id,
            AgentLaunchDraft {
                model: self.model.clone(),
                reasoning: self.reasoning.clone(),
                reasoning_explicit: self.reasoning_explicit,
                mode: self.mode.clone(),
                resume_session_id: self.resume_session_id.clone(),
                skip_permissions: self.skip_permissions,
                codex_fast_mode: self.codex_fast_mode && self.current_agent_supports_fast_mode(),
                codex_speed: self.codex_speed,
            },
        );
    }

    fn restore_agent_draft_or_defaults(&mut self) -> bool {
        // Issue #3962 AC-5: the hint belongs to the agent whose saved model was
        // dropped, so switching agents re-derives it from scratch.
        self.model_fallback_notice = None;
        let draft = self.agent_drafts.get(&self.agent_id).cloned();
        let restored = if let Some(draft) = draft {
            self.apply_agent_draft(draft);
            true
        } else if let Some(profile) = self.previous_profiles.profile_for(&self.agent_id).cloned() {
            self.apply_previous_agent_preferences(profile);
            true
        } else {
            self.reset_agent_draft_defaults();
            false
        };
        self.sync_selected_agent_options();
        self.normalize_execution_mode();
        restored
    }

    fn apply_agent_draft(&mut self, draft: AgentLaunchDraft) {
        self.model = draft.model;
        self.reasoning = draft.reasoning;
        self.reasoning_explicit = draft.reasoning_explicit;
        self.mode = draft.mode;
        self.resume_session_id = draft.resume_session_id;
        // The draft map is keyed by agent, so the key this draft was read under
        // is the agent that wrote it (Issue #4228).
        let source_agent_id = self.agent_id.clone();
        self.skip_permissions = draft.skip_permissions;
        self.codex_fast_mode = self.restored_fast_mode(&source_agent_id, draft.codex_fast_mode);
        self.codex_speed = draft.codex_speed;
    }

    fn reset_agent_draft_defaults(&mut self) {
        self.model.clear();
        self.reasoning.clear();
        self.reasoning_explicit = false;
        self.mode = "normal".to_string();
        self.resume_session_id = None;
        self.skip_permissions = false;
        self.codex_fast_mode = false;
        self.codex_speed = Default::default();
    }

    pub(super) fn normalize_execution_mode(&mut self) {
        // Unknown mode strings always fall back to Normal.
        if !EXECUTION_MODE_OPTIONS
            .iter()
            .any(|option| option.value == self.mode)
        {
            self.mode = "normal".to_string();
            self.resume_session_id = None;
            return;
        }
        // SPEC-2014 2026-05-18 amendment FR-E:
        // Downgrade Resume → Continue when the current agent does not support
        // an interactive picker (e.g. OpenCode / OpenClaw / Hermes /
        // Copilot / custom agents without opt-in capability).
        if self.mode == "resume" && !self.current_agent_supports_resume_picker() {
            self.mode = "continue".to_string();
            self.resume_session_id = None;
            return;
        }
        if self.mode != "resume" {
            self.resume_session_id = None;
        }
    }

    pub(super) fn current_reasoning_options(&self) -> Vec<ReasoningDisplayOption> {
        if self.effective_agent_id() == "codex" && !self.launch_target_is_agent() {
            return Vec::new();
        }
        reasoning_options_for_agent_model(
            self.effective_agent_id(),
            &self.model,
            self.current_claude_ultracode_supported(),
        )
    }

    fn current_claude_ultracode_supported(&self) -> bool {
        self.context.claude_workflows_enabled
            && self
                .selected_agent()
                .filter(|agent| agent.available)
                .and_then(|agent| agent.installed_version.as_deref())
                .is_some_and(|version| gwt_agent::supports_ultracode(version, true))
    }

    pub(super) fn selected_quick_start_action(&self) -> QuickStartAction {
        self.quick_start_actions()
            .get(self.selected)
            .copied()
            .unwrap_or(QuickStartAction::ChooseDifferent)
    }

    pub(super) fn selected_quick_start_entry(&self) -> Option<&QuickStartEntry> {
        match self.selected_quick_start_action() {
            QuickStartAction::ReuseEntry { index } | QuickStartAction::StartNewEntry { index } => {
                self.quick_start_entries.get(index)
            }
            QuickStartAction::FocusExistingSession | QuickStartAction::ChooseDifferent => None,
        }
    }

    pub(super) fn latest_quick_start_entry(&self) -> Option<(usize, &QuickStartEntry)> {
        self.quick_start_entries.iter().enumerate().next()
    }

    pub(super) fn running_live_sessions(&self) -> impl Iterator<Item = (usize, &LiveSessionEntry)> {
        self.context
            .live_sessions
            .iter()
            .enumerate()
            .filter(|(_, session)| session.runtime_status == crate::WindowProcessStatus::Running)
    }

    pub(super) fn latest_running_session(&self) -> Option<(usize, &LiveSessionEntry)> {
        self.running_live_sessions().next()
    }

    pub(super) fn quick_start_actions(&self) -> Vec<QuickStartAction> {
        let mut actions = Vec::new();
        for (index, entry) in self.quick_start_entries.iter().enumerate() {
            if entry.can_reuse() {
                actions.push(QuickStartAction::ReuseEntry { index });
            }
            actions.push(QuickStartAction::StartNewEntry { index });
        }
        if self.latest_running_session().is_some() {
            actions.push(QuickStartAction::FocusExistingSession);
        }
        actions.push(QuickStartAction::ChooseDifferent);
        actions
    }

    fn apply_quick_start_selection(&mut self) {
        let selected_action = self.selected_quick_start_action();
        let Some(entry) = self.selected_quick_start_entry().cloned() else {
            return;
        };
        let selected_index = match selected_action {
            QuickStartAction::ReuseEntry { index } | QuickStartAction::StartNewEntry { index } => {
                index
            }
            QuickStartAction::FocusExistingSession | QuickStartAction::ChooseDifferent => return,
        };
        let shows_its_window = matches!(selected_action, QuickStartAction::ReuseEntry { .. })
            && entry.live_window_id.is_some();
        if let Some(notice) = agent_id_from_key(&entry.agent_id)
            .retired_notice()
            .filter(|_| !shows_its_window)
        {
            self.error = Some(notice);
            return;
        }
        self.launch_path = LaunchWizardLaunchPath::QuickStart;
        self.selected_quick_start_index = Some(selected_index);

        self.launch_target = LaunchTargetKind::Agent;
        self.agent_id = entry.agent_id.clone();
        if let Some(index) = self
            .detected_agents
            .iter()
            .position(|agent| agent.id == entry.agent_id)
        {
            self.selected = index;
        }
        self.sync_selected_agent_options();

        self.apply_quick_start_runtime_selection(&entry);
        self.apply_saved_model(entry.model.as_deref());
        self.apply_restored_reasoning(entry.reasoning);
        self.skip_permissions = entry.skip_permissions;
        self.codex_fast_mode = self.restored_fast_mode(&entry.agent_id, entry.codex_fast_mode);
        self.codex_speed = entry.codex_speed;

        match selected_action {
            QuickStartAction::ReuseEntry { .. } => {
                if let Some(window_id) = entry.live_window_id {
                    self.completion = Some(LaunchWizardCompletion::FocusWindow { window_id });
                } else if let Some(resume_session_id) = entry.resume_session_id {
                    self.mode = "resume".to_string();
                    self.resume_session_id = Some(resume_session_id);
                    self.finish_launch_request();
                } else {
                    self.error = Some("No saved session is available".to_string());
                }
            }
            QuickStartAction::StartNewEntry { .. } => {
                self.mode = "normal".to_string();
                self.resume_session_id = None;
                self.finish_launch_request();
            }
            QuickStartAction::FocusExistingSession | QuickStartAction::ChooseDifferent => {}
        }
    }
}

#[cfg(test)]
mod tests {

    use super::super::test_support::*;
    use super::*;

    fn grok_manual_state() -> LaunchWizardState {
        let mut agents = sample_agent_options();
        agents.push(AgentOption {
            id: "grok".to_string(),
            name: "Grok Build".to_string(),
            available: true,
            installed_version: Some("1.0.3".to_string()),
            custom_agent: None,
        });
        let mut state = LaunchWizardState::open_with(
            context(branch("feature/grok"), "feature/grok"),
            agents,
            Vec::new(),
        );
        state.set_agent_id("grok");
        state
    }

    #[test]
    fn open_local_branch_without_quick_start_starts_at_branch_action() {
        let state = LaunchWizardState::open_with(
            context(branch("feature/gui"), "feature/gui"),
            sample_agent_options(),
            Vec::new(),
        );

        assert_eq!(state.step, LaunchWizardStep::BranchAction);
        assert_eq!(state.branch_name, "feature/gui");
        assert!(!state.is_new_branch);
    }

    #[test]
    fn set_initial_prompt_records_intake_text() {
        // SPEC-2359 US-80: the optional Start Work intake prompt is captured on
        // the wizard state so it can drive the duplicate-work advisory.
        let mut state = LaunchWizardState::open_with(
            context(branch("feature/gui"), "feature/gui"),
            sample_agent_options(),
            Vec::new(),
        );
        assert_eq!(state.initial_prompt, "");
        state.apply(LaunchWizardAction::SetInitialPrompt {
            value: "fix login auth bug".to_string(),
        });
        assert_eq!(state.initial_prompt, "fix login auth bug");
    }

    #[test]
    fn initial_prompt_is_skippable_and_does_not_block_completion() {
        // SPEC-2359 US-81: leaving the prompt blank must not affect the rest of
        // the launch flow (backward compatible).
        let mut state = LaunchWizardState::open_with(
            context(branch("feature/gui"), "feature/gui"),
            sample_agent_options(),
            Vec::new(),
        );
        state.apply(LaunchWizardAction::SetInitialPrompt {
            value: String::new(),
        });
        assert_eq!(state.initial_prompt, "");
        assert_eq!(state.branch_name, "feature/gui");
    }

    #[test]
    fn open_with_quick_start_prefers_quick_start_step() {
        let state = LaunchWizardState::open_with(
            context(branch("feature/gui"), "feature/gui"),
            sample_agent_options(),
            vec![QuickStartEntry {
                session_id: "gwt-session-1".to_string(),
                linked_issue_number: None,
                agent_id: "codex".to_string(),
                tool_label: "Codex".to_string(),
                model: Some("gpt-6-luna".to_string()),
                reasoning: Some("high".to_string()),
                resume_session_id: Some("resume-1".to_string()),
                live_window_id: None,
                skip_permissions: true,
                codex_fast_mode: true,
                codex_speed: Default::default(),
                runtime_target: gwt_agent::LaunchRuntimeTarget::Host,
                docker_service: None,
                docker_lifecycle_intent: gwt_agent::DockerLifecycleIntent::Connect,
            }],
        );

        assert_eq!(state.step, LaunchWizardStep::QuickStart);
    }

    #[test]
    fn grok_build_model_accepts_arbitrary_free_text_and_blank_default() {
        // SPEC-1921 T483: Grok's model catalog is owned by the CLI/config, so
        // the wizard must not validate the launch value against a fixed list.
        let mut state = grok_manual_state();

        state.set_model("grok-4.20-beta");
        assert_eq!(state.model, "grok-4.20-beta");
        assert!(state.error.is_none());

        state.set_model("");
        assert_eq!(state.model, "");
        assert!(state.error.is_none());
    }

    #[test]
    fn grok_build_reasoning_accepts_common_effort_values_for_launch() {
        let mut state = grok_manual_state();

        for effort in [
            "auto", "none", "minimal", "low", "medium", "high", "xhigh", "max",
        ] {
            state.set_reasoning(effort);
            assert_eq!(state.reasoning, effort);
            assert_eq!(
                state.reasoning_level_for_launch(),
                (effort != "auto").then_some(effort)
            );
            assert!(state.error.is_none());
        }
    }

    #[test]
    fn grok_build_quick_start_preserves_saved_model_and_effort() {
        let mut agents = sample_agent_options();
        agents.push(AgentOption {
            id: "grok".to_string(),
            name: "Grok Build".to_string(),
            available: true,
            installed_version: Some("1.0.3".to_string()),
            custom_agent: None,
        });
        let mut state = LaunchWizardState::open_with(
            context(branch("feature/grok"), "feature/grok"),
            agents,
            vec![QuickStartEntry {
                session_id: "gwt-session-grok".to_string(),
                linked_issue_number: None,
                agent_id: "grok".to_string(),
                tool_label: "Grok Build".to_string(),
                model: Some("grok-4.20-beta".to_string()),
                reasoning: Some("provider-experimental".to_string()),
                resume_session_id: Some("saved".to_string()),
                live_window_id: None,
                skip_permissions: false,
                codex_fast_mode: false,
                codex_speed: Default::default(),
                runtime_target: gwt_agent::LaunchRuntimeTarget::Host,
                docker_service: None,
                docker_lifecycle_intent: gwt_agent::DockerLifecycleIntent::Connect,
            }],
        );

        state.apply(LaunchWizardAction::ApplyQuickStart {
            index: 0,
            mode: QuickStartLaunchMode::Resume,
        });

        assert_eq!(state.model, "grok-4.20-beta");
        assert_eq!(state.reasoning, "provider-experimental");
        assert!(state.view().reasoning_options.iter().any(|option| {
            option.value == "provider-experimental" && option.label == "provider-experimental"
        }));
        match state.completion.as_ref() {
            Some(LaunchWizardCompletion::Launch(request)) => match request.as_ref() {
                LaunchWizardLaunchRequest::Agent(config) => {
                    assert_eq!(config.model.as_deref(), Some("grok-4.20-beta"));
                    assert_eq!(
                        config.reasoning_level.as_deref(),
                        Some("provider-experimental")
                    );
                    assert!(config
                        .args
                        .windows(2)
                        .any(|pair| pair[0] == "--model" && pair[1] == "grok-4.20-beta"));
                    assert!(config.args.windows(2).any(|pair| {
                        pair[0] == "--effort" && pair[1] == "provider-experimental"
                    }));
                }
                other => panic!("expected agent launch request, got {other:?}"),
            },
            other => panic!("expected launch completion, got {other:?}"),
        }
    }

    #[test]
    fn grok_build_quick_start_without_saved_tuning_uses_cli_defaults() {
        let mut agents = sample_agent_options();
        agents.push(AgentOption {
            id: "grok".to_string(),
            name: "Grok Build".to_string(),
            available: true,
            installed_version: Some("1.0.3".to_string()),
            custom_agent: None,
        });
        let mut state = LaunchWizardState::open_with(
            context(branch("feature/grok"), "feature/grok"),
            agents,
            vec![QuickStartEntry {
                session_id: "gwt-session-grok-default".to_string(),
                linked_issue_number: None,
                agent_id: "grok".to_string(),
                tool_label: "Grok Build".to_string(),
                model: None,
                reasoning: None,
                resume_session_id: Some("saved".to_string()),
                live_window_id: None,
                skip_permissions: false,
                codex_fast_mode: false,
                codex_speed: Default::default(),
                runtime_target: gwt_agent::LaunchRuntimeTarget::Host,
                docker_service: None,
                docker_lifecycle_intent: gwt_agent::DockerLifecycleIntent::Connect,
            }],
        );
        state.set_agent_id("codex");
        state.set_model("gpt-6-luna");
        state.set_reasoning("high");

        state.apply(LaunchWizardAction::ApplyQuickStart {
            index: 0,
            mode: QuickStartLaunchMode::Resume,
        });

        assert_eq!(state.model, "");
        assert_eq!(state.reasoning, "auto");
        match state.completion.as_ref() {
            Some(LaunchWizardCompletion::Launch(request)) => match request.as_ref() {
                LaunchWizardLaunchRequest::Agent(config) => {
                    assert!(config.model.is_none());
                    assert_eq!(config.reasoning_level, None);
                    assert!(!config.args.iter().any(|arg| arg == "--model"));
                    assert!(!config.args.iter().any(|arg| arg == "--effort"));
                }
                other => panic!("expected agent launch request, got {other:?}"),
            },
            other => panic!("expected launch completion, got {other:?}"),
        }
    }

    fn codex_manual_state() -> LaunchWizardState {
        let mut state = LaunchWizardState::open_with(
            context(branch("feature/gui"), "feature/gui"),
            sample_agent_options(),
            Vec::new(),
        );
        state.set_agent_id("codex");
        state
    }

    #[test]
    fn explicit_codex_speed_survives_drafts_and_builds_launch_args() {
        let mut state = codex_manual_state();
        assert_eq!(state.codex_speed, gwt_agent::CodexSpeed::Off);
        state.apply(LaunchWizardAction::SetCodexSpeed {
            speed: gwt_agent::CodexSpeed::Ultrafast,
        });
        assert_eq!(state.view().codex_speed, gwt_agent::CodexSpeed::Ultrafast);
        assert!(state
            .build_launch_config()
            .unwrap()
            .args
            .iter()
            .any(|arg| arg == "service_tier=ultrafast"));
        state.apply(LaunchWizardAction::SetAgent {
            agent_id: "claude".into(),
        });
        assert!(!state.view().show_codex_speed);
        state.apply(LaunchWizardAction::SetAgent {
            agent_id: "codex".into(),
        });
        assert_eq!(state.codex_speed, gwt_agent::CodexSpeed::Ultrafast);
    }

    #[test]
    fn a_new_launch_starts_on_the_model_of_the_work_and_offers_no_choice() {
        let mut state = LaunchWizardState::open_with_previous_profile(
            context(branch("feature/gui"), "feature/gui"),
            sample_agent_options(),
            Vec::new(),
            Some(LaunchWizardPreviousProfile {
                agent_id: "claude".to_string(),
                model: Some("haiku".to_string()),
                reasoning: Some("high".to_string()),
                session_mode: gwt_agent::SessionMode::Normal,
                skip_permissions: true,
                fast_mode: true,
                codex_speed: Default::default(),
                runtime_target: gwt_agent::LaunchRuntimeTarget::Host,
                docker_service: None,
                docker_lifecycle_intent: gwt_agent::DockerLifecycleIntent::Connect,
                windows_shell: None,
                hermes: Default::default(),
            }),
        );
        state.apply(LaunchWizardAction::UseStartMethod {
            method: LaunchWizardStartMethodKind::ConfigureAndStart,
        });

        let view = state.view();
        assert!(view.model_is_chosen);
        assert_eq!(view.selected_model, "opus");
        assert_eq!(view.selected_reasoning, "medium");
        assert!(!view.show_reasoning && !view.show_fast_mode);
        assert_eq!(view.model_fallback_notice, None);
        let config = state.build_launch_config().expect("launch config");
        assert_eq!(config.model.as_deref(), Some("opus"));
        assert!(!config.fast_mode, "Fast mode costs usage credits");
        assert!(config.skip_permissions, "other saved settings stay");

        // Editing a saved profile is not a launch and keeps what it holds.
        state.use_profile_launch_preferences();
        assert!(!state.view().model_is_chosen);
    }

    #[test]
    fn holder_decision_actions_fail_closed_in_state_without_runtime_handling() {
        let actions = [
            LaunchWizardAction::StopAndStartSuccessor {
                fingerprint: "repo:/tmp/gwt:work/issue-3547".to_string(),
                window_id: "tab-1:successor".to_string(),
            },
            LaunchWizardAction::MoveExistingPane {
                fingerprint: "repo:/tmp/gwt:work/issue-3547".to_string(),
                window_id: "tab-1:destination".to_string(),
            },
        ];

        for action in actions {
            let mut state = codex_manual_state();
            let original_step = state.step;

            state.apply(action);

            assert!(state.completion.is_none());
            assert_eq!(state.step, original_step);
            assert_eq!(
                state.error.as_deref(),
                Some("Holder decision requires runtime handling")
            );
        }
    }

    #[test]
    fn holder_decision_blocks_legacy_submit_without_runtime_mutation() {
        let mut state = codex_manual_state();
        state.holder_decision = Some(LaunchWizardHolderDecisionView {
            fingerprint: "exact-holder".to_string(),
            holder_session_id: "session-holder".to_string(),
            holder_window_id: Some("tab-1::agent-holder".to_string()),
            holder_summary: "Codex · work/issue-3547".to_string(),
            stop_available: true,
            stop_unavailable_reason: None,
            move_available: true,
            move_unavailable_reason: None,
        });

        state.apply(LaunchWizardAction::Submit);

        assert!(state.completion.is_none());
        assert_eq!(
            state.error.as_deref(),
            Some("Resolve the current holder before launching a successor")
        );
    }

    #[test]
    fn launch_materialization_pending_rejects_cancel() {
        let mut state = codex_manual_state();
        state.mark_launch_materialization_pending("Starting successor...");

        state.apply(LaunchWizardAction::Cancel);

        assert!(state.completion.is_none());
        assert!(state.launch_materialization_pending);
        assert_eq!(
            state.launch_materialization_message.as_deref(),
            Some("Starting successor...")
        );
    }

    // SPEC-1921 US-20 / FR-123: before any explicit choice the reasoning stop
    // follows the selected model's default (gpt-6.1-sol/gpt-5.6-sol=Low).
    #[test]
    fn codex_initial_reasoning_follows_model_default() {
        let mut state = codex_manual_state();
        assert_eq!(state.model, "gpt-6.1-sol");
        assert_eq!(state.reasoning, "low");

        state.set_model("gpt-5.6-sol");
        assert_eq!(state.reasoning, "low");
        state.set_model("gpt-6-sol");
        assert_eq!(state.reasoning, "medium");
        state.set_model("gpt-6-luna");
        assert_eq!(state.reasoning, "medium");
        state.set_model("gpt-5.6-terra");
        assert_eq!(state.reasoning, "medium");
    }

    // Issue #4795 AC-1/2: `gpt-6.1-sol` heads the 2026-09-30 Codex snapshot, so a
    // wizard without a saved Codex profile selects it — and its effort default
    // — with no explicit choice, and reports no fallback.
    #[test]
    fn codex_default_model_is_the_new_6_1_sol_row() {
        let state = codex_manual_state();
        let view = state.view();

        assert_eq!(state.model, "gpt-6.1-sol");
        assert_eq!(view.selected_model, "gpt-6.1-sol");
        assert_eq!(
            view.model_options
                .first()
                .map(|option| option.value.as_str()),
            Some("gpt-6.1-sol"),
            "the default row must lead the Codex picker"
        );
        assert!(
            view.model_fallback_notice.is_none(),
            "a fresh wizard has nothing to fall back from"
        );
    }

    // Issue #6933 AC-3: restoration must not replace a saved Codex model.
    #[test]
    fn previous_codex_profile_with_retired_model_is_preserved_with_notice() {
        let retired = "gpt-5.5";
        let previous = LaunchWizardPreviousProfile {
            agent_id: "codex".to_string(),
            model: Some(retired.to_string()),
            reasoning: Some("high".into()),
            session_mode: gwt_agent::SessionMode::Normal,
            skip_permissions: false,
            fast_mode: false,
            codex_speed: Default::default(),
            runtime_target: gwt_agent::LaunchRuntimeTarget::Host,
            docker_service: None,
            docker_lifecycle_intent: gwt_agent::DockerLifecycleIntent::Connect,
            windows_shell: None,
            hermes: Default::default(),
        };
        let mut state = LaunchWizardState::open_with_previous_profile(
            context(branch("feature/gui"), "feature/gui"),
            sample_agent_options(),
            Vec::new(),
            Some(previous),
        );
        let view = state.view();
        assert_eq!(view.selected_model, retired);
        assert_eq!(view.selected_reasoning, "high");
        let notice = view
            .model_fallback_notice
            .as_deref()
            .expect("visible notice");
        assert!(
            notice.contains(retired) && notice.contains("kept"),
            "{notice}"
        );
        assert_eq!(
            state.build_launch_config().unwrap().model.as_deref(),
            Some(retired)
        );
        state.sync_selected_agent_options();
        assert_eq!(
            state.model, retired,
            "refresh must preserve the saved model"
        );
        state.set_model("gpt-6.1-sol");
        assert!(state.view().model_fallback_notice.is_none());
    }

    // A saved Codex profile without a model must not launch Codex with the
    // model name of the agent that was selected before it.
    #[test]
    fn codex_profile_without_model_does_not_inherit_the_previous_agents_model() {
        let profile = |agent_id: &str, model: Option<&str>| LaunchWizardPreviousProfile {
            agent_id: agent_id.to_string(),
            model: model.map(str::to_string),
            reasoning: None,
            session_mode: gwt_agent::SessionMode::Normal,
            skip_permissions: false,
            fast_mode: false,
            codex_speed: Default::default(),
            runtime_target: gwt_agent::LaunchRuntimeTarget::Host,
            docker_service: None,
            docker_lifecycle_intent: gwt_agent::DockerLifecycleIntent::Connect,
            windows_shell: None,
            hermes: Default::default(),
        };
        let mut state = LaunchWizardState::open_with_previous_profiles(
            context(branch("feature/gui"), "feature/gui"),
            sample_agent_options(),
            Vec::new(),
            LaunchWizardPreviousProfiles {
                default_agent_id: Some("claude".to_string()),
                by_agent: HashMap::from([
                    ("claude".to_string(), profile("claude", Some("opus"))),
                    ("codex".to_string(), profile("codex", None)),
                ]),
                repo_local: None,
            },
        );
        assert_eq!(state.view().selected_model, "opus");

        state.apply(LaunchWizardAction::SetAgent {
            agent_id: "codex".to_string(),
        });

        let view = state.view();
        assert_eq!(
            Some(&view.selected_model),
            current_model_options("codex").first()
        );
        assert_eq!(view.model_fallback_notice, None);
    }

    // SPEC-1921 US-20 / FR-123: an explicit choice survives model changes when
    // supported and clamps to the target model's highest stop when it is not.
    #[test]
    fn codex_explicit_reasoning_preserved_or_clamped_on_model_change() {
        let mut state = codex_manual_state();
        state.set_model("gpt-5.6-sol");
        state.set_reasoning("ultra");

        state.set_model("gpt-5.6-luna");
        assert_eq!(state.reasoning, "max");
        state.set_model("gpt-5.6-terra");
        assert_eq!(state.reasoning, "max");
    }

    // SPEC-1921 US-20 / FR-123: switching agents and back restores the Codex
    // draft including whether the reasoning stop was an explicit choice.
    #[test]
    fn codex_agent_draft_roundtrip_keeps_explicit_reasoning() {
        let mut state = codex_manual_state();
        state.set_model("gpt-5.6-sol");
        state.set_reasoning("ultra");

        state.set_agent_id("claude");
        state.set_agent_id("codex");
        assert_eq!(state.model, "gpt-5.6-sol");
        assert_eq!(state.reasoning, "ultra");

        state.set_model("gpt-6-luna");
        assert_eq!(state.reasoning, "max");
    }

    #[test]
    fn codex_agent_draft_roundtrip_without_explicit_choice_follows_model_default() {
        let mut state = codex_manual_state();
        state.set_model("gpt-5.6-terra");
        assert_eq!(state.reasoning, "medium");

        state.set_agent_id("claude");
        state.set_agent_id("codex");
        assert_eq!(state.model, "gpt-5.6-terra");
        assert_eq!(state.reasoning, "medium");

        state.set_model("gpt-5.6-sol");
        assert_eq!(state.reasoning, "low");
    }

    // SPEC-1921 US-20 / FR-123 (PR #3270 review follow-up): a saved entry
    // without a recorded effort counts as untouched, so a stale explicit
    // selection left in wizard memory must not leak into the entry's launch —
    // the target model's default applies instead of a clamped stale value.
    #[test]
    fn quick_start_entry_without_saved_reasoning_uses_model_default() {
        let mut state = LaunchWizardState::open_with(
            context(branch("feature/gui"), "feature/gui"),
            sample_agent_options(),
            vec![QuickStartEntry {
                session_id: "gwt-session-1".to_string(),
                linked_issue_number: None,
                agent_id: "codex".to_string(),
                tool_label: "Codex".to_string(),
                model: Some("gpt-6-luna".to_string()),
                reasoning: None,
                resume_session_id: Some("saved".to_string()),
                live_window_id: None,
                skip_permissions: false,
                codex_fast_mode: false,
                codex_speed: Default::default(),
                runtime_target: gwt_agent::LaunchRuntimeTarget::Host,
                docker_service: None,
                docker_lifecycle_intent: gwt_agent::DockerLifecycleIntent::Connect,
            }],
        );
        // Leave a stale explicit selection in wizard memory first.
        state.set_agent_id("codex");
        state.set_model("gpt-5.6-sol");
        state.set_reasoning("ultra");

        state.apply(LaunchWizardAction::ApplyQuickStart {
            index: 0,
            mode: QuickStartLaunchMode::Resume,
        });

        assert_eq!(state.model, "gpt-6-luna");
        assert_eq!(state.reasoning, "medium");
        match state.completion.as_ref() {
            Some(LaunchWizardCompletion::Launch(config)) => match config.as_ref() {
                LaunchWizardLaunchRequest::Agent(config) => {
                    assert_eq!(config.reasoning_level.as_deref(), Some("medium"));
                }
                other => panic!("expected agent launch request, got {other:?}"),
            },
            other => panic!("expected launch completion, got {other:?}"),
        }
    }

    // SPEC-1921 US-20 / FR-123 + SC-029: a stale Quick Start model/effort pair
    // is normalized before launch, so an unsupported saved stop clamps to the
    // target model's highest stop instead of reaching the launch request.
    #[test]
    fn quick_start_of_a_new_session_starts_on_the_model_of_the_work() {
        let mut state = LaunchWizardState::open_with(
            context(branch("feature/gui"), "feature/gui"),
            sample_agent_options(),
            vec![QuickStartEntry {
                session_id: "gwt-session-1".to_string(),
                linked_issue_number: None,
                agent_id: "codex".to_string(),
                tool_label: "Codex".to_string(),
                model: Some("gpt-6-luna".to_string()),
                reasoning: Some("ultra".to_string()),
                resume_session_id: None,
                live_window_id: None,
                skip_permissions: false,
                codex_fast_mode: false,
                codex_speed: Default::default(),
                runtime_target: gwt_agent::LaunchRuntimeTarget::Host,
                docker_service: None,
                docker_lifecycle_intent: gwt_agent::DockerLifecycleIntent::Connect,
            }],
        );

        state.apply(LaunchWizardAction::ApplyQuickStart {
            index: 0,
            mode: QuickStartLaunchMode::StartNew,
        });

        match state.completion.as_ref() {
            Some(LaunchWizardCompletion::Launch(config)) => match config.as_ref() {
                LaunchWizardLaunchRequest::Agent(config) => {
                    // New work starts at its own reasoning (Issue #9052).
                    assert_eq!(config.model.as_deref(), Some("gpt-6.1-sol"));
                    assert_eq!(config.reasoning_level.as_deref(), Some("medium"));
                }
                other => panic!("expected agent launch request, got {other:?}"),
            },
            other => panic!("expected launch completion, got {other:?}"),
        }
    }

    // Issue #3863 AC-7: selecting Hermes restores the Hermes-specific values
    // from the previous Hermes profile alongside model / version / mode.
    #[test]
    fn previous_hermes_profile_restores_hermes_options_on_agent_select() {
        let previous = LaunchWizardPreviousProfile {
            agent_id: "hermes".to_string(),
            model: Some("qwen3.5".to_string()),
            reasoning: None,
            session_mode: gwt_agent::SessionMode::Normal,
            skip_permissions: false,
            fast_mode: false,
            codex_speed: Default::default(),
            runtime_target: gwt_agent::LaunchRuntimeTarget::Host,
            docker_service: None,
            docker_lifecycle_intent: gwt_agent::DockerLifecycleIntent::Connect,
            windows_shell: None,
            hermes: HermesLaunchPreferences {
                provider: Some("ollama-launch".to_string()),
                profile: Some("concise".to_string()),
                toolsets: Some("terminal,web".to_string()),
                skills: Some("github".to_string()),
                max_turns: Some("40".to_string()),
            },
        };
        let mut options = sample_agent_options();
        options.push(AgentOption {
            id: "hermes".to_string(),
            name: "Hermes Agent".to_string(),
            available: true,
            installed_version: Some("1.0.0".to_string()),
            custom_agent: None,
        });
        let mut state = LaunchWizardState::open_with_previous_profiles(
            context(branch("feature/gui"), "feature/gui"),
            options,
            Vec::new(),
            LaunchWizardPreviousProfiles::from_profile(Some(previous)),
        );
        state.mark_runtime_context_unresolved();
        state.apply(LaunchWizardAction::UseStartMethod {
            method: LaunchWizardStartMethodKind::ConfigureAndStart,
        });
        state.apply(LaunchWizardAction::SetAgent {
            agent_id: "hermes".to_string(),
        });

        let view = state.view();
        assert_eq!(view.selected_model, "qwen3.5");
        assert_eq!(view.hermes_provider, "ollama-launch");
        assert_eq!(view.hermes_profile, "concise");
        assert_eq!(view.hermes_toolsets, "terminal,web");
        assert_eq!(view.hermes_skills, "github");
        assert_eq!(view.hermes_max_turns, "40");
        // Safe mode disables gwt hooks, so it is a deliberate per-launch
        // choice and is never restored.
        assert!(!view.hermes_safe_mode);
    }

    // SPEC-1921 US-20 / FR-123 + SC-029: saved-profile restore uses the same
    // normalization, so Start with last settings never launches an invalid
    // model/effort pair.
    #[test]
    fn previous_profile_with_unsupported_codex_reasoning_clamps_before_launch() {
        let previous = LaunchWizardPreviousProfile {
            agent_id: "codex".to_string(),
            model: Some("gpt-6-luna".to_string()),
            reasoning: Some("ultra".to_string()),
            session_mode: gwt_agent::SessionMode::Normal,
            skip_permissions: false,
            fast_mode: false,
            codex_speed: Default::default(),
            runtime_target: gwt_agent::LaunchRuntimeTarget::Host,
            docker_service: None,
            docker_lifecycle_intent: gwt_agent::DockerLifecycleIntent::Connect,
            windows_shell: None,
            hermes: Default::default(),
        };
        let mut state = LaunchWizardState::open_start_work_with_previous_profile(
            context(branch("origin/develop"), "work/20260710-0900"),
            "origin/develop".to_string(),
            sample_agent_options(),
            Vec::new(),
            Some(previous),
        );

        assert_eq!(state.reasoning, "max");

        state.apply(LaunchWizardAction::UseStartMethod {
            method: LaunchWizardStartMethodKind::StartWithLastSettings,
        });

        match state.completion.as_ref() {
            Some(LaunchWizardCompletion::Launch(config)) => match config.as_ref() {
                LaunchWizardLaunchRequest::Agent(config) => {
                    // New work starts at its own reasoning (Issue #9052).
                    assert_eq!(config.reasoning_level.as_deref(), Some("medium"));
                }
                other => panic!("expected agent launch request, got {other:?}"),
            },
            other => panic!("expected launch completion, got {other:?}"),
        }
    }

    #[test]
    fn branch_action_create_new_from_selected_sets_base_branch() {
        let mut state = LaunchWizardState::open_with(
            context(branch("feature/gui"), "feature/gui"),
            sample_agent_options(),
            Vec::new(),
        );

        state.apply(LaunchWizardAction::Select { index: 1 });

        assert_eq!(state.step, LaunchWizardStep::BranchTypeSelect);
        assert!(state.is_new_branch);
        assert_eq!(state.base_branch_name.as_deref(), Some("feature/gui"));
    }

    fn create_new_with_prefix(state: &mut LaunchWizardState, prefix: &str) {
        state.apply(LaunchWizardAction::SetBranchMode { create_new: true });
        state.apply(LaunchWizardAction::SetBranchType {
            prefix: prefix.to_string(),
        });
    }

    #[test]
    fn branch_seed_uses_issue_kind_when_create_new_then_feature_prefix() {
        let mut state = LaunchWizardState::open_with(
            context_with_linked_issue(branch("develop"), "develop", LinkedIssueKind::Issue, 42),
            sample_agent_options(),
            Vec::new(),
        );
        create_new_with_prefix(&mut state, "feature/");
        assert_eq!(state.branch_name, "feature/issue-42");
    }

    #[test]
    fn branch_seed_uses_issue_suffix_for_spec_compat_kind_when_create_new_then_feature_prefix() {
        let mut state = LaunchWizardState::open_with(
            context_with_linked_issue(branch("develop"), "develop", LinkedIssueKind::Spec, 2014),
            sample_agent_options(),
            Vec::new(),
        );
        create_new_with_prefix(&mut state, "feature/");
        assert_eq!(state.branch_name, "feature/issue-2014");
    }

    #[test]
    fn branch_seed_uses_issue_kind_when_alternative_prefix_selected() {
        let mut state = LaunchWizardState::open_with(
            context_with_linked_issue(branch("develop"), "develop", LinkedIssueKind::Issue, 10),
            sample_agent_options(),
            Vec::new(),
        );
        create_new_with_prefix(&mut state, "bugfix/");
        assert_eq!(state.branch_name, "bugfix/issue-10");
    }

    #[test]
    fn branch_seed_omits_when_no_linked_issue_kind() {
        let mut state = LaunchWizardState::open_with(
            context(branch("develop"), "develop"),
            sample_agent_options(),
            Vec::new(),
        );
        create_new_with_prefix(&mut state, "feature/");
        assert_eq!(state.branch_name, "feature/");
    }

    #[test]
    fn branch_seed_respects_user_edit_when_prefix_changes() {
        let mut state = LaunchWizardState::open_with(
            context_with_linked_issue(branch("develop"), "develop", LinkedIssueKind::Issue, 42),
            sample_agent_options(),
            Vec::new(),
        );
        create_new_with_prefix(&mut state, "feature/");
        state.apply(LaunchWizardAction::SetBranchName {
            value: "feature/custom-name".to_string(),
        });
        state.apply(LaunchWizardAction::SetBranchType {
            prefix: "bugfix/".to_string(),
        });
        assert_eq!(state.branch_name, "bugfix/custom-name");
    }

    #[test]
    fn branch_seed_uses_issue_suffix_for_spec_compatibility_kind() {
        let ctx =
            context_with_linked_issue(branch("develop"), "develop", LinkedIssueKind::Spec, 2014);
        let suffix = ctx
            .linked_issue_branch_suffix()
            .expect("linked issue branch suffix");
        assert_eq!(suffix, "issue-2014");
    }

    #[test]
    fn branch_seed_create_new_then_default_prefix_seeds_branch_name() {
        let mut state = LaunchWizardState::open_with(
            context_with_linked_issue(branch("develop"), "develop", LinkedIssueKind::Issue, 7),
            sample_agent_options(),
            Vec::new(),
        );
        state.apply(LaunchWizardAction::SetBranchMode { create_new: true });
        assert_eq!(state.branch_name, "feature/issue-7");
    }

    // SPEC-2014 2026-05-18 amendment FR-E / SC-D:
    // Switching to a picker-unsupported agent while Resume is selected must
    // downgrade to Continue and clear any stale resume_session_id.
    #[test]
    fn normalize_execution_mode_downgrades_resume_when_switching_to_opencode() {
        let mut state = LaunchWizardState::open_with(
            context(branch("feature/gui"), "feature/gui"),
            sample_agent_options(),
            Vec::new(),
        );
        state.agent_id = "claude".to_string();
        state.mode = "resume".to_string();
        state.resume_session_id = Some("stale-id".to_string());

        // Sanity: Claude keeps Resume.
        state.normalize_execution_mode();
        assert_eq!(state.mode, "resume");

        // Switch to OpenCode → Resume downgrades to Continue.
        state.agent_id = "opencode".to_string();
        state.normalize_execution_mode();
        assert_eq!(state.mode, "continue");
        assert!(state.resume_session_id.is_none());
    }

    #[test]
    fn open_with_previous_profile_restores_agent_preferences_without_reusing_branch() {
        let mut ctx = context(branch("feature/current"), "feature/current");
        ctx.docker_context = Some(DockerWizardContext {
            services: vec!["api".to_string(), "gwt".to_string()],
            suggested_service: Some("api".to_string()),
        });
        ctx.docker_service_status = gwt_docker::ComposeServiceStatus::Running;
        let state = LaunchWizardState::open_with_previous_profile(
            ctx,
            sample_agent_options(),
            Vec::new(),
            Some(LaunchWizardPreviousProfile {
                agent_id: "codex".to_string(),
                model: Some("gpt-6-astra".to_string()),
                reasoning: Some("high".to_string()),
                session_mode: gwt_agent::SessionMode::Continue,
                skip_permissions: false,
                fast_mode: true,
                codex_speed: Default::default(),
                runtime_target: gwt_agent::LaunchRuntimeTarget::Docker,
                docker_service: Some("gwt".to_string()),
                docker_lifecycle_intent: gwt_agent::DockerLifecycleIntent::Restart,
                windows_shell: None,
                hermes: Default::default(),
            }),
        );

        let view = state.view();
        assert_eq!(view.branch_name, "feature/current");
        assert_eq!(view.selected_agent_id, "codex");
        // Issue #4795 AC-5: a new default must not replace a saved Astra choice.
        assert_eq!(view.selected_model, "gpt-6-astra");
        assert!(view.model_fallback_notice.is_none());
        assert_eq!(view.selected_reasoning, "high");
        assert_eq!(view.selected_execution_mode, "continue");
        assert_eq!(view.selected_runtime_target, "docker");
        // SPEC-2014 FR-034: saved docker_service が現 context にあれば saved を採用する。
        assert_eq!(view.selected_docker_service.as_deref(), Some("gwt"));
        assert_eq!(view.selected_docker_lifecycle, "restart");
        assert!(
            !state.skip_permissions,
            "the legacy preference remains stored"
        );
        assert!(view.skip_permissions);
        // L2 exposes the fixed values without launch-choice controls.
        assert!(!view.show_skip_permissions);
        assert!(!view.fast_mode);

        let config = state.build_launch_config().expect("launch config");
        assert_eq!(config.branch.as_deref(), Some("feature/current"));
        assert_eq!(config.model.as_deref(), Some("gpt-6-astra"));
        assert_eq!(config.reasoning_level.as_deref(), Some("high"));
        assert_eq!(config.session_mode, gwt_agent::SessionMode::Continue);
        assert!(
            config.skip_permissions,
            "a Continue launch must carry the inherited Skip Permissions preference"
        );
        assert!(config.resume_session_id.is_none());
        assert_eq!(config.linked_issue_number, None);
    }

    #[test]
    fn apply_hydration_preserves_repo_local_host_preference_when_docker_context_appears() {
        // CodeRabbit PR #2661 B2: open_loading -> hydration の途中で apply_hydration が
        // raw Docker context のみで runtime_target を上書きしないこと。
        let initial_ctx = context(branch("feature/current"), "feature/current");
        let mut state = LaunchWizardState::open_with_previous_profile(
            initial_ctx,
            sample_agent_options(),
            Vec::new(),
            Some(LaunchWizardPreviousProfile {
                agent_id: "codex".to_string(),
                model: None,
                reasoning: None,
                session_mode: gwt_agent::SessionMode::Normal,
                skip_permissions: false,
                fast_mode: false,
                codex_speed: Default::default(),
                runtime_target: gwt_agent::LaunchRuntimeTarget::Host,
                docker_service: None,
                docker_lifecycle_intent: gwt_agent::DockerLifecycleIntent::Connect,
                windows_shell: None,
                hermes: Default::default(),
            }),
        );
        assert_eq!(state.view().selected_runtime_target, "host");
        state.apply_hydration(LaunchWizardHydration {
            selected_branch: None,
            normalized_branch_name: "feature/current".to_string(),
            worktree_path: None,
            quick_start_root: PathBuf::from("/tmp/quick_start_root"),
            docker_context: Some(DockerWizardContext {
                services: vec!["api".to_string()],
                suggested_service: Some("api".to_string()),
            }),
            docker_service_status: gwt_docker::ComposeServiceStatus::Running,
            agent_options: sample_agent_options(),
            quick_start_entries: Vec::new(),
            previous_profiles: None,
            open_branch_candidates: Vec::new(),
        });
        let view = state.view();
        assert_eq!(view.selected_runtime_target, "host");
        assert!(view.selected_docker_service.is_none());
    }

    #[test]
    fn previous_profile_docker_service_falls_back_to_first_service_when_no_suggestion() {
        // CodeRabbit PR #2661 B3: saved docker_service が stale で context に
        // suggested_service が無い場合、services の最初の要素を採用する。
        let mut ctx = context(branch("feature/current"), "feature/current");
        ctx.docker_context = Some(DockerWizardContext {
            services: vec!["only".to_string()],
            suggested_service: None,
        });
        ctx.docker_service_status = gwt_docker::ComposeServiceStatus::Running;
        let state = LaunchWizardState::open_with_previous_profile(
            ctx,
            sample_agent_options(),
            Vec::new(),
            Some(LaunchWizardPreviousProfile {
                agent_id: "codex".to_string(),
                model: None,
                reasoning: None,
                session_mode: gwt_agent::SessionMode::Normal,
                skip_permissions: false,
                fast_mode: false,
                codex_speed: Default::default(),
                runtime_target: gwt_agent::LaunchRuntimeTarget::Docker,
                docker_service: Some("missing".to_string()),
                docker_lifecycle_intent: gwt_agent::DockerLifecycleIntent::Restart,
                windows_shell: None,
                hermes: Default::default(),
            }),
        );

        let view = state.view();
        assert_eq!(view.selected_runtime_target, "docker");
        assert_eq!(view.selected_docker_service.as_deref(), Some("only"));
    }

    #[test]
    fn previous_profile_runtime_target_restores_host_with_docker_context_available() {
        // SPEC-2014 SC-018: saved=Host のとき、Docker context が検出されていても Host を初期値にする。
        let mut ctx = context(branch("feature/current"), "feature/current");
        ctx.docker_context = Some(DockerWizardContext {
            services: vec!["api".to_string(), "gwt".to_string()],
            suggested_service: Some("api".to_string()),
        });
        ctx.docker_service_status = gwt_docker::ComposeServiceStatus::Running;
        let state = LaunchWizardState::open_with_previous_profile(
            ctx,
            sample_agent_options(),
            Vec::new(),
            Some(LaunchWizardPreviousProfile {
                agent_id: "codex".to_string(),
                model: Some("gpt-6-luna".to_string()),
                reasoning: Some("high".to_string()),
                session_mode: gwt_agent::SessionMode::Normal,
                skip_permissions: false,
                fast_mode: false,
                codex_speed: Default::default(),
                runtime_target: gwt_agent::LaunchRuntimeTarget::Host,
                docker_service: None,
                docker_lifecycle_intent: gwt_agent::DockerLifecycleIntent::Connect,
                windows_shell: None,
                hermes: Default::default(),
            }),
        );

        let view = state.view();
        assert_eq!(view.selected_runtime_target, "host");
        assert!(!view.show_docker_service);
        assert!(!view.show_docker_lifecycle);
    }

    #[test]
    fn previous_profile_docker_service_and_lifecycle_restore_when_service_present_in_current_context(
    ) {
        // SPEC-2014 SC-019: saved=Docker + saved docker_service が現在 context にあれば、
        // runtime_target / docker_service / docker_lifecycle_intent を session の値で復元する。
        let mut ctx = context(branch("feature/current"), "feature/current");
        ctx.docker_context = Some(DockerWizardContext {
            services: vec!["api".to_string(), "worker".to_string()],
            suggested_service: Some("api".to_string()),
        });
        ctx.docker_service_status = gwt_docker::ComposeServiceStatus::Running;
        let state = LaunchWizardState::open_with_previous_profile(
            ctx,
            sample_agent_options(),
            Vec::new(),
            Some(LaunchWizardPreviousProfile {
                agent_id: "codex".to_string(),
                model: Some("gpt-6-luna".to_string()),
                reasoning: Some("high".to_string()),
                session_mode: gwt_agent::SessionMode::Normal,
                skip_permissions: false,
                fast_mode: false,
                codex_speed: Default::default(),
                runtime_target: gwt_agent::LaunchRuntimeTarget::Docker,
                docker_service: Some("worker".to_string()),
                docker_lifecycle_intent: gwt_agent::DockerLifecycleIntent::Restart,
                windows_shell: None,
                hermes: Default::default(),
            }),
        );

        let view = state.view();
        assert_eq!(view.selected_runtime_target, "docker");
        assert_eq!(view.selected_docker_service.as_deref(), Some("worker"));
        assert_eq!(view.selected_docker_lifecycle, "restart");
    }

    #[test]
    fn start_work_mode_skips_branch_steps_and_hides_branch_controls() {
        let state = LaunchWizardState::open_start_work_with_previous_profile(
            context(branch("origin/main"), "work/20260504-1234"),
            "origin/main".to_string(),
            sample_agent_options(),
            Vec::new(),
            None,
        );

        let view = state.view();

        assert_eq!(state.step, LaunchWizardStep::LaunchTarget);
        assert_eq!(view.title, "Start Work");
        assert_eq!(view.mode, LaunchWizardMode::StartWork);
        assert!(!view.show_branch_controls);
        assert_eq!(view.branch_name, "work/20260504-1234");
        assert!(
            !view
                .launch_summary
                .iter()
                .any(|item| item.label == "Branch"),
            "Start Work should not surface the generated work branch as primary UI"
        );
        assert!(state.is_new_branch);
        assert_eq!(state.base_branch_name.as_deref(), Some("origin/main"));
    }

    #[test]
    fn start_work_launch_config_materializes_reserved_work_branch() {
        let state = LaunchWizardState::open_start_work_with_previous_profile(
            context(branch("origin/develop"), "work/20260504-1234"),
            "origin/develop".to_string(),
            sample_agent_options(),
            Vec::new(),
            None,
        );

        let config = state.build_launch_config().expect("launch config");

        assert_eq!(config.branch.as_deref(), Some("work/20260504-1234"));
        assert_eq!(config.base_branch.as_deref(), Some("origin/develop"));
        assert!(
            config.working_dir.is_none(),
            "Start Work must defer worktree materialization until launch confirmation"
        );
    }

    #[test]
    fn runtime_confirmation_without_worktree_preserves_start_work_base_branch() {
        let mut state = LaunchWizardState::open_start_work_with_previous_profile(
            context(branch("origin/develop"), "work/20260504-1234"),
            "origin/develop".to_string(),
            sample_agent_options(),
            Vec::new(),
            None,
        );
        state.mark_runtime_context_unresolved();

        state.apply(LaunchWizardAction::Submit);
        assert!(matches!(
            state.completion,
            Some(LaunchWizardCompletion::ResolveRuntime(_))
        ));
        state.completion = None;
        state.apply_runtime_context(LaunchWizardHydration {
            selected_branch: None,
            normalized_branch_name: "work/20260504-1234".to_string(),
            worktree_path: None,
            quick_start_root: PathBuf::from("/tmp/repo"),
            docker_context: None,
            docker_service_status: gwt_docker::ComposeServiceStatus::NotFound,
            agent_options: sample_agent_options(),
            quick_start_entries: Vec::new(),
            previous_profiles: Some(Default::default()),
            open_branch_candidates: Vec::new(),
        });

        state.apply(LaunchWizardAction::Submit);

        assert!(matches!(
            state.completion.as_ref(),
            Some(LaunchWizardCompletion::Launch(config))
                if matches!(
                    config.as_ref(),
                    LaunchWizardLaunchRequest::Agent(config)
                        if config.branch.as_deref() == Some("work/20260504-1234")
                            && config.base_branch.as_deref() == Some("origin/develop")
                            && config.working_dir.is_none()
                )
        ));
    }

    #[test]
    fn knowledge_launch_mode_uses_issue_target_branch_and_hides_branch_controls() {
        let target_branch = knowledge_launch_target_branch_name(LinkedIssueKind::Issue, 7);
        let state = LaunchWizardState::open_knowledge_launch_with_previous_profiles(
            context_with_linked_issue(branch("develop"), &target_branch, LinkedIssueKind::Issue, 7),
            "develop".to_string(),
            sample_agent_options(),
            Vec::new(),
            LaunchWizardPreviousProfiles::default(),
        );

        let view = state.view();

        assert_eq!(state.step, LaunchWizardStep::LaunchTarget);
        assert_eq!(view.title, "Launch Agent");
        assert_eq!(view.mode, LaunchWizardMode::Knowledge);
        assert_eq!(view.branch_name, "work/issue-7");
        assert_eq!(view.branch_mode, "create_new");
        assert!(!view.show_branch_controls);
        assert!(state.is_new_branch);
        assert_eq!(state.base_branch_name.as_deref(), Some("develop"));

        let config = state.build_launch_config().expect("launch config");
        assert_eq!(config.branch.as_deref(), Some("work/issue-7"));
        assert_eq!(config.base_branch.as_deref(), Some("develop"));
        assert!(config.working_dir.is_none());
        assert_eq!(config.linked_issue_number, Some(7));
    }

    #[test]
    fn knowledge_launch_mode_uses_spec_target_branch_and_hides_linked_issue_section() {
        let target_branch = knowledge_launch_target_branch_name(LinkedIssueKind::Spec, 2014);
        let state = LaunchWizardState::open_knowledge_launch_with_previous_profiles(
            context_with_linked_issue(
                branch("develop"),
                &target_branch,
                LinkedIssueKind::Spec,
                2014,
            ),
            "develop".to_string(),
            sample_agent_options(),
            Vec::new(),
            LaunchWizardPreviousProfiles::default(),
        );

        let view = state.view();

        assert_eq!(view.mode, LaunchWizardMode::Knowledge);
        assert_eq!(view.branch_name, "work/issue-2014");
        assert_eq!(view.branch_mode, "create_new");
        assert!(!view.show_branch_controls);
        assert!(!view.show_linked_issue);

        let config = state.build_launch_config().expect("launch config");
        assert_eq!(config.branch.as_deref(), Some("work/issue-2014"));
        assert_eq!(config.base_branch.as_deref(), Some("develop"));
        assert!(config.working_dir.is_none());
        assert_eq!(config.linked_issue_number, Some(2014));
    }

    #[test]
    fn previous_profile_docker_service_falls_back_to_current_suggestion() {
        let mut ctx = context(branch("feature/current"), "feature/current");
        ctx.docker_context = Some(DockerWizardContext {
            services: vec!["api".to_string(), "worker".to_string()],
            suggested_service: Some("worker".to_string()),
        });
        ctx.docker_service_status = gwt_docker::ComposeServiceStatus::Running;
        let state = LaunchWizardState::open_with_previous_profile(
            ctx,
            sample_agent_options(),
            Vec::new(),
            Some(LaunchWizardPreviousProfile {
                agent_id: "codex".to_string(),
                model: Some("gpt-6-luna".to_string()),
                reasoning: Some("high".to_string()),
                session_mode: gwt_agent::SessionMode::Normal,
                skip_permissions: true,
                fast_mode: true,
                codex_speed: Default::default(),
                runtime_target: gwt_agent::LaunchRuntimeTarget::Docker,
                docker_service: Some("missing".to_string()),
                docker_lifecycle_intent: gwt_agent::DockerLifecycleIntent::Restart,
                windows_shell: None,
                hermes: Default::default(),
            }),
        );

        let view = state.view();
        assert_eq!(view.selected_runtime_target, "docker");
        assert_eq!(view.selected_docker_service.as_deref(), Some("worker"));
    }

    #[test]
    fn previous_profile_docker_runtime_falls_back_to_host_without_context() {
        let state = LaunchWizardState::open_with_previous_profile(
            context(branch("feature/current"), "feature/current"),
            sample_agent_options(),
            Vec::new(),
            Some(LaunchWizardPreviousProfile {
                agent_id: "codex".to_string(),
                model: Some("gpt-6-luna".to_string()),
                reasoning: Some("high".to_string()),
                session_mode: gwt_agent::SessionMode::Normal,
                skip_permissions: true,
                fast_mode: true,
                codex_speed: Default::default(),
                runtime_target: gwt_agent::LaunchRuntimeTarget::Docker,
                docker_service: Some("gwt".to_string()),
                docker_lifecycle_intent: gwt_agent::DockerLifecycleIntent::Restart,
                windows_shell: None,
                hermes: Default::default(),
            }),
        );

        let view = state.view();
        assert_eq!(view.selected_runtime_target, "host");
        assert!(view.selected_docker_service.is_none());
        assert!(!view.show_docker_lifecycle);
    }

    /// SPEC-1921 AS-1921-A: a saved profile cannot launch a built-in that is
    /// not installed. There is no package route left to start it through.
    #[test]
    fn previous_profile_for_an_uninstalled_builtin_agent_is_refused_at_launch() {
        let mut options = sample_agent_options();
        for option in &mut options {
            option.available = false;
        }
        let state = LaunchWizardState::open_with_previous_profile(
            context(branch("feature/current"), "feature/current"),
            options,
            Vec::new(),
            Some(LaunchWizardPreviousProfile {
                agent_id: "codex".to_string(),
                model: Some("gpt-6-luna".to_string()),
                reasoning: Some("high".to_string()),
                session_mode: gwt_agent::SessionMode::Normal,
                skip_permissions: true,
                fast_mode: true,
                codex_speed: Default::default(),
                runtime_target: gwt_agent::LaunchRuntimeTarget::Host,
                docker_service: None,
                docker_lifecycle_intent: gwt_agent::DockerLifecycleIntent::Connect,
                windows_shell: None,
                hermes: Default::default(),
            }),
        );

        assert_eq!(state.view().selected_agent_id, "codex");
        let error = state
            .build_launch_config()
            .expect_err("an uninstalled agent has nothing to launch");
        assert!(error.contains("not installed"), "{error}");
    }

    #[test]
    fn set_agent_keeps_launch_config_on_selected_agent_when_index_is_stale() {
        let mut options = sample_agent_options();
        options
            .iter_mut()
            .find(|option| option.id == "claude")
            .expect("claude option")
            .available = false;
        let mut state = LaunchWizardState::open_with(
            context(branch("feature/current"), "feature/current"),
            options,
            Vec::new(),
        );
        state.step = LaunchWizardStep::AgentSelect;
        state.selected = 0;

        state.apply(LaunchWizardAction::SetAgent {
            agent_id: "codex".to_string(),
        });

        assert_eq!(state.error, None);
        assert_eq!(state.agent_id, "codex");
        let config = state.build_launch_config().expect("launch config");
        assert_eq!(config.agent_id, gwt_agent::AgentId::Codex);
    }

    #[test]
    fn hydration_syncs_docker_lifecycle_when_previous_profile_is_not_applicable() {
        let mut state = LaunchWizardState::open_loading(
            context(branch("feature/gui"), "feature/gui"),
            Vec::new(),
        );
        state.apply_hydration(LaunchWizardHydration {
            selected_branch: Some(branch("origin/feature/gui")),
            normalized_branch_name: "feature/gui".to_string(),
            worktree_path: Some(PathBuf::from("/tmp/repo-feature")),
            quick_start_root: PathBuf::from("/tmp/repo-feature"),
            docker_context: Some(DockerWizardContext {
                services: vec!["app".to_string()],
                suggested_service: Some("app".to_string()),
            }),
            docker_service_status: gwt_docker::ComposeServiceStatus::Running,
            agent_options: sample_agent_options(),
            quick_start_entries: Vec::new(),
            previous_profiles: Some(LaunchWizardPreviousProfiles::from_profile(Some(
                LaunchWizardPreviousProfile {
                    agent_id: "missing-agent".to_string(),
                    model: None,
                    reasoning: None,
                    session_mode: gwt_agent::SessionMode::Normal,
                    skip_permissions: false,
                    fast_mode: false,
                    codex_speed: Default::default(),
                    runtime_target: gwt_agent::LaunchRuntimeTarget::Host,
                    docker_service: None,
                    docker_lifecycle_intent: gwt_agent::DockerLifecycleIntent::CreateAndStart,
                    windows_shell: None,
                    hermes: Default::default(),
                },
            ))),
            open_branch_candidates: Vec::new(),
        });

        assert_eq!(
            state.docker_lifecycle_intent,
            gwt_agent::DockerLifecycleIntent::Connect
        );
    }

    #[test]
    fn hydration_refresh_preserves_open_wizard_agent_settings_without_reapplying_preferences() {
        let mut codex = sample_session_record(
            "feature/old",
            Path::new("/tmp/old-repo"),
            gwt_agent::AgentId::Codex,
            gwt_core::timestamp::UtcTimestamp::from_ymd_and_hms(2026, 5, 10, 9, 0, 0).unwrap(),
            None,
        );
        codex.model = Some("gpt-6-luna".to_string());
        codex.reasoning_level = Some("xhigh".to_string());
        codex.tool_version = Some("0.110.0".to_string());
        codex.session_mode = gwt_agent::SessionMode::Continue;
        codex.skip_permissions = true;
        codex.codex_fast_mode = true;

        let mut state = LaunchWizardState::open_with_previous_profiles(
            context(branch("feature/current"), "feature/current"),
            sample_agent_options(),
            Vec::new(),
            previous_launch_profiles_from_sessions(&[codex]),
        );
        assert_eq!(state.view().selected_reasoning, "xhigh");

        state.apply(LaunchWizardAction::SetReasoning {
            reasoning: "medium".to_string(),
        });
        state.apply_hydration(LaunchWizardHydration {
            selected_branch: Some(branch("feature/current")),
            normalized_branch_name: "feature/current".to_string(),
            worktree_path: Some(PathBuf::from("/tmp/current-repo")),
            quick_start_root: PathBuf::from("/tmp/current-repo"),
            docker_context: None,
            docker_service_status: gwt_docker::ComposeServiceStatus::Unknown,
            agent_options: sample_agent_options(),
            quick_start_entries: Vec::new(),
            previous_profiles: None,
            open_branch_candidates: Vec::new(),
        });

        let view = state.view();
        assert_eq!(view.selected_agent_id, "codex");
        assert_eq!(view.selected_model, "gpt-6-luna");
        assert_eq!(view.selected_reasoning, "medium");
        assert_eq!(view.selected_execution_mode, "continue");
        // Issue #3462: the preserved preference is advertised on Continue.
        assert!(
            state.skip_permissions,
            "hydration preserves the saved preference"
        );
        assert!(view.skip_permissions);
        // L2 exposes the fixed values without launch-choice controls.
        assert!(!view.show_skip_permissions);
        assert!(!view.fast_mode);
    }

    #[test]
    fn apply_runtime_context_preserves_user_selected_agent_after_settings_step() {
        // SPEC-2014 FR-054 / FR-056 (2026-05-15 Wizard Hydration Preserves
        // User-Selected Agent): Settings step で user が agent を切り替えた後、
        // Runtime confirmation 経路 (apply_runtime_context) が previous_profiles を
        // refresh しても user 選択 agent_id を上書きしてはならない。
        let codex_session = sample_session_record(
            "feature/old",
            Path::new("/tmp/old-repo"),
            gwt_agent::AgentId::Codex,
            gwt_core::timestamp::UtcTimestamp::from_ymd_and_hms(2026, 5, 10, 9, 0, 0).unwrap(),
            None,
        );
        let previous_profiles =
            previous_launch_profiles_from_sessions(std::slice::from_ref(&codex_session));
        let mut state = LaunchWizardState::open_with_previous_profiles(
            context(branch("feature/current"), "feature/current"),
            sample_agent_options(),
            Vec::new(),
            previous_profiles.clone(),
        );
        assert_eq!(state.view().selected_agent_id, "codex");

        state.apply(LaunchWizardAction::SetAgent {
            agent_id: "claude".to_string(),
        });
        assert_eq!(state.view().selected_agent_id, "claude");

        state.apply_runtime_context(LaunchWizardHydration {
            selected_branch: Some(branch("feature/current")),
            normalized_branch_name: "feature/current".to_string(),
            worktree_path: Some(PathBuf::from("/tmp/current-repo")),
            quick_start_root: PathBuf::from("/tmp/current-repo"),
            docker_context: None,
            docker_service_status: gwt_docker::ComposeServiceStatus::Unknown,
            agent_options: sample_agent_options(),
            quick_start_entries: Vec::new(),
            previous_profiles: Some(previous_profiles),
            open_branch_candidates: Vec::new(),
        });

        let view = state.view();
        assert_eq!(view.selected_agent_id, "claude");
        let config = state
            .build_launch_config()
            .expect("launch config builds for user-selected agent");
        assert_eq!(config.agent_id, gwt_agent::AgentId::ClaudeCode);
    }

    #[test]
    fn apply_runtime_context_preserves_user_execution_mode_after_settings_step() {
        for mode in ["resume", "continue", "normal"] {
            let codex_session = sample_session_record(
                "feature/old",
                Path::new("/tmp/old-repo"),
                gwt_agent::AgentId::Codex,
                gwt_core::timestamp::UtcTimestamp::from_ymd_and_hms(2026, 5, 10, 9, 0, 0).unwrap(),
                None,
            );
            let previous_profiles =
                previous_launch_profiles_from_sessions(std::slice::from_ref(&codex_session));
            let mut state = LaunchWizardState::open_with_previous_profiles(
                context(branch("feature/current"), "feature/current"),
                sample_agent_options(),
                Vec::new(),
                previous_profiles.clone(),
            );

            state.apply(LaunchWizardAction::SetExecutionMode {
                mode: mode.to_string(),
            });
            assert_eq!(state.view().selected_execution_mode, mode);

            state.apply_runtime_context(LaunchWizardHydration {
                selected_branch: Some(branch("feature/current")),
                normalized_branch_name: "feature/current".to_string(),
                worktree_path: Some(PathBuf::from("/tmp/current-repo")),
                quick_start_root: PathBuf::from("/tmp/current-repo"),
                docker_context: None,
                docker_service_status: gwt_docker::ComposeServiceStatus::Unknown,
                agent_options: sample_agent_options(),
                quick_start_entries: Vec::new(),
                previous_profiles: Some(previous_profiles),
                open_branch_candidates: Vec::new(),
            });

            assert_eq!(state.view().selected_execution_mode, mode);
        }
    }

    #[test]
    fn open_session_picker_start_method_launches_agent_picker() {
        let mut state = LaunchWizardState::open_with(
            context(branch("feature/current"), "feature/current"),
            sample_agent_options(),
            Vec::new(),
        );

        state.apply(LaunchWizardAction::UseStartMethod {
            method: LaunchWizardStartMethodKind::OpenSessionPicker,
        });

        match state.completion.as_ref() {
            Some(LaunchWizardCompletion::Launch(config)) => match config.as_ref() {
                LaunchWizardLaunchRequest::Agent(config) => {
                    assert_eq!(config.agent_id, gwt_agent::AgentId::ClaudeCode);
                    assert_eq!(config.session_mode, gwt_agent::SessionMode::Resume);
                    assert!(config.resume_session_id.is_none());
                }
                other => panic!("expected agent launch request, got {other:?}"),
            },
            other => panic!("expected launch completion, got {other:?}"),
        }
    }

    #[test]
    fn continue_last_session_without_exact_resume_id_uses_agent_latest_session() {
        let mut state = LaunchWizardState::open_with(
            context(branch("feature/current"), "feature/current"),
            sample_agent_options(),
            vec![quick_start_entry(
                "session-1",
                "codex",
                None,
                None,
                gwt_agent::LaunchRuntimeTarget::Host,
                None,
            )],
        );

        let continue_method = state
            .view()
            .start_methods
            .into_iter()
            .find(|method| method.kind == "continue_last_session")
            .expect("continue start method");
        assert!(continue_method.enabled);

        state.apply(LaunchWizardAction::UseStartMethod {
            method: LaunchWizardStartMethodKind::ContinueLastSession,
        });

        match state.completion.as_ref() {
            Some(LaunchWizardCompletion::Launch(config)) => match config.as_ref() {
                LaunchWizardLaunchRequest::Agent(config) => {
                    assert_eq!(config.agent_id, gwt_agent::AgentId::Codex);
                    assert_eq!(config.session_mode, gwt_agent::SessionMode::Continue);
                    assert!(config.resume_session_id.is_none());
                }
                other => panic!("expected agent launch request, got {other:?}"),
            },
            other => panic!("expected launch completion, got {other:?}"),
        }
    }

    #[test]
    fn quick_start_resume_uses_the_applied_entry_conversation() {
        let mut state = LaunchWizardState::open_with(
            context(branch("feature/current"), "feature/current"),
            sample_agent_options(),
            vec![
                quick_start_entry(
                    "session-other",
                    "codex",
                    Some("resume-other"),
                    None,
                    gwt_agent::LaunchRuntimeTarget::Host,
                    None,
                ),
                quick_start_entry(
                    "session-selected",
                    "codex",
                    Some("resume-selected"),
                    None,
                    gwt_agent::LaunchRuntimeTarget::Host,
                    None,
                ),
            ],
        );

        state.apply(LaunchWizardAction::ApplyQuickStart {
            index: 1,
            mode: QuickStartLaunchMode::Resume,
        });

        match state.completion.as_ref() {
            Some(LaunchWizardCompletion::Launch(config)) => match config.as_ref() {
                LaunchWizardLaunchRequest::Agent(config) => {
                    assert_eq!(config.resume_session_id.as_deref(), Some("resume-selected"));
                }
                other => panic!("expected agent launch request, got {other:?}"),
            },
            other => panic!("expected launch completion, got {other:?}"),
        }
    }

    #[test]
    fn quick_start_lineage_survives_model_and_reasoning_selection() {
        let mut entry = quick_start_entry(
            "durable-session-3457",
            "codex",
            Some("provider-conversation"),
            None,
            gwt_agent::LaunchRuntimeTarget::Host,
            None,
        );
        entry.linked_issue_number = Some(3457);
        let mut state = LaunchWizardState::open_with(
            context(branch("work/issue-3457"), "work/issue-3457"),
            sample_agent_options(),
            vec![entry],
        );

        state.apply(LaunchWizardAction::SelectQuickStart { index: 0 });
        state.apply(LaunchWizardAction::SetAgent {
            agent_id: "codex".to_string(),
        });
        state.apply(LaunchWizardAction::SetModel {
            model: "gpt-6-luna".to_string(),
        });
        state.apply(LaunchWizardAction::SetReasoning {
            reasoning: "high".to_string(),
        });

        let selected = state
            .selected_quick_start_index
            .and_then(|index| state.quick_start_entries.get(index))
            .expect("selected durable Quick Start entry");
        assert_eq!(selected.session_id, "durable-session-3457");
        assert_eq!(selected.linked_issue_number, Some(3457));
        assert_eq!(state.model, "gpt-6-luna");
        assert_eq!(state.reasoning, "high");
    }

    // tools-and-accounts FR-055, AC-061.
    #[test]
    fn work_of_a_tool_gwt_no_longer_works_with_only_starts_anew() {
        let notice = gwt_agent::AgentId::Hermes.retired_notice().unwrap();
        let entry = |resume| {
            let host = gwt_agent::LaunchRuntimeTarget::Host;
            quick_start_entry("session-1", "hermes", resume, None, host, None)
        };
        let open = |entries| {
            let context = context(branch("feature/current"), "feature/current");
            LaunchWizardState::open_with(context, sample_agent_options(), entries)
        };
        let uses_it = [
            (
                "start_with_last_settings",
                LaunchWizardStartMethodKind::StartWithLastSettings,
            ),
            (
                "continue_last_session",
                LaunchWizardStartMethodKind::ContinueLastSession,
            ),
            (
                "open_session_picker",
                LaunchWizardStartMethodKind::OpenSessionPicker,
            ),
        ];
        for resume in [None, Some("conversation")] {
            let state = open(vec![entry(resume)]);
            let methods = state.view().start_methods;
            let recommended = methods.iter().find(|method| method.recommended).unwrap();
            assert_eq!(recommended.kind, "configure_and_start");
            for (kind, method) in uses_it {
                let shown = methods.iter().find(|method| method.kind == kind).unwrap();
                assert!(!shown.enabled, "{kind}");
                assert_eq!(shown.disabled_reason.as_ref(), Some(&notice), "{kind}");

                let mut state = open(vec![entry(resume)]);
                state.apply(LaunchWizardAction::UseStartMethod { method });
                assert_eq!(state.error.as_ref(), Some(&notice), "{kind}");
                assert!(state.completion.is_none(), "{kind}");
            }
            for mode in [QuickStartLaunchMode::Resume, QuickStartLaunchMode::StartNew] {
                let mut state = open(vec![entry(resume)]);
                state.apply(LaunchWizardAction::ApplyQuickStart { index: 0, mode });
                assert_eq!(state.error.as_ref(), Some(&notice), "{mode:?}");
                assert!(state.completion.is_none(), "{mode:?}");
            }

            // Another tool goes on, and not as the same session.
            let mut state = open(vec![entry(resume)]);
            state.apply(LaunchWizardAction::UseStartMethod {
                method: LaunchWizardStartMethodKind::ConfigureAndStart,
            });
            assert_eq!(state.error, None);
            let config = state.build_launch_config().expect("another tool");
            assert_eq!(config.agent_id, gwt_agent::AgentId::ClaudeCode);
            assert_eq!(config.predecessor_session_id, None);
        }
    }

    #[test]
    fn continue_last_session_is_unavailable_when_agent_cannot_continue_latest() {
        let mut state = LaunchWizardState::open_with(
            context(branch("feature/current"), "feature/current"),
            vec![AgentOption {
                id: "muse".to_string(),
                name: "Muse Code".to_string(),
                available: true,
                installed_version: Some("1.0.0".to_string()),
                custom_agent: None,
            }],
            vec![quick_start_entry(
                "session-1",
                "muse",
                None,
                None,
                gwt_agent::LaunchRuntimeTarget::Host,
                None,
            )],
        );

        let view = state.view();
        let continue_method = view
            .start_methods
            .iter()
            .find(|method| method.kind == "continue_last_session")
            .expect("continue start method");
        assert!(!continue_method.enabled);
        assert_eq!(continue_method.group, "unavailable");
        assert!(!continue_method.recommended);
        assert_eq!(
            continue_method.disabled_reason.as_deref(),
            Some("Not supported by agent")
        );
        assert!(view.start_methods.iter().any(|method| {
            method.kind == "start_with_last_settings" && method.enabled && method.recommended
        }));

        state.apply(LaunchWizardAction::UseStartMethod {
            method: LaunchWizardStartMethodKind::ContinueLastSession,
        });

        assert!(state.completion.is_none());
        assert_eq!(
            state.view().error.as_deref(),
            Some("Session continuation is unavailable for this agent")
        );
    }

    #[test]
    fn continue_last_session_allows_exact_resume_for_non_picker_agent() {
        let mut state = LaunchWizardState::open_with(
            context(branch("feature/current"), "feature/current"),
            vec![AgentOption {
                id: "grok".to_string(),
                name: "Grok Build".to_string(),
                available: true,
                installed_version: Some("1.0.0".to_string()),
                custom_agent: None,
            }],
            vec![quick_start_entry(
                "session-1",
                "grok",
                Some("resume-1"),
                None,
                gwt_agent::LaunchRuntimeTarget::Host,
                None,
            )],
        );

        let continue_method = state
            .view()
            .start_methods
            .into_iter()
            .find(|method| method.kind == "continue_last_session")
            .expect("continue start method");
        assert!(continue_method.enabled);
        assert!(continue_method.recommended);

        state.apply(LaunchWizardAction::UseStartMethod {
            method: LaunchWizardStartMethodKind::ContinueLastSession,
        });

        match state.completion.as_ref() {
            Some(LaunchWizardCompletion::Launch(config)) => match config.as_ref() {
                LaunchWizardLaunchRequest::Agent(config) => {
                    assert_eq!(config.agent_id, gwt_agent::AgentId::GrokBuild);
                    assert_eq!(config.session_mode, gwt_agent::SessionMode::Resume);
                    assert_eq!(config.resume_session_id.as_deref(), Some("resume-1"));
                }
                other => panic!("expected agent launch request, got {other:?}"),
            },
            other => panic!("expected launch completion, got {other:?}"),
        }
    }

    #[test]
    fn custom_agent_cache_refresh_preserves_user_selected_agent() {
        // SPEC-2014 FR-054 / FR-056 (2026-05-15 Wizard Hydration Preserves
        // User-Selected Agent): mid-wizard custom agent cache refresh (FR-018) でも
        // user 選択 agent_id は preferred_agent_id で上書きされてはならない。
        let codex_session = sample_session_record(
            "feature/old",
            Path::new("/tmp/old-repo"),
            gwt_agent::AgentId::Codex,
            gwt_core::timestamp::UtcTimestamp::from_ymd_and_hms(2026, 5, 10, 9, 0, 0).unwrap(),
            None,
        );
        let previous_profiles =
            previous_launch_profiles_from_sessions(std::slice::from_ref(&codex_session));
        let mut state = LaunchWizardState::open_with_previous_profiles(
            context(branch("feature/current"), "feature/current"),
            sample_agent_options(),
            Vec::new(),
            previous_profiles.clone(),
        );
        assert_eq!(state.view().selected_agent_id, "codex");

        state.apply(LaunchWizardAction::SetAgent {
            agent_id: "claude".to_string(),
        });
        assert_eq!(state.view().selected_agent_id, "claude");

        state.apply_hydration(LaunchWizardHydration {
            selected_branch: None,
            normalized_branch_name: "feature/current".to_string(),
            worktree_path: Some(PathBuf::from("/tmp/current-repo")),
            quick_start_root: PathBuf::from("/tmp/current-repo"),
            docker_context: None,
            docker_service_status: gwt_docker::ComposeServiceStatus::Unknown,
            agent_options: sample_agent_options(),
            quick_start_entries: Vec::new(),
            previous_profiles: Some(previous_profiles),
            open_branch_candidates: Vec::new(),
        });

        let view = state.view();
        assert_eq!(view.selected_agent_id, "claude");
        let config = state
            .build_launch_config()
            .expect("launch config builds for user-selected agent");
        assert_eq!(config.agent_id, gwt_agent::AgentId::ClaudeCode);
    }

    #[test]
    fn runtime_context_resolution_preserves_explicit_claude_fast_mode() {
        let mut state = LaunchWizardState::open_start_work_with_previous_profile(
            context(branch("origin/develop"), "work/20260527-fast"),
            "origin/develop".to_string(),
            sample_agent_options(),
            Vec::new(),
            None,
        );
        // Only a saved profile still offers Fast mode (Issue #9052).
        state.use_profile_launch_preferences();
        state.mark_runtime_context_unresolved();

        state.apply(LaunchWizardAction::UseStartMethod {
            method: LaunchWizardStartMethodKind::ConfigureAndStart,
        });
        state.apply(LaunchWizardAction::SetAgent {
            agent_id: "claude".to_string(),
        });
        state.apply(LaunchWizardAction::SetFastMode { enabled: true });
        assert!(state.view().fast_mode);

        state.apply(LaunchWizardAction::Submit);
        match state.completion.as_ref() {
            Some(LaunchWizardCompletion::ResolveRuntime(config)) => match config.as_ref() {
                LaunchWizardLaunchRequest::Agent(config) => {
                    assert_eq!(config.agent_id, gwt_agent::AgentId::ClaudeCode);
                    assert!(config.fast_mode);
                }
                other => panic!("expected agent runtime resolve request, got {other:?}"),
            },
            other => panic!("expected runtime resolve request, got {other:?}"),
        }

        state.completion = None;
        state.apply_runtime_context(LaunchWizardHydration {
            selected_branch: None,
            normalized_branch_name: "work/20260527-fast".to_string(),
            worktree_path: None,
            quick_start_root: PathBuf::from("/tmp/repo"),
            docker_context: None,
            docker_service_status: gwt_docker::ComposeServiceStatus::NotFound,
            agent_options: sample_agent_options(),
            quick_start_entries: Vec::new(),
            previous_profiles: Some(Default::default()),
            open_branch_candidates: Vec::new(),
        });

        assert!(state.view().fast_mode);
        // SPEC-2014 FR-127: ConfigureAndStart は Runtime→Confirm→Launch の3段。
        state.apply(LaunchWizardAction::Submit); // Runtime -> Confirm
        assert!(state.completion.is_none());
        assert!(state.view().show_confirm);
        assert!(state.view().fast_mode);
        state.apply(LaunchWizardAction::Submit); // Confirm -> Launch
        match state.completion.as_ref() {
            Some(LaunchWizardCompletion::Launch(config)) => match config.as_ref() {
                LaunchWizardLaunchRequest::Agent(config) => {
                    assert_eq!(config.agent_id, gwt_agent::AgentId::ClaudeCode);
                    assert!(config.fast_mode);
                    assert!(config.args.windows(2).any(|pair| {
                        pair[0] == "--settings" && pair[1].ends_with("claude-settings-fast.json")
                    }));
                }
                other => panic!("expected agent launch request, got {other:?}"),
            },
            other => panic!("expected launch request, got {other:?}"),
        }
    }

    #[test]
    fn unsupported_agent_hides_and_ignores_fast_mode() {
        let mut agent_options = sample_agent_options();
        agent_options.push(AgentOption {
            id: "aider".to_string(),
            name: "Aider".to_string(),
            available: true,
            installed_version: None,
            custom_agent: None,
        });
        let mut state = LaunchWizardState::open_with(
            context(branch("feature/gui"), "feature/gui"),
            agent_options,
            Vec::new(),
        );

        state.apply(LaunchWizardAction::SetAgent {
            agent_id: "aider".to_string(),
        });
        state.apply(LaunchWizardAction::SetFastMode { enabled: true });

        let view = state.view();
        assert_eq!(view.selected_agent_id, "aider");
        assert!(!view.show_fast_mode);
        assert!(!view.fast_mode);

        let config = state.build_launch_config().expect("launch config");
        assert_eq!(config.agent_id, gwt_agent::AgentId::Custom("aider".into()));
        assert!(!config
            .args
            .windows(2)
            .any(|pair| pair[0] == "--settings" && pair[1].contains("fastMode")));
    }

    #[test]
    fn switching_agents_restores_each_agents_open_wizard_draft() {
        let mut state = LaunchWizardState::open_with(
            context(branch("feature/gui"), "feature/gui"),
            sample_agent_options(),
            Vec::new(),
        );

        state.apply(LaunchWizardAction::SetAgent {
            agent_id: "codex".to_string(),
        });
        state.apply(LaunchWizardAction::SetModel {
            model: "gpt-6-luna".to_string(),
        });
        state.apply(LaunchWizardAction::SetReasoning {
            reasoning: "high".to_string(),
        });
        state.apply(LaunchWizardAction::SetExecutionMode {
            mode: "continue".to_string(),
        });
        state.apply(LaunchWizardAction::SetSkipPermissions { enabled: true });
        state.apply(LaunchWizardAction::SetCodexFastMode { enabled: true });

        state.apply(LaunchWizardAction::SetAgent {
            agent_id: "claude".to_string(),
        });
        state.apply(LaunchWizardAction::SetModel {
            model: "sonnet".to_string(),
        });
        state.apply(LaunchWizardAction::SetReasoning {
            reasoning: "low".to_string(),
        });
        state.apply(LaunchWizardAction::SetExecutionMode {
            mode: "normal".to_string(),
        });
        state.apply(LaunchWizardAction::SetSkipPermissions { enabled: false });

        let claude_view = state.view();
        assert_eq!(claude_view.selected_agent_id, "claude");
        assert_eq!(claude_view.selected_model, "sonnet");
        assert_eq!(claude_view.selected_reasoning, "low");
        assert_eq!(claude_view.selected_execution_mode, "normal");
        assert!(claude_view.skip_permissions);

        state.apply(LaunchWizardAction::SetAgent {
            agent_id: "codex".to_string(),
        });

        let codex_view = state.view();
        assert_eq!(codex_view.selected_agent_id, "codex");
        assert_eq!(codex_view.selected_model, "gpt-6-luna");
        assert_eq!(codex_view.selected_reasoning, "high");
        assert_eq!(codex_view.selected_execution_mode, "continue");
        // Issue #3462: the Codex draft's preference is advertised on Continue.
        assert!(
            state.skip_permissions,
            "the Codex draft retains its preference"
        );
        assert!(codex_view.skip_permissions);
        assert!(
            state.codex_fast_mode,
            "the legacy draft retains its raw Fast preference"
        );
        // L2 exposes the fixed values without launch-choice controls.
        assert!(!codex_view.show_skip_permissions);
        assert!(!codex_view.fast_mode);

        state.apply(LaunchWizardAction::SetExecutionMode {
            mode: "normal".to_string(),
        });
        let codex_normal_view = state.view();
        assert!(codex_normal_view.skip_permissions);
    }

    #[test]
    fn open_loading_marks_wizard_as_hydrating() {
        let state = LaunchWizardState::open_loading(
            context(branch("feature/gui"), "feature/gui"),
            Vec::new(),
        );

        let view = state.view();
        assert!(state.is_hydrating);
        assert!(view.is_hydrating);
        assert!(state.quick_start_entries.is_empty());
        assert!(!view.show_runtime_target);
        assert!(view.hydration_error.is_none());
    }

    #[test]
    fn apply_hydration_updates_docker_defaults_and_quick_start_entries() {
        let mut state = LaunchWizardState::open_loading(
            context(branch("feature/gui"), "feature/gui"),
            Vec::new(),
        );
        let worktree = PathBuf::from("/tmp/repo-feature");
        state.apply_hydration(LaunchWizardHydration {
            selected_branch: Some(branch("origin/feature/gui")),
            normalized_branch_name: "feature/gui".to_string(),
            worktree_path: Some(worktree.clone()),
            quick_start_root: worktree.clone(),
            docker_context: Some(DockerWizardContext {
                services: vec!["app".to_string(), "worker".to_string()],
                suggested_service: Some("app".to_string()),
            }),
            docker_service_status: gwt_docker::ComposeServiceStatus::Running,
            agent_options: sample_agent_options(),
            quick_start_entries: vec![QuickStartEntry {
                session_id: "gwt-session-1".to_string(),
                linked_issue_number: None,
                agent_id: "codex".to_string(),
                tool_label: "Codex".to_string(),
                model: Some("gpt-6-luna".to_string()),
                reasoning: Some("high".to_string()),
                resume_session_id: Some("resume-1".to_string()),
                live_window_id: None,
                skip_permissions: true,
                codex_fast_mode: true,
                codex_speed: Default::default(),
                runtime_target: gwt_agent::LaunchRuntimeTarget::Host,
                docker_service: None,
                docker_lifecycle_intent: gwt_agent::DockerLifecycleIntent::Connect,
            }],
            previous_profiles: Some(LaunchWizardPreviousProfiles::default()),
            open_branch_candidates: Vec::new(),
        });

        let view = state.view();
        assert!(!state.is_hydrating);
        assert_eq!(
            state.context.worktree_path.as_deref(),
            Some(worktree.as_path())
        );
        assert_eq!(state.context.normalized_branch_name, "feature/gui");
        assert_eq!(state.runtime_target, gwt_agent::LaunchRuntimeTarget::Docker);
        assert_eq!(state.docker_service.as_deref(), Some("app"));
        assert_eq!(
            state.docker_lifecycle_intent,
            gwt_agent::DockerLifecycleIntent::Connect
        );
        assert_eq!(state.quick_start_entries.len(), 1);
        assert!(view.show_runtime_target);
        assert!(!view.is_hydrating);
        assert_eq!(view.selected_agent_id, "claude");
        assert_eq!(view.agent_options.len(), 2);
        assert_eq!(view.selected_runtime_target, "docker");
    }
    #[test]
    fn claude_quick_start_default_clears_previous_model_selection() {
        for saved in [None, Some("Default (Opus 4.8)"), Some("unknown-model")] {
            let mut entry = quick_start_entry(
                "claude-saved",
                "claude",
                None,
                None,
                gwt_agent::LaunchRuntimeTarget::Host,
                None,
            );
            entry.model = saved.map(str::to_string);
            entry.resume_session_id = Some("saved".to_string());
            let mut state = LaunchWizardState::open_with(
                context(branch("feature/gui"), "feature/gui"),
                sample_agent_options(),
                vec![entry],
            );
            state.set_agent_id("claude");
            state.set_model("opus");
            assert!(state.prepare_quick_start_launch(0, QuickStartLaunchMode::Resume, false));

            let config = state.build_launch_config().expect("Claude launch config");
            assert!(
                config.model.is_none(),
                "saved model {saved:?}: {:?}",
                config.model
            );
            assert!(!config.args.iter().any(|arg| arg == "--model"));
        }
    }
}
