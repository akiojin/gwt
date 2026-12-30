use super::*;

impl LaunchWizardState {
    /// Issue #4543 AC-3: which stored preference decided this launch's
    /// permission setting.
    ///
    /// A Resume / Continue launch outranks the recorded start method: its
    /// preference comes from the session being continued, which is the exact
    /// surface that used to hand a producing agent back its old
    /// `skip_permissions = false` (Issue #3462).
    fn permission_launch_source(&self) -> gwt_agent::PermissionLaunchSource {
        if matches!(self.mode.as_str(), "resume" | "continue") {
            return gwt_agent::PermissionLaunchSource::ResumeOrAdopt;
        }
        self.permission_launch_source
    }

    pub fn build_launch_config(&self) -> Result<gwt_agent::LaunchConfig, String> {
        if self.is_hydrating {
            return Err("Launch options are still loading".to_string());
        }
        if !self.launch_target_is_agent() {
            return Err("Agent launch target is not selected".to_string());
        }
        let selected_agent = self.selected_agent().cloned().ok_or_else(|| {
            if self.detected_agents.is_empty() {
                NO_DETECTED_AGENT_TITLE.to_string()
            } else {
                "Agent option is unavailable".to_string()
            }
        })?;
        // SPEC-3864 FR-013 / Scenario 1: refuse inside the wizard when the
        // built-in is not installed, instead of failing later in preflight.
        if selected_agent.custom_agent.is_none() && !selected_agent.available {
            return Err(format!(
                "{} is not installed; install it, then reopen this wizard",
                selected_agent.name
            ));
        }

        let agent_id = agent_id_from_key(&selected_agent.id);
        let mut builder = gwt_agent::AgentLaunchBuilder::new(agent_id.clone());
        if let Some(custom_agent) = selected_agent.custom_agent {
            // #4825: the old backend row migration was never wired into
            // startup. Keep the stored row readable and require explicit
            // registration instead of silently launching or rewriting it.
            if custom_agent.command == "@anthropic-ai/claude-code@latest"
                && custom_agent.env.contains_key("ANTHROPIC_BASE_URL")
            {
                return Err(
                    "Legacy backend settings are not migrated automatically. Register the provider again in Settings."
                        .to_string(),
                );
            }
            builder = builder.custom_agent(custom_agent);
        }

        if !self.is_new_branch {
            if let Some(worktree_path) = &self.context.worktree_path {
                builder = builder.working_dir(worktree_path.clone());
            }
        }

        if !self.branch_name.is_empty() {
            builder = builder.branch(self.branch_name.clone());
        }

        if self.is_new_branch {
            builder = builder.base_branch(
                self.base_branch_name
                    .clone()
                    .unwrap_or_else(|| DEFAULT_NEW_BRANCH_BASE_BRANCH.to_string()),
            );
        }

        if let Some(model) = self.explicit_model_for_launch() {
            builder = builder.model(model.to_string());
        }

        if let Some(reasoning_level) = self.reasoning_level_for_launch() {
            builder = builder.reasoning_level(reasoning_level.to_string());
        }

        // L2 interprets manual wizard preferences before launch materialization.
        // Monitor profile purposes retain their own stored input and source.
        builder = builder
            .permission_launch_source(self.permission_launch_source())
            .skip_permissions(self.effective_skip_permissions());

        builder = builder.codex_speed(self.codex_speed);

        if self.fast_mode_enabled_for_current_agent() {
            builder = builder.fast_mode(true);
        }

        // SPEC-3152: Hermes-specific launch options. Free-text/CSV fields map
        // to their CLI flags; safe-mode is a boolean toggle. Only applied for
        // the Hermes agent.
        if agent_id == gwt_agent::AgentId::Hermes {
            let trimmed = |value: &str| {
                let value = value.trim();
                (!value.is_empty()).then(|| value.to_string())
            };
            if let Some(provider) = trimmed(&self.hermes_provider) {
                builder = builder.provider(provider);
            }
            if let Some(profile) = trimmed(&self.hermes_profile) {
                builder = builder.profile(profile);
            }
            if let Some(toolsets) = trimmed(&self.hermes_toolsets) {
                builder = builder.toolsets(toolsets);
            }
            if let Some(skills) = trimmed(&self.hermes_skills) {
                builder = builder.skills(skills);
            }
            if let Some(max_turns) =
                trimmed(&self.hermes_max_turns).and_then(|value| value.parse::<u32>().ok())
            {
                if max_turns > 0 {
                    builder = builder.max_turns(max_turns);
                }
            }
            if self.hermes_safe_mode {
                builder = builder.safe_mode(true);
            }
        }

        builder = builder.runtime_target(self.runtime_target);
        if let Some(windows_shell) = self.windows_shell_for_launch() {
            builder = builder.windows_shell(windows_shell);
        }
        if let Some(docker_service) = self.docker_service.as_deref() {
            builder = builder.docker_service(docker_service.to_string());
        }
        builder = builder.docker_lifecycle_intent(self.docker_lifecycle_intent);
        let quick_start_predecessor = matches!(self.mode.as_str(), "resume" | "continue")
            .then(|| {
                self.selected_quick_start_index
                    .and_then(|index| self.quick_start_entries.get(index))
            })
            .flatten()
            .filter(|_| self.launch_path == LaunchWizardLaunchPath::QuickStart);
        let linked_issue_number = if let Some(predecessor) = quick_start_predecessor {
            match (self.linked_issue_number, predecessor.linked_issue_number) {
                (Some(context_owner), Some(predecessor_owner))
                    if context_owner != predecessor_owner =>
                {
                    return Err(format!(
                        "Quick Start Session owner mismatch: context Issue #{context_owner}, predecessor Issue #{predecessor_owner}"
                    ));
                }
                (_, owner) => owner,
            }
        } else {
            self.linked_issue_number
        };
        // SPEC-2014 2026-05-18 amendment FR-A:
        // Execution Mode `"resume"` always maps to `SessionMode::Resume`.
        // - Quick Start Resume (with id)       → SessionMode::Resume + id
        // - Execution Mode Resume (no id)      → SessionMode::Resume (agent picker)
        // The earlier silent downgrade to Continue when id was absent has been
        // removed; UI option filtering and `normalize_execution_mode` already
        // prevent this state for picker-unsupported agents.
        builder = match self.mode.as_str() {
            "continue" => builder.session_mode(gwt_agent::SessionMode::Continue),
            "resume" => {
                let mut b = builder.session_mode(gwt_agent::SessionMode::Resume);
                if let Some(id) = self.resume_session_id.clone() {
                    b = b.resume_session_id(id);
                }
                b
            }
            _ => builder.session_mode(gwt_agent::SessionMode::Normal),
        };

        if let Some(predecessor) = quick_start_predecessor {
            builder = builder.predecessor_session_id(predecessor.session_id.clone());
        }

        if let Some(n) = linked_issue_number {
            builder = builder.linked_issue_number(n);
        }

        let agent = agent_id_from_key(self.effective_agent_id());
        // The note must not keep a tool from starting that takes no words.
        let entered = if self.start_note.is_empty() || !agent.accepts_initial_prompt() {
            std::borrow::Cow::from(&self.initial_prompt)
        } else {
            format!("{}{}", self.initial_prompt.trim(), self.start_note).into()
        };
        let long_initial_prompt = entered.chars().count() > 4_096;
        let initial_prompt = if long_initial_prompt {
            entered.as_ref()
        } else {
            entered.trim()
        };
        if !initial_prompt.is_empty() && !agent.accepts_initial_prompt() {
            return Err(format!(
                "{agent} cannot start with a task already entered. Clear the task, launch, and type it in the session."
            ));
        }
        if !initial_prompt.is_empty() {
            builder = builder.extra_arg(initial_prompt.to_string());
        }

        let mut config = builder.build();
        config.place_once = self.one_go.is_some();
        config.execution_account_id = self.chosen_account().map(|account| account.id.clone());
        if long_initial_prompt {
            config.pending_initial_prompt = config.args.pop();
        } else if !initial_prompt.is_empty() {
            // Keep the raw task in the builder for permission/entrypoint provenance,
            // then materialize its provider-specific transport in the final argv.
            let prompt = config.args.pop().expect("initial prompt added above");
            config.append_initial_prompt(prompt);
        }
        if let Some(reasoning_level) = self.reasoning_level_for_launch() {
            config.reasoning_level = Some(reasoning_level.to_string());
        }
        if self.wizard_mode == LaunchWizardMode::ExistingBranch && self.branch_name.is_empty() {
            // SPEC-3214 FR-010: the standalone picker cannot launch until the
            // user has picked a branch — there is no reserved fallback name.
            return Err("Select a branch to open before launching".to_string());
        }
        Ok(config)
    }

    fn build_shell_launch_config(&self) -> Result<ShellLaunchConfig, String> {
        if self.is_hydrating {
            return Err("Launch options are still loading".to_string());
        }

        let working_dir = if self.is_new_branch {
            None
        } else {
            self.context.worktree_path.clone()
        };
        let branch = (!self.branch_name.is_empty()).then(|| self.branch_name.clone());
        let base_branch = self.is_new_branch.then(|| {
            self.base_branch_name
                .clone()
                .unwrap_or_else(|| DEFAULT_NEW_BRANCH_BASE_BRANCH.to_string())
        });
        let mut env_vars = HashMap::new();
        if let Some(dir) = working_dir.as_ref() {
            env_vars.insert("GWT_PROJECT_ROOT".to_string(), dir.display().to_string());
        }

        Ok(ShellLaunchConfig {
            working_dir,
            branch,
            base_branch,
            display_name: "Shell".to_string(),
            runtime_target: self.runtime_target,
            docker_service: self.docker_service.clone(),
            docker_lifecycle_intent: self.docker_lifecycle_intent,
            windows_shell: self.windows_shell_for_launch(),
            env_vars,
            remove_env: Vec::new(),
            command_override: None,
            command_args_override: None,
        })
    }

    /// Issue #4079 AC-2: the launch profile this wizard would save right now.
    ///
    /// Issues Agent Settings form previews its own effect on the
    /// candidate pool, and it must preview the exact profile the save writes —
    /// so it reads it through the same builder the save uses. `None` when the
    /// current selection is not a launchable agent target.
    pub fn preview_launch_profile(&self) -> Option<crate::SchedulerLaunchProfile> {
        match self.build_launch_request().ok()? {
            LaunchWizardLaunchRequest::Agent(config) => {
                Some(crate::SchedulerLaunchProfile::from(config.as_ref()))
            }
            LaunchWizardLaunchRequest::Shell(_) => None,
        }
    }

    pub(super) fn build_launch_request(&self) -> Result<LaunchWizardLaunchRequest, String> {
        match self.launch_target {
            LaunchTargetKind::Agent => Ok(LaunchWizardLaunchRequest::Agent(Box::new(
                self.build_launch_config()?,
            ))),
            LaunchTargetKind::Shell => Ok(LaunchWizardLaunchRequest::Shell(Box::new(
                self.build_shell_launch_config()?,
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::super::test_support::*;
    use super::*;

    fn grok_launch_state(mode: &str, resume_session_id: Option<&str>) -> LaunchWizardState {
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
        state.mode = mode.to_string();
        state.resume_session_id = resume_session_id.map(str::to_string);
        state
    }

    #[test]
    fn build_launch_config_maps_grok_model_and_effort_for_every_launch_mode() {
        // SPEC-1921 T483: wizard values must survive into LaunchConfig and the
        // exact Grok CLI option/value pairs for all supported session modes.
        let cases = [
            ("normal", gwt_agent::SessionMode::Normal, None),
            ("continue", gwt_agent::SessionMode::Continue, None),
            (
                "resume",
                gwt_agent::SessionMode::Resume,
                Some("grok-session-42"),
            ),
        ];

        for (mode, expected_mode, resume_session_id) in cases {
            let mut state = grok_launch_state(mode, resume_session_id);
            state.model = "grok-4.20-beta".to_string();
            state.reasoning = "xhigh".to_string();

            let config = state.build_launch_config().expect("Grok launch config");

            assert_eq!(config.session_mode, expected_mode);
            assert_eq!(config.model.as_deref(), Some("grok-4.20-beta"));
            assert_eq!(config.reasoning_level.as_deref(), Some("xhigh"));
            assert_eq!(
                config
                    .args
                    .windows(2)
                    .filter(|pair| pair[0] == "--model" && pair[1] == "grok-4.20-beta")
                    .count(),
                1,
                "missing exact Grok model argv in {:?}",
                config.args
            );
            assert_eq!(
                config
                    .args
                    .windows(2)
                    .filter(|pair| pair[0] == "--effort" && pair[1] == "xhigh")
                    .count(),
                1,
                "missing exact Grok effort argv in {:?}",
                config.args
            );
        }
    }

    #[test]
    fn build_launch_config_omits_grok_whitespace_model_and_auto_effort_flags() {
        let mut state = grok_launch_state("normal", None);
        state.model = " \t ".to_string();
        state.reasoning = "auto".to_string();

        let config = state.build_launch_config().expect("Grok launch config");

        assert!(config.model.is_none());
        assert_eq!(config.reasoning_level, None);
        assert!(!config.args.iter().any(|arg| arg == "--model"));
        assert!(!config.args.iter().any(|arg| arg == "--effort"));
    }

    #[test]
    fn build_launch_config_preserves_default_prefixed_grok_model_as_free_text() {
        let mut state = grok_launch_state("normal", None);
        state.set_model("DefaultXL");

        let config = state.build_launch_config().expect("Grok launch config");

        assert_eq!(config.model.as_deref(), Some("DefaultXL"));
        assert!(config
            .args
            .windows(2)
            .any(|pair| pair[0] == "--model" && pair[1] == "DefaultXL"));
    }

    #[test]
    fn build_launch_config_for_codex_resume_uses_resume_session_id() {
        let mut state = LaunchWizardState::open_with(
            context(branch("feature/gui"), "feature/gui"),
            sample_agent_options(),
            Vec::new(),
        );
        state.agent_id = "codex".to_string();
        state.model = "gpt-5.5".to_string();
        state.reasoning = "high".to_string();
        state.mode = "resume".to_string();
        state.resume_session_id = Some("session-123".to_string());
        state.skip_permissions = true;
        state.codex_fast_mode = true;
        state.runtime_target = gwt_agent::LaunchRuntimeTarget::Docker;
        state.docker_service = Some("gwt".to_string());
        state.docker_lifecycle_intent = gwt_agent::DockerLifecycleIntent::Restart;

        let config = state.build_launch_config().expect("launch config");
        assert_eq!(config.agent_id, gwt_agent::AgentId::Codex);
        assert_eq!(config.branch.as_deref(), Some("feature/gui"));
        assert_eq!(config.resume_session_id.as_deref(), Some("session-123"));
        assert_eq!(config.session_mode, gwt_agent::SessionMode::Resume);
        assert_eq!(config.reasoning_level.as_deref(), Some("high"));
        assert_eq!(config.tool_version, None);
        assert_eq!(config.docker_service.as_deref(), Some("gwt"));
        // Issue #3462: Resume inherits the Skip Permissions preference.
        assert!(
            config.skip_permissions,
            "a Resume launch must inherit the Skip Permissions preference"
        );
        assert!(
            config.args.contains(&"--yolo".to_string()),
            "a Resume launch must carry Codex's skip-permissions flag"
        );
        assert!(!config.codex_fast_mode);
    }

    #[test]
    fn quick_start_resume_and_continue_launches_carry_durable_lineage() {
        for (mode, provider_session_id) in [
            ("resume", Some("provider-conversation")),
            ("continue", None),
        ] {
            let mut entry = quick_start_entry(
                "durable-session-3457",
                "codex",
                provider_session_id,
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
                model: "gpt-5.5".to_string(),
            });
            state.apply(LaunchWizardAction::SetReasoning {
                reasoning: "high".to_string(),
            });
            state.mode = mode.to_string();
            state.resume_session_id = provider_session_id.map(str::to_string);

            let config = state
                .build_launch_config()
                .expect("Quick Start launch config");

            assert_eq!(
                config.predecessor_session_id.as_deref(),
                Some("durable-session-3457"),
                "{mode} must carry the exact durable predecessor"
            );
            assert_eq!(
                config.linked_issue_number,
                Some(3457),
                "{mode} must carry the predecessor owner"
            );
        }
    }

    #[test]
    fn quick_start_lineage_uses_the_durable_selection_after_step_cursor_changes() {
        let mut first = quick_start_entry(
            "durable-session-old",
            "codex",
            Some("provider-old"),
            None,
            gwt_agent::LaunchRuntimeTarget::Host,
            None,
        );
        first.linked_issue_number = Some(1111);
        let mut selected = quick_start_entry(
            "durable-session-3457",
            "codex",
            Some("provider-conversation"),
            None,
            gwt_agent::LaunchRuntimeTarget::Host,
            None,
        );
        selected.linked_issue_number = Some(3457);
        let mut state = LaunchWizardState::open_with(
            context(branch("work/issue-3457"), "work/issue-3457"),
            sample_agent_options(),
            vec![first, selected],
        );

        // Reuse actions occupy indexes 0 and 2 because each reusable entry is
        // followed by a Start New action. Advancing the real UI flow then
        // repurposes `selected` as the next step's cursor.
        state.apply(LaunchWizardAction::Select { index: 2 });
        assert_eq!(state.selected_quick_start_index, Some(1));
        state.step = LaunchWizardStep::ModelSelect;
        state.apply(LaunchWizardAction::Select { index: 0 });
        state.step = LaunchWizardStep::ReasoningLevel;
        state.apply(LaunchWizardAction::Select { index: 0 });
        state.completion = None;
        state.mode = "resume".to_string();
        state.resume_session_id = Some("provider-conversation".to_string());

        let config = state
            .build_launch_config()
            .expect("Quick Start launch config after UI step cursor changes");

        assert_eq!(
            config.predecessor_session_id.as_deref(),
            Some("durable-session-3457")
        );
        assert_eq!(config.linked_issue_number, Some(3457));
    }

    #[test]
    fn quick_start_unlinked_predecessor_stays_observation_only_in_linked_context() {
        let entry = quick_start_entry(
            "legacy-unlinked-session",
            "codex",
            Some("provider-conversation"),
            None,
            gwt_agent::LaunchRuntimeTarget::Host,
            None,
        );
        let mut state = LaunchWizardState::open_with(
            context(branch("work/issue-3457"), "work/issue-3457"),
            sample_agent_options(),
            vec![entry],
        );
        state.apply(LaunchWizardAction::SelectQuickStart { index: 0 });
        state.mode = "resume".to_string();
        state.resume_session_id = Some("provider-conversation".to_string());
        state.linked_issue_number = Some(3457);

        let config = state
            .build_launch_config()
            .expect("legacy unlinked Quick Start remains observation-only");

        assert_eq!(
            config.predecessor_session_id.as_deref(),
            Some("legacy-unlinked-session")
        );
        assert_eq!(config.linked_issue_number, None);
    }

    #[test]
    fn quick_start_relaunch_rejects_a_conflicting_context_owner() {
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
        state.mode = "resume".to_string();
        state.resume_session_id = Some("provider-conversation".to_string());
        state.linked_issue_number = Some(9999);

        let error = state
            .build_launch_config()
            .expect_err("conflicting Quick Start owner must fail closed");

        assert!(error.contains("owner mismatch"), "{error}");
        assert!(error.contains("#9999"), "{error}");
        assert!(error.contains("#3457"), "{error}");
    }

    // Issue #3462: Resume / Continue launches must inherit the Skip
    // Permissions preference from the same source as Normal launches.
    // Dropping the flag on resume left restored agents stuck at permission
    // prompts and persisted `skip_permissions = false`, poisoning every
    // later restore of the same session lineage.
    #[test]
    fn build_launch_config_resume_inherits_skip_permissions_for_claude() {
        let mut state = LaunchWizardState::open_with(
            context(branch("feature/gui"), "feature/gui"),
            sample_agent_options(),
            Vec::new(),
        );
        state.agent_id = "claude".to_string();
        state.mode = "resume".to_string();
        state.resume_session_id = Some("session-123".to_string());
        state.skip_permissions = false;

        let config = state.build_launch_config().expect("launch config");
        assert_eq!(config.session_mode, gwt_agent::SessionMode::Resume);
        assert!(
            config.skip_permissions,
            "a Resume launch must inherit the Skip Permissions preference"
        );
        assert!(config.args.contains(&"--resume".to_string()));
        assert!(
            config
                .args
                .contains(&"--dangerously-skip-permissions".to_string()),
            "a Resume launch must carry Claude's skip-permissions flag"
        );
    }

    #[test]
    fn build_launch_config_continue_inherits_skip_permissions_for_codex() {
        let mut state = LaunchWizardState::open_with(
            context(branch("feature/gui"), "feature/gui"),
            sample_agent_options(),
            Vec::new(),
        );
        state.agent_id = "codex".to_string();
        state.mode = "continue".to_string();
        state.skip_permissions = false;

        let config = state.build_launch_config().expect("launch config");
        assert_eq!(config.session_mode, gwt_agent::SessionMode::Continue);
        assert!(
            config.skip_permissions,
            "a Continue launch must inherit the Skip Permissions preference"
        );
        assert!(
            config.args.contains(&"--yolo".to_string()),
            "a Continue launch must carry Codex's skip-permissions flag"
        );
    }

    // SPEC-2014 2026-05-18 amendment FR-A / SC-A / SC-B:
    // Execution Mode `Resume` without a resume_session_id (i.e. the picker
    // path) must reach the agent CLI as SessionMode::Resume without an id.
    // The earlier silent downgrade to SessionMode::Continue is removed.
    #[test]
    fn build_launch_config_resume_without_id_keeps_session_mode_resume_for_codex() {
        let mut state = LaunchWizardState::open_with(
            context(branch("feature/gui"), "feature/gui"),
            sample_agent_options(),
            Vec::new(),
        );
        state.agent_id = "codex".to_string();
        state.mode = "resume".to_string();
        state.resume_session_id = None;

        let config = state.build_launch_config().expect("launch config");
        assert_eq!(config.session_mode, gwt_agent::SessionMode::Resume);
        assert!(config.resume_session_id.is_none());
        // Codex builder must produce `codex resume` (picker) — no `--last`.
        assert!(!config.args.contains(&"--last".to_string()));
        assert!(config.args.iter().any(|arg| arg == "resume"));
    }

    /// Issue #4543 AC-3 / AC-4 / AC-6: the wizard is one of the surfaces whose
    /// stored `false` used to decide a producing-work launch. It now reports
    /// the preference *and* its source into launch materialization, and the
    /// forced skip wins.
    #[test]
    fn wizard_linked_owner_launch_forces_skip_over_a_stored_interactive_preference() {
        let mut state = LaunchWizardState::open_with(
            context(branch("work/issue-4543"), "work/issue-4543"),
            sample_agent_options(),
            Vec::new(),
        );
        state.agent_id = "codex".to_string();
        state.skip_permissions = false;
        state.linked_issue_number = Some(4543);

        let config = state.build_launch_config().expect("launch config");

        assert!(
            config.skip_permissions,
            "a producing-work wizard launch must not inherit the stored interactive preference"
        );
        assert!(config.args.contains(&"--yolo".to_string()));
        let decision = &config.permission_decision;
        assert_eq!(
            decision.outcome,
            gwt_agent::PermissionModeOutcome::SkipForcedReady
        );
        assert_eq!(
            decision.source,
            gwt_agent::PermissionLaunchSource::StartWork
        );
        assert!(!decision.skip_forced);
        assert!(!decision.interactive_request_ignored);
        assert_eq!(decision.requested_skip_permissions, Some(true));
    }

    /// L2: old interactive preferences cannot change a manual wizard launch.
    #[test]
    fn wizard_unlinked_launch_uses_fixed_skip_permissions() {
        let mut state = LaunchWizardState::open_with(
            context(branch("feature/gui"), "feature/gui"),
            sample_agent_options(),
            Vec::new(),
        );
        state.agent_id = "codex".to_string();
        state.skip_permissions = false;

        let config = state.build_launch_config().expect("launch config");

        assert!(config.skip_permissions);
        assert!(config.args.contains(&"--yolo".to_string()));
        assert_eq!(
            config.permission_decision.outcome,
            gwt_agent::PermissionModeOutcome::SkipForcedReady
        );
    }

    /// AC-3: a Resume launch names the surface it inherited from, so a forced
    /// skip on a resumed producing session is attributable (Issue #3462).
    #[test]
    fn wizard_resume_launch_records_the_resume_source() {
        let mut state = LaunchWizardState::open_with(
            context(branch("work/issue-4543"), "work/issue-4543"),
            sample_agent_options(),
            Vec::new(),
        );
        state.agent_id = "codex".to_string();
        state.mode = "resume".to_string();
        state.resume_session_id = Some("session-123".to_string());
        state.linked_issue_number = Some(4543);

        let config = state.build_launch_config().expect("launch config");

        assert_eq!(
            config.permission_decision.source,
            gwt_agent::PermissionLaunchSource::ResumeOrAdopt
        );
        assert!(config.skip_permissions);
    }

    /// AC-6: Issues identifies itself after the config is built,
    /// and the re-decision describes the launch that actually ships.
    #[test]
    fn recording_the_launch_source_after_build_redecides_the_permission_mode() {
        let mut state = LaunchWizardState::open_with(
            context(branch("feature/gui"), "feature/gui"),
            sample_agent_options(),
            Vec::new(),
        );
        state.agent_id = "codex".to_string();
        state.use_profile_launch_preferences();
        state.skip_permissions = false;

        let mut request = state.build_launch_request().expect("launch request");
        // An unlinked launch is interactive until the monitor forces it.
        match &request {
            LaunchWizardLaunchRequest::Agent(config) => assert_eq!(
                config.permission_decision.outcome,
                gwt_agent::PermissionModeOutcome::InteractiveRetained
            ),
            other => panic!("expected agent request, got {other:?}"),
        }

        request.force_skip_permissions_for_autonomous(true);
        request.record_permission_launch_source(gwt_agent::PermissionLaunchSource::SilentScheduler);

        match request {
            LaunchWizardLaunchRequest::Agent(config) => {
                let decision = &config.permission_decision;
                assert_eq!(
                    decision.source,
                    gwt_agent::PermissionLaunchSource::SilentScheduler
                );
                assert!(decision.skip_forced);
                // The argv was materialized before the monitor forced the
                // skip, so the flag really is absent — and the shared
                // validator says so instead of letting the launch stall.
                assert_eq!(
                    decision.outcome,
                    gwt_agent::PermissionModeOutcome::SkipFlagDropped
                );
                assert!(decision
                    .dropped_evidence
                    .as_deref()
                    .is_some_and(|evidence| evidence.contains("--yolo")));
            }
            other => panic!("expected agent request, got {other:?}"),
        }
    }

    #[test]
    fn long_initial_prompt_is_not_embedded_in_launch_args() {
        let mut state = LaunchWizardState::open_with(
            context(branch("feature/spec-3165"), "feature/spec-3165"),
            sample_agent_options(),
            Vec::new(),
        );
        state.agent_id = "codex".to_string();
        state.initial_prompt = format!(" $gwt-execute #4814\n{}\n", "a".repeat(40_000));
        let config = state.build_launch_config().expect("launch config");
        assert!(config.args.iter().all(|arg| arg.chars().count() <= 4_096));
        assert_eq!(
            config.pending_initial_prompt.as_deref(),
            Some(state.initial_prompt.as_str())
        );
        assert_eq!(
            gwt_agent::permission_mode::entrypoint_from_launch_args(
                config.entrypoint_args(),
                false
            ),
            "gwt-execute"
        );
    }

    #[test]
    fn build_launch_config_appends_initial_prompt_to_agent_args() {
        let mut state = LaunchWizardState::open_with(
            context(branch("feature/spec-3165"), "feature/spec-3165"),
            sample_agent_options(),
            Vec::new(),
        );
        state.agent_id = "codex".to_string();
        state.apply(LaunchWizardAction::SetInitialPrompt {
            value: "$gwt-execute #3165".to_string(),
        });

        let config = state.build_launch_config().expect("launch config");

        assert_eq!(
            config.args.last().map(String::as_str),
            Some("$gwt-execute #3165")
        );
    }

    #[test]
    fn build_launch_config_resume_without_id_keeps_session_mode_resume_for_claude() {
        let mut state = LaunchWizardState::open_with(
            context(branch("feature/gui"), "feature/gui"),
            sample_agent_options(),
            Vec::new(),
        );
        state.agent_id = "claude".to_string();
        state.mode = "resume".to_string();
        state.resume_session_id = None;

        let config = state.build_launch_config().expect("launch config");
        assert_eq!(config.session_mode, gwt_agent::SessionMode::Resume);
        assert!(config.resume_session_id.is_none());
        // Claude builder pushes `--resume` (no id) which opens its picker.
        assert!(config.args.contains(&"--resume".to_string()));
        assert!(!config.args.iter().any(|arg| arg == "--continue"));
    }

    #[test]
    fn claude_explicit_fast_mode_is_visible_and_applied() {
        let mut state = LaunchWizardState::open_with(
            context(branch("feature/gui"), "feature/gui"),
            sample_agent_options(),
            Vec::new(),
        );
        // Only a saved profile still offers Fast mode (Issue #9052).
        state.use_profile_launch_preferences();
        // SPEC-2014 FR-126: Settings フォーム項目は ConfigureAndStart の Settings
        // ステップ（未解決）で表示される。
        state.mark_runtime_context_unresolved();
        state.apply(LaunchWizardAction::UseStartMethod {
            method: LaunchWizardStartMethodKind::ConfigureAndStart,
        });

        state.apply(LaunchWizardAction::SetAgent {
            agent_id: "claude".to_string(),
        });
        state.apply(LaunchWizardAction::SetFastMode { enabled: true });

        let view = state.view();
        assert_eq!(view.selected_agent_id, "claude");
        assert!(view.show_fast_mode);
        assert!(view.fast_mode);
        assert!(view
            .launch_summary
            .iter()
            .any(|item| item.label == "Fast mode" && item.value == "on"));

        let config = state.build_launch_config().expect("launch config");
        assert_eq!(config.agent_id, gwt_agent::AgentId::ClaudeCode);
        assert!(config.fast_mode);
        assert!(config
            .args
            .windows(2)
            .any(|pair| pair[0] == "--settings" && pair[1].ends_with("claude-settings-fast.json")));
    }

    /// tools-and-accounts FR-035 and AC-038.
    #[test]
    fn an_account_gwt_never_picks_is_used_only_when_it_is_chosen() {
        let mut state = LaunchWizardState::open_with(
            context(branch("feature/gui"), "feature/gui"),
            sample_agent_options(),
            Vec::new(),
        );
        let choose = |state: &mut LaunchWizardState, id: &str| {
            state.apply(LaunchWizardAction::SetAccount {
                account_id: id.to_string(),
            });
        };
        let agent = |state: &mut LaunchWizardState, id: &str| {
            state.apply(LaunchWizardAction::SetAgent {
                agent_id: id.to_string(),
            });
        };
        agent(&mut state, "claude");
        assert!(state.view().account_options.is_empty(), "there is none");
        state.set_accounts(vec![LaunchWizardAccount {
            id: "model-server-1".into(),
            name: "Z.ai …1234".into(),
            model: "glm-5.4".into(),
            tools: vec!["claude"],
        }]);
        let view = state.view();
        assert_eq!(
            view.account_options
                .iter()
                .map(|option| option.value.as_str())
                .collect::<Vec<_>>(),
            ["", "model-server-1"]
        );
        assert_eq!(
            (view.selected_account.as_str(), view.account_model),
            ("", None)
        );
        let config = state.build_launch_config().unwrap();
        assert_eq!(config.execution_account_id, None);

        choose(&mut state, "model-server-1");
        let view = state.view();
        assert_eq!(view.account_model.as_deref(), Some("glm-5.4"));
        for (label, value) in [("Account", "Z.ai …1234"), ("Model", "glm-5.4")] {
            assert!(view
                .launch_summary
                .iter()
                .any(|item| item.label == label && item.value == value));
        }
        let started = |state: &LaunchWizardState| {
            let config = state.build_launch_config().unwrap();
            config.execution_account_id
        };
        assert_eq!(started(&state).as_deref(), Some("model-server-1"));
        // The launch itself says that it cannot be used in Docker.
        state.runtime_target = gwt_agent::LaunchRuntimeTarget::Docker;
        assert_eq!(started(&state).as_deref(), Some("model-server-1"));
        state.runtime_target = gwt_agent::LaunchRuntimeTarget::Host;

        // Another tool cannot use it, and a session that goes on stays where
        // it was.
        agent(&mut state, "codex");
        assert!(state.view().account_options.is_empty());
        assert_eq!(started(&state), None);
        agent(&mut state, "claude");
        choose(&mut state, "gone");
        assert_eq!(started(&state), None);
        choose(&mut state, "model-server-1");
        state.mode = "continue".into();
        assert_eq!(started(&state), None);
    }

    #[test]
    fn hidden_codex_fast_mode_draft_does_not_affect_claude_launch() {
        let mut state = LaunchWizardState::open_with(
            context(branch("feature/gui"), "feature/gui"),
            sample_agent_options(),
            Vec::new(),
        );

        state.apply(LaunchWizardAction::SetAgent {
            agent_id: "codex".to_string(),
        });
        state.apply(LaunchWizardAction::SetCodexFastMode { enabled: true });
        state.apply(LaunchWizardAction::SetAgent {
            agent_id: "claude".to_string(),
        });
        state.apply(LaunchWizardAction::SetSkipPermissions { enabled: false });

        let config = state.build_launch_config().expect("launch config");
        assert_eq!(config.agent_id, gwt_agent::AgentId::ClaudeCode);
        assert!(!config.codex_fast_mode);
        assert!(config.skip_permissions);
    }

    /// Issue #4228 AC-2: the reported reproduction, end to end. A Codex launch
    /// with Fast Mode writes Issues head profile; the operator then
    /// switches that profile's agent to Claude; the Monitor opens the wizard
    /// from the saved profile and launches. The resulting Claude `LaunchConfig`
    /// must not carry Fast Mode.
    #[test]
    fn scheduler_profile_switched_to_claude_launches_without_fast_mode() {
        // Step 1-2 of the reported reproduction: a Codex launch with Fast Mode
        // writes Issues head profile.
        let codex_config = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Codex)
            .fast_mode(true)
            .build();
        let mut prefs = crate::SchedulerPrefs::default();
        prefs.set_head_launch_profile(crate::SchedulerLaunchProfile::from(&codex_config));
        assert!(
            prefs.launch_profile.as_ref().expect("head").fast_mode,
            "the Codex launch really did opt into Fast Mode"
        );

        // Step 3, as the field state the owner measured: the head profile names
        // `claude` while the pre-#4228 single bit is still set.
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("issue-monitor.json");
        let mut stuck_prefs = serde_json::to_value(crate::SchedulerPrefs::default())
            .expect("serialize default prefs");
        stuck_prefs["launch_profile"] =
            serde_json::json!({"agent_id":"claude","codex_fast_mode":true});
        std::fs::write(&path, stuck_prefs.to_string()).expect("write stuck prefs");
        let stuck = crate::load_scheduler_prefs(&path)
            .expect("load stuck prefs")
            .launch_profile
            .expect("head profile");
        assert_eq!(stuck.agent_id, "claude");

        // Step 4: Issues opens the wizard from the saved head
        // profile and launches.
        let previous_profiles = LaunchWizardPreviousProfiles::from_profile(Some(stuck.into()));
        let mut state = LaunchWizardState::open_with_previous_profiles(
            context(branch("feature/gui"), "feature/gui"),
            sample_agent_options(),
            Vec::new(),
            previous_profiles,
        );
        state.apply(LaunchWizardAction::SetAgent {
            agent_id: "claude".to_string(),
        });

        state.use_profile_launch_preferences();
        let config = state.build_launch_config().expect("launch config");
        assert_eq!(config.agent_id, gwt_agent::AgentId::ClaudeCode);
        assert!(
            !config.fast_mode,
            "a Codex Fast Mode opt-in must not reach a Claude launch"
        );
        assert!(!config.codex_fast_mode);
    }

    /// Issue #4777 AC-RUN4: a saved Windows shell reaches the launches Issues
    /// starts. Launch Agent keeps this machine's default (AC-RUN5).
    #[test]
    fn a_saved_windows_shell_reaches_a_launch_issues_starts() {
        let default = default_windows_shell_kind();
        let saved = if default == gwt_agent::WindowsShellKind::CommandPrompt {
            gwt_agent::WindowsShellKind::PowerShell7
        } else {
            gwt_agent::WindowsShellKind::CommandPrompt
        };
        for (shell, from_issues, expected) in [
            (Some(saved), true, saved),
            (Some(saved), false, default),
            (None, true, default),
        ] {
            let mut profile = crate::SchedulerLaunchProfile::from(
                &gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Codex).build(),
            );
            profile.windows_shell = shell;
            let mut state = LaunchWizardState::open_with_previous_profiles(
                context(branch("feature/gui"), "feature/gui"),
                sample_agent_options(),
                Vec::new(),
                LaunchWizardPreviousProfiles::from_profile(Some(profile.into())),
            );
            if from_issues {
                state.use_profile_launch_preferences();
            }
            assert_eq!(state.windows_shell, expected, "{shell:?} {from_issues}");
            let config = state.build_launch_config().expect("launch config");
            assert_eq!(config.windows_shell, cfg!(windows).then_some(expected));
        }
    }

    /// Issue #4777 AC-DK3: a project's own Docker values reach the launches
    /// Issues starts, on its list and in Automatic tiers alike.
    #[test]
    fn a_projects_docker_values_reach_a_launch_issues_starts() {
        use gwt_agent::DockerLifecycleIntent::{Recreate, Restart, Start};
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        for (service, lifecycle, expected) in [
            (None, None, ("app", Restart)),
            (Some("db"), None, ("db", Restart)),
            (Some("db"), Some(Recreate), ("db", Recreate)),
            // Not in the project's Docker setup any more.
            (Some("gone"), Some(Recreate), ("web", Start)),
        ] {
            let prefs = crate::SchedulerPrefs {
                execution_environments: vec![crate::ProjectExecutionEnvironment {
                    environment_id: "claude".into(),
                    tool: "claude".into(),
                    docker_service: service.map(str::to_string),
                    docker_lifecycle_intent: lifecycle,
                }],
                ..Default::default()
            };
            let candidate = serde_json::from_value(serde_json::json!({
                "agent_id": "claude", "runtime_target": "Docker",
                "docker_service": "app", "docker_lifecycle_intent": "Restart",
            }))
            .unwrap();
            let started =
                crate::execution_environments::candidate_as_started(&prefs, candidate, None);
            let previous = LaunchWizardPreviousProfiles::from_profile(Some(started.into()));
            let mut state = LaunchWizardState::open_with_previous_profiles(
                context(branch("feature/gui"), "feature/gui"),
                sample_agent_options(),
                Vec::new(),
                previous.clone(),
            );
            state.use_profile_launch_preferences();
            // The project's Docker setup is read after the launch opens,
            // and the service's state is never known by then.
            state.mark_runtime_context_unresolved();
            state.apply_runtime_context(LaunchWizardHydration {
                selected_branch: None,
                normalized_branch_name: "feature/gui".into(),
                worktree_path: None,
                quick_start_root: home.path().to_path_buf(),
                docker_context: Some(DockerWizardContext {
                    services: vec!["web".into(), "app".into(), "db".into()],
                    suggested_service: Some("web".into()),
                }),
                docker_service_status: gwt_docker::ComposeServiceStatus::Unknown,
                agent_options: sample_agent_options(),
                quick_start_entries: Vec::new(),
                previous_profiles: Some(previous),
                open_branch_candidates: Vec::new(),
            });
            let config = state.build_launch_config().expect("launch config");
            assert_eq!(
                (
                    config.docker_service.as_deref().unwrap(),
                    config.docker_lifecycle_intent
                ),
                expected,
                "{service:?} {lifecycle:?}"
            );
        }
    }

    /// Issue #4228 AC-4: the restore path reads the Fast Mode of the agent the
    /// saved profile itself names. A profile recovered under a different agent
    /// key (a stale map entry, or a head profile whose agent was rewritten
    /// without clearing the bit) must not decide this agent's Fast Mode.
    #[test]
    fn previous_profile_fast_mode_is_ignored_when_it_names_another_agent() {
        let codex_config = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Codex)
            .fast_mode(true)
            .build();
        let mismatched: LaunchWizardPreviousProfile =
            crate::SchedulerLaunchProfile::from(&codex_config).into();
        assert_eq!(mismatched.agent_id, "codex");
        assert!(mismatched.fast_mode);

        // The profile still says "codex" while sitting under the Claude key.
        let previous_profiles = LaunchWizardPreviousProfiles {
            default_agent_id: None,
            by_agent: std::collections::HashMap::from([("claude".to_string(), mismatched)]),
            repo_local: None,
        };
        let mut state = LaunchWizardState::open_with_previous_profiles(
            context(branch("feature/gui"), "feature/gui"),
            sample_agent_options(),
            Vec::new(),
            previous_profiles,
        );
        state.apply(LaunchWizardAction::SetAgent {
            agent_id: "claude".to_string(),
        });

        state.use_profile_launch_preferences();
        let config = state.build_launch_config().expect("launch config");
        assert_eq!(config.agent_id, gwt_agent::AgentId::ClaudeCode);
        assert!(
            !config.fast_mode,
            "the restore path must read only the target agent's own Fast Mode"
        );
    }

    #[test]
    fn shell_target_hides_agent_specific_controls_and_builds_shell_request() {
        let mut ctx = context(branch("feature/gui"), "feature/gui");
        ctx.worktree_path = Some(PathBuf::from("/tmp/repo-feature"));
        let mut state = LaunchWizardState::open_with(ctx, sample_agent_options(), Vec::new());

        state.apply(LaunchWizardAction::SetLaunchTarget {
            target: LaunchTargetKind::Shell,
        });

        let view = state.view();
        assert_eq!(view.selected_launch_target, "shell");
        assert!(!view.show_agent_settings);
        assert!(!view.show_execution_mode);
        assert!(!view.show_skip_permissions);
        assert!(view
            .launch_summary
            .iter()
            .any(|item| item.label == "Target" && item.value == "Shell"));
        assert!(!view.launch_summary.iter().any(|item| item.label == "Agent"));

        match state.build_launch_request().expect("shell launch request") {
            LaunchWizardLaunchRequest::Shell(config) => {
                assert_eq!(
                    config.working_dir.as_deref(),
                    Some(Path::new("/tmp/repo-feature"))
                );
                assert_eq!(config.branch.as_deref(), Some("feature/gui"));
                assert_eq!(config.display_name, "Shell");
                assert_eq!(config.runtime_target, gwt_agent::LaunchRuntimeTarget::Host);
            }
            other => panic!("expected shell launch request, got {other:?}"),
        }
    }

    #[test]
    fn windows_shell_selection_flows_to_agent_and_shell_launch_requests() {
        let mut ctx = context(branch("feature/gui"), "feature/gui");
        ctx.worktree_path = Some(PathBuf::from("/tmp/repo-feature"));
        let mut state = LaunchWizardState::open_with(ctx, sample_agent_options(), Vec::new());

        state.apply(LaunchWizardAction::SetWindowsShell {
            shell: gwt_agent::WindowsShellKind::PowerShell7,
        });

        let view = state.view();
        assert_eq!(view.windows_shell_options.len(), 3);
        assert!(view
            .windows_shell_options
            .iter()
            .any(|option| option.label == "PowerShell 7"));
        if cfg!(windows) {
            assert_eq!(
                view.selected_windows_shell.as_deref(),
                Some("power_shell_7")
            );
            assert!(view
                .launch_summary
                .iter()
                .any(|item| item.label == "Shell" && item.value == "PowerShell 7"));
        } else {
            assert_eq!(view.selected_windows_shell.as_deref(), None);
        }

        let config = state.build_launch_config().expect("agent config");
        if cfg!(windows) {
            assert_eq!(
                config.windows_shell,
                Some(gwt_agent::WindowsShellKind::PowerShell7)
            );
        } else {
            assert_eq!(config.windows_shell, None);
        }

        state.apply(LaunchWizardAction::SetLaunchTarget {
            target: LaunchTargetKind::Shell,
        });

        match state.build_launch_request().expect("shell request") {
            LaunchWizardLaunchRequest::Shell(config) => {
                if cfg!(windows) {
                    assert_eq!(
                        config.windows_shell,
                        Some(gwt_agent::WindowsShellKind::PowerShell7)
                    );
                } else {
                    assert_eq!(config.windows_shell, None);
                }
            }
            other => panic!("expected shell launch request, got {other:?}"),
        }
    }

    #[test]
    fn docker_runtime_omits_windows_shell_from_launch_requests() {
        let mut ctx = context(branch("feature/gui"), "feature/gui");
        ctx.docker_context = Some(DockerWizardContext {
            services: vec!["api".to_string()],
            suggested_service: Some("api".to_string()),
        });
        let mut state = LaunchWizardState::open_with(ctx, sample_agent_options(), Vec::new());

        state.apply(LaunchWizardAction::SetWindowsShell {
            shell: gwt_agent::WindowsShellKind::CommandPrompt,
        });
        state.apply(LaunchWizardAction::SetRuntimeTarget {
            target: gwt_agent::LaunchRuntimeTarget::Docker,
        });

        let config = state.build_launch_config().expect("agent config");
        assert_eq!(
            config.runtime_target,
            gwt_agent::LaunchRuntimeTarget::Docker
        );
        assert_eq!(config.windows_shell, None);

        state.apply(LaunchWizardAction::SetLaunchTarget {
            target: LaunchTargetKind::Shell,
        });
        match state.build_launch_request().expect("shell request") {
            LaunchWizardLaunchRequest::Shell(config) => {
                assert_eq!(
                    config.runtime_target,
                    gwt_agent::LaunchRuntimeTarget::Docker
                );
                assert_eq!(config.windows_shell, None);
            }
            other => panic!("expected shell launch request, got {other:?}"),
        }
    }

    #[test]
    fn the_initial_prompt_goes_where_each_tool_takes_it() {
        let worktree = tempdir().unwrap();
        let mut options = sample_agent_options();
        for id in ["hermes", "opencode", "openclaw"] {
            options.push(AgentOption {
                id: id.to_string(),
                name: id.to_string(),
                available: true,
                installed_version: None,
                custom_agent: None,
            });
        }
        let mut state = LaunchWizardState::open_with(
            context(branch("work/issue-6868"), "work/issue-6868"),
            options,
            Vec::new(),
        );
        for (id, flag) in [
            ("hermes", None),
            ("opencode", Some("--prompt")),
            ("openclaw", Some("--message")),
        ] {
            state.set_agent_id(id);
            for prompt in ["$gwt-execute #6868".to_string(), "task\n".repeat(1_000)] {
                state.initial_prompt = prompt.clone();
                let mut config = state.build_launch_config().unwrap();
                let file =
                    crate::launch_runtime::prepare_initial_prompt(&mut config, worktree.path())
                        .unwrap();
                let given = match flag {
                    Some(flag) => {
                        let [.., before, given] = config.args.as_slice() else {
                            panic!("{:?}", config.args);
                        };
                        assert_eq!(before, flag);
                        assert_eq!(config.args.iter().filter(|arg| *arg == flag).count(), 1);
                        given
                    }
                    // `--query` would answer once and exit.
                    None => {
                        assert!(!config.args.iter().any(|arg| arg == "--query"));
                        &config.env_vars[gwt_agent::HERMES_INITIAL_PROMPT_ENV]
                    }
                };
                match file {
                    Some(file) => {
                        assert_eq!(std::fs::read_to_string(&*file).unwrap(), prompt);
                        assert!(given.contains(file.to_str().unwrap()));
                    }
                    None => assert_eq!(*given, prompt),
                }
            }
        }
    }

    /// Issue #9072: a bare prompt ends a Qwen Code session after one answer,
    /// and ZCode's prompt argument runs it headless without approvals.
    #[test]
    fn initial_prompt_keeps_qwen_code_interactive_and_is_refused_for_zcode() {
        let mut options = sample_agent_options();
        for (id, name) in [("qwen", "Qwen Code"), ("zcode", "ZCode")] {
            options.push(AgentOption {
                id: id.to_string(),
                name: name.to_string(),
                available: true,
                installed_version: None,
                custom_agent: None,
            });
        }
        let mut state = LaunchWizardState::open_with(
            context(branch("feature/gui"), "feature/gui"),
            options,
            Vec::new(),
        );
        state.initial_prompt = "explain this".to_string();
        state.set_agent_id("qwen");
        let config = state.build_launch_config().unwrap();
        assert!(config
            .args
            .ends_with(&["--prompt-interactive".into(), "explain this".into()]));

        state.set_agent_id("zcode");
        let error = state.build_launch_config().unwrap_err();
        assert!(error.contains("ZCode cannot start with a task"), "{error}");
        state.initial_prompt.clear();
        assert!(state.build_launch_config().unwrap().args.is_empty());
    }

    /// issue-window-sole-work-surface FR-072: the note of the task follows what
    /// was typed, and a tool that takes no words still starts.
    #[test]
    fn the_start_note_of_the_task_goes_with_what_was_typed() {
        let mut options = sample_agent_options();
        options.push(AgentOption {
            id: "zcode".to_string(),
            name: "ZCode".to_string(),
            available: true,
            installed_version: None,
            custom_agent: None,
        });
        let mut state = LaunchWizardState::open_with(
            context(branch("work/issue-7"), "work/issue-7"),
            options,
            Vec::new(),
        );
        state.start_note = "\n\nThe note.".to_string();
        let last = |state: &LaunchWizardState| {
            state
                .build_launch_config()
                .unwrap()
                .args
                .last()
                .cloned()
                .unwrap()
        };
        assert_eq!(last(&state), "The note.");
        state.initial_prompt = " Start here. ".to_string();
        assert_eq!(last(&state), "Start here.\n\nThe note.");
        state.initial_prompt.clear();
        state.set_agent_id("zcode");
        assert!(state.build_launch_config().unwrap().args.is_empty());
    }

    #[test]
    fn build_launch_config_maps_hermes_launch_options() {
        let mut options = sample_agent_options();
        options.push(AgentOption {
            id: "hermes".to_string(),
            name: "Hermes Agent".to_string(),
            available: true,
            installed_version: Some("1.0.0".to_string()),
            custom_agent: None,
        });
        let mut state = LaunchWizardState::open_with(
            context(branch("feature/gui"), "feature/gui"),
            options,
            Vec::new(),
        );
        state.set_agent_id("hermes");
        state.apply(LaunchWizardAction::SetModel {
            model: "anthropic/claude-sonnet-4".to_string(),
        });
        state.apply(LaunchWizardAction::SetHermesOption {
            field: "provider".to_string(),
            value: "openrouter".to_string(),
        });
        state.apply(LaunchWizardAction::SetHermesOption {
            field: "profile".to_string(),
            value: "work".to_string(),
        });
        state.apply(LaunchWizardAction::SetHermesOption {
            field: "toolsets".to_string(),
            value: "fs,web".to_string(),
        });
        state.apply(LaunchWizardAction::SetHermesOption {
            field: "skills".to_string(),
            value: "gwt-execute".to_string(),
        });
        state.apply(LaunchWizardAction::SetHermesOption {
            field: "max_turns".to_string(),
            value: "40".to_string(),
        });
        state.apply(LaunchWizardAction::SetHermesSafeMode { enabled: true });

        let config = state.build_launch_config().expect("hermes launch config");
        assert_eq!(config.agent_id, gwt_agent::AgentId::Hermes);
        let has_pair =
            |flag: &str, val: &str| config.args.windows(2).any(|p| p[0] == flag && p[1] == val);
        assert!(has_pair("--provider", "openrouter"));
        assert!(has_pair("--model", "anthropic/claude-sonnet-4"));
        assert!(has_pair("--profile", "work"));
        assert!(has_pair("--toolsets", "fs,web"));
        assert!(has_pair("--skills", "gwt-execute"));
        assert!(has_pair("--max-turns", "40"));
        assert!(config.args.contains(&"--safe-mode".to_string()));
    }

    #[test]
    fn hermes_options_are_exposed_in_settings_view_for_hermes_only() {
        let mut options = sample_agent_options();
        options.push(AgentOption {
            id: "hermes".to_string(),
            name: "Hermes Agent".to_string(),
            available: true,
            installed_version: Some("1.0.0".to_string()),
            custom_agent: None,
        });
        let mut state = LaunchWizardState::open_with(
            context(branch("feature/gui"), "feature/gui"),
            options,
            Vec::new(),
        );
        state.mark_runtime_context_unresolved();
        state.apply(LaunchWizardAction::UseStartMethod {
            method: LaunchWizardStartMethodKind::ConfigureAndStart,
        });

        state.apply(LaunchWizardAction::SetAgent {
            agent_id: "hermes".to_string(),
        });
        state.set_hermes_launch_choices(gwt_skills::HermesLaunchChoices {
            providers: vec!["zai".to_string(), "ollama-launch".to_string()],
            ..Default::default()
        });
        state.apply(LaunchWizardAction::SetHermesOption {
            field: "provider".to_string(),
            value: "openrouter".to_string(),
        });

        let view = state.view();
        assert!(
            view.show_hermes_options,
            "Hermes settings section must be shown for the Hermes agent"
        );
        assert_eq!(view.hermes_provider, "openrouter");
        // Provider options come from the user's config, not a hardcoded list.
        assert_eq!(view.hermes_provider_options, vec!["zai", "ollama-launch"]);

        state.apply(LaunchWizardAction::SetAgent {
            agent_id: "claude".to_string(),
        });
        assert!(
            !state.view().show_hermes_options,
            "non-Hermes agents must not show the Hermes section"
        );
    }

    // Issue #3863 AC-1/AC-2/AC-3: candidates enumerated from the user's
    // config are exposed per field, and model candidates follow the selected
    // provider (blank provider = config default provider).
    #[test]
    fn hermes_choice_options_follow_selected_provider() {
        let mut options = sample_agent_options();
        options.push(AgentOption {
            id: "hermes".to_string(),
            name: "Hermes Agent".to_string(),
            available: true,
            installed_version: Some("1.0.0".to_string()),
            custom_agent: None,
        });
        let mut state = LaunchWizardState::open_with(
            context(branch("feature/gui"), "feature/gui"),
            options,
            Vec::new(),
        );
        state.mark_runtime_context_unresolved();
        state.apply(LaunchWizardAction::UseStartMethod {
            method: LaunchWizardStartMethodKind::ConfigureAndStart,
        });
        state.apply(LaunchWizardAction::SetAgent {
            agent_id: "hermes".to_string(),
        });
        state.set_hermes_launch_choices(gwt_skills::HermesLaunchChoices {
            providers: vec!["zai".to_string(), "ollama-launch".to_string()],
            default_provider: Some("zai".to_string()),
            models_by_provider: [
                ("zai".to_string(), vec!["glm-5.2".to_string()]),
                ("ollama-launch".to_string(), vec!["qwen3.5".to_string()]),
            ]
            .into_iter()
            .collect(),
            profiles: vec!["concise".to_string(), "pirate".to_string()],
            toolsets: vec!["terminal".to_string(), "web".to_string()],
            skills: vec!["github".to_string()],
        });

        let view = state.view();
        assert_eq!(view.hermes_provider, "");
        assert_eq!(view.hermes_model_options, vec!["glm-5.2"]);
        assert_eq!(view.hermes_profile_options, vec!["concise", "pirate"]);
        assert_eq!(view.hermes_toolset_options, vec!["terminal", "web"]);
        assert_eq!(view.hermes_skill_options, vec!["github"]);

        state.apply(LaunchWizardAction::SetHermesOption {
            field: "provider".to_string(),
            value: "ollama-launch".to_string(),
        });
        assert_eq!(state.view().hermes_model_options, vec!["qwen3.5"]);

        // A free-text ("Other…") provider has no known models; the model
        // field degrades to config default + Other.
        state.apply(LaunchWizardAction::SetHermesOption {
            field: "provider".to_string(),
            value: "openrouter".to_string(),
        });
        assert!(state.view().hermes_model_options.is_empty());
    }

    #[test]
    fn hermes_needs_setup_flag_is_exposed_only_for_hermes() {
        let mut options = sample_agent_options();
        options.push(AgentOption {
            id: "hermes".to_string(),
            name: "Hermes Agent".to_string(),
            available: true,
            installed_version: Some("1.0.0".to_string()),
            custom_agent: None,
        });
        let mut state = LaunchWizardState::open_with(
            context(branch("feature/gui"), "feature/gui"),
            options,
            Vec::new(),
        );
        state.mark_runtime_context_unresolved();
        state.apply(LaunchWizardAction::UseStartMethod {
            method: LaunchWizardStartMethodKind::ConfigureAndStart,
        });
        state.set_agent_needs_configuration("hermes", true);

        state.apply(LaunchWizardAction::SetAgent {
            agent_id: "hermes".to_string(),
        });
        let view = state.view();
        assert!(view.hermes_needs_setup);
        // SPEC-3864 FR-006: the generic affordance carries the configure hint.
        let setup = view.agent_setup.expect("configure affordance");
        assert_eq!(setup.agent_id, "hermes");
        assert_eq!(setup.kind, "configure");
        assert!(setup.detail.contains("hermes setup"), "{}", setup.detail);

        // Non-Hermes agents never surface the needs-setup hint.
        state.apply(LaunchWizardAction::SetAgent {
            agent_id: "claude".to_string(),
        });
        assert!(!state.view().hermes_needs_setup);
    }

    #[test]
    fn opencode_options_expose_freetext_model_in_settings_view_for_opencode_only() {
        // SPEC-3151 FR-008: OpenCode shows a free-text provider/model field
        // (no fixed gwt model list) only when the OpenCode agent is selected.
        let mut options = sample_agent_options();
        options.push(AgentOption {
            id: "opencode".to_string(),
            name: "OpenCode".to_string(),
            available: true,
            installed_version: Some("1.0.0".to_string()),
            custom_agent: None,
        });
        let mut state = LaunchWizardState::open_with(
            context(branch("feature/gui"), "feature/gui"),
            options,
            Vec::new(),
        );
        state.mark_runtime_context_unresolved();
        state.apply(LaunchWizardAction::UseStartMethod {
            method: LaunchWizardStartMethodKind::ConfigureAndStart,
        });

        state.apply(LaunchWizardAction::SetAgent {
            agent_id: "opencode".to_string(),
        });
        // Free-text model is accepted without a fixed list (provider/model).
        state.apply(LaunchWizardAction::SetModel {
            model: "anthropic/claude-sonnet-4".to_string(),
        });

        let view = state.view();
        assert!(
            view.show_opencode_options,
            "OpenCode settings section must be shown for the OpenCode agent"
        );
        assert_eq!(view.selected_model, "anthropic/claude-sonnet-4");
        // OpenCode is not a Hermes-style provider/profile agent.
        assert!(!view.show_hermes_options);

        state.apply(LaunchWizardAction::SetAgent {
            agent_id: "claude".to_string(),
        });
        assert!(
            !state.view().show_opencode_options,
            "non-OpenCode agents must not show the OpenCode section"
        );
    }

    #[test]
    fn build_launch_config_maps_opencode_freetext_model() {
        // SPEC-3151 FR-008: the free-text model reaches the CLI as `--model`.
        let mut options = sample_agent_options();
        options.push(AgentOption {
            id: "opencode".to_string(),
            name: "OpenCode".to_string(),
            available: true,
            installed_version: Some("1.0.0".to_string()),
            custom_agent: None,
        });
        let mut state = LaunchWizardState::open_with(
            context(branch("feature/gui"), "feature/gui"),
            options,
            Vec::new(),
        );
        state.set_agent_id("opencode");
        state.apply(LaunchWizardAction::SetModel {
            model: "anthropic/claude-sonnet-4".to_string(),
        });

        let config = state.build_launch_config().expect("opencode launch config");
        assert_eq!(config.agent_id, gwt_agent::AgentId::OpenCode);
        assert!(config
            .args
            .windows(2)
            .any(|p| p[0] == "--model" && p[1] == "anthropic/claude-sonnet-4"));
    }

    #[test]
    fn opencode_needs_setup_flag_is_exposed_only_for_opencode() {
        // SPEC-3151 FR-009: the non-blocking needs-setup hint only surfaces for
        // the OpenCode agent.
        let mut options = sample_agent_options();
        options.push(AgentOption {
            id: "opencode".to_string(),
            name: "OpenCode".to_string(),
            available: true,
            installed_version: Some("1.0.0".to_string()),
            custom_agent: None,
        });
        let mut state = LaunchWizardState::open_with(
            context(branch("feature/gui"), "feature/gui"),
            options,
            Vec::new(),
        );
        state.mark_runtime_context_unresolved();
        state.apply(LaunchWizardAction::UseStartMethod {
            method: LaunchWizardStartMethodKind::ConfigureAndStart,
        });
        state.set_agent_needs_configuration("opencode", true);

        state.apply(LaunchWizardAction::SetAgent {
            agent_id: "opencode".to_string(),
        });
        let view = state.view();
        assert!(view.opencode_needs_setup);
        let setup = view.agent_setup.expect("configure affordance");
        assert_eq!(setup.agent_id, "opencode");
        assert_eq!(setup.kind, "configure");
        assert!(setup.detail.contains("auth login"), "{}", setup.detail);

        // Non-OpenCode agents never surface the needs-setup hint.
        state.apply(LaunchWizardAction::SetAgent {
            agent_id: "claude".to_string(),
        });
        assert!(!state.view().opencode_needs_setup);
    }

    fn uninstalled_antigravity_state() -> LaunchWizardState {
        let mut options = sample_agent_options();
        options.push(AgentOption {
            id: "agy".to_string(),
            name: "Antigravity CLI".to_string(),
            available: false,
            installed_version: None,
            custom_agent: None,
        });
        let mut ctx = context(branch("feature/gui"), "feature/gui");
        ctx.worktree_path = Some(PathBuf::from("/tmp/repo-feature"));
        let mut state = LaunchWizardState::open_with(ctx, options, Vec::new());
        state.mark_runtime_context_unresolved();
        state.apply(LaunchWizardAction::UseStartMethod {
            method: LaunchWizardStartMethodKind::ConfigureAndStart,
        });
        state.apply(LaunchWizardAction::SetAgent {
            agent_id: "agy".to_string(),
        });
        state
    }

    fn antigravity_install_command() -> String {
        gwt_agent::builtin_agent_descriptor_for_command("agy")
            .and_then(|descriptor| descriptor.distribution.install_shell_command())
            .expect("Antigravity has an installer")
    }

    /// SPEC-3864 FR-005 / FR-013 (AC-5): an uninstalled pre-install agent
    /// exposes an install affordance.
    #[test]
    fn uninstalled_preinstall_agent_exposes_install_affordance() {
        let state = uninstalled_antigravity_state();
        let view = state.view();
        assert_eq!(view.selected_agent_id, "agy");
        let setup = view.agent_setup.expect("install affordance");
        assert_eq!(setup.agent_id, "agy");
        assert_eq!(setup.kind, "install");
        assert!(setup.title.contains("not installed"), "{}", setup.title);
        assert!(
            setup.detail.contains(&antigravity_install_command()),
            "{}",
            setup.detail
        );
        assert_eq!(
            setup.action_label.as_deref(),
            Some("Install Antigravity CLI")
        );
        let agy = view
            .agent_options
            .iter()
            .find(|option| option.value == "agy")
            .expect("agy option");
        assert_eq!(agy.description.as_deref(), Some("Not installed"));
    }

    fn uninstalled_openclaw_state() -> LaunchWizardState {
        let mut options = sample_agent_options();
        options.push(AgentOption {
            id: "openclaw".to_string(),
            name: "OpenClaw".to_string(),
            available: false,
            installed_version: None,
            custom_agent: None,
        });
        let mut ctx = context(branch("feature/gui"), "feature/gui");
        ctx.worktree_path = Some(PathBuf::from("/tmp/repo-feature"));
        let mut state = LaunchWizardState::open_with(ctx, options, Vec::new());
        state.mark_runtime_context_unresolved();
        state.apply(LaunchWizardAction::UseStartMethod {
            method: LaunchWizardStartMethodKind::ConfigureAndStart,
        });
        state.apply(LaunchWizardAction::SetAgent {
            agent_id: "openclaw".to_string(),
        });
        state
    }

    /// SPEC-1921 AS-1921-A: OpenClaw is not on PATH. Its npm package no
    /// longer makes it launchable, so the wizard refuses instead of starting
    /// it through a package runner.
    #[test]
    fn uninstalled_npm_routed_agent_is_refused_instead_of_using_a_package_runner() {
        let state = uninstalled_openclaw_state();
        assert_eq!(state.view().selected_agent_id, "openclaw");

        let error = state
            .build_launch_config()
            .expect_err("an uninstalled agent has nothing to launch");
        assert!(error.contains("OpenClaw"), "{error}");
        assert!(error.contains("not installed"), "{error}");
    }

    /// SPEC-3864 Scenario 1: launching an agent with neither `Installed` nor
    /// `latest` is refused inside the wizard, so it never reaches
    /// `Launch failed before PTY started`.
    #[test]
    fn submit_refuses_agent_without_installed_or_latest_route() {
        let mut state = uninstalled_antigravity_state();
        let error = state
            .build_launch_config()
            .expect_err("no launchable route must refuse");
        assert!(error.contains("Antigravity CLI"), "{error}");
        assert!(error.contains("not installed"), "{error}");
        state.apply(LaunchWizardAction::Submit);
        assert!(
            state.completion.is_none(),
            "submit must not produce a launch: {:?}",
            state.completion
        );
        assert!(state
            .error
            .as_deref()
            .is_some_and(|e| e.contains("not installed")));
    }

    /// SPEC-3864 FR-007: the install affordance runs the descriptor's install
    /// command in an in-pane host shell.
    #[test]
    fn run_agent_setup_for_install_route_launches_installer_shell() {
        let mut state = uninstalled_antigravity_state();
        state.branch_name = "work/issue-42".to_string();
        state.apply(LaunchWizardAction::RunAgentSetup);
        match state.completion.as_ref() {
            Some(LaunchWizardCompletion::Launch(request)) => match request.as_ref() {
                LaunchWizardLaunchRequest::Shell(config) => {
                    assert_eq!(config.display_name, "Antigravity CLI Setup");
                    assert_eq!(
                        (&config.branch, &config.base_branch),
                        (&None, &None),
                        "an installer must not create the wizard's branch and worktree"
                    );
                    assert_eq!(config.runtime_target, gwt_agent::LaunchRuntimeTarget::Host);
                    assert_eq!(config.working_dir, state.context.worktree_path);
                    let args = config
                        .command_args_override
                        .as_ref()
                        .expect("command args override");
                    // On Windows the command names its own shell, which becomes
                    // the program and leaves the script as an argument.
                    let command = antigravity_install_command();
                    assert!(
                        args.iter().any(|arg| arg.contains(&command)
                            || (arg.contains("antigravity.google")
                                && command.contains(arg.as_str()))),
                        "{args:?}"
                    );
                    assert!(config.command_override.is_some());
                }
                other => panic!("expected shell launch request, got {other:?}"),
            },
            other => panic!("expected launch completion, got {other:?}"),
        }
    }

    #[test]
    fn installed_preference_setup_runs_install_and_update_in_host_shell() {
        for agent in ["claude", "codex"] {
            for available in [false, true] {
                let mut options = sample_agent_options();
                options
                    .iter_mut()
                    .find(|option| option.id == agent)
                    .unwrap()
                    .available = available;
                let mut state = LaunchWizardState::open_with(
                    context(branch("feature/gui"), "feature/gui"),
                    options,
                    Vec::new(),
                );
                state.mark_runtime_context_unresolved();
                state.apply(LaunchWizardAction::UseStartMethod {
                    method: LaunchWizardStartMethodKind::ConfigureAndStart,
                });
                state.set_agent_id(agent);
                let setup_detail = state.view().agent_setup.unwrap().detail;
                if available {
                    assert!(setup_detail.contains("background"));
                    assert!(setup_detail.contains("updated version here"));
                } else {
                    assert!(setup_detail.contains("host shell pane"));
                    assert!(setup_detail.contains("Restart gwt"));
                }
                let draft = (
                    state.model.clone(),
                    state.reasoning.clone(),
                    state.runtime_target,
                );
                state.apply(LaunchWizardAction::RunAgentSetup);
                if available {
                    assert_eq!(
                        state.launch_target,
                        LaunchTargetKind::Agent,
                        "a CLI update must preserve the Agent Settings draft"
                    );
                }
                let config = match state.completion.take().expect("setup completion") {
                    LaunchWizardCompletion::UpdateAgent { agent_id, config } if available => {
                        assert_eq!(agent_id, agent);
                        assert!(state.agent_update_pending());
                        assert!(!state.view().primary_action_enabled);
                        assert!(state
                            .view()
                            .agent_setup
                            .unwrap()
                            .status
                            .unwrap()
                            .contains("Updating"));
                        let mut detected = state.selected_agent().unwrap().clone();
                        detected.installed_version = Some("9.9.9".to_string());
                        state.finish_agent_update(Ok(detected));
                        assert!(!state.agent_update_pending());
                        assert!(state
                            .view()
                            .agent_setup
                            .unwrap()
                            .status
                            .unwrap()
                            .contains("9.9.9"));
                        assert_eq!(
                            (
                                state.model.clone(),
                                state.reasoning.clone(),
                                state.runtime_target
                            ),
                            draft
                        );
                        state.apply(LaunchWizardAction::RunAgentSetup);
                        state.completion.take();
                        state.finish_agent_update(Err("installer failed".to_string()));
                        assert!(state
                            .view()
                            .agent_setup
                            .unwrap()
                            .status
                            .unwrap()
                            .contains("installer failed"));
                        config
                    }
                    LaunchWizardCompletion::Launch(request) if !available => match *request {
                        LaunchWizardLaunchRequest::Shell(config) => config,
                        _ => panic!("expected installer shell"),
                    },
                    other => panic!("unexpected setup completion: {other:?}"),
                };
                let args = config.command_args_override.unwrap();
                if agent == "codex" {
                    assert_eq!(args.last().unwrap(), "npm install -g @openai/codex");
                } else if available {
                    assert_eq!(args.last().unwrap(), "claude update");
                } else {
                    assert!(args.last().unwrap().contains("https://claude.ai/install."));
                }
                assert_eq!(config.runtime_target, gwt_agent::LaunchRuntimeTarget::Host);
            }
        }
    }

    /// SPEC-3864 FR-006: a synthetic setup request for an agent that needs
    /// nothing is an error, not a silent no-op launch.
    #[test]
    fn run_agent_setup_without_affordance_reports_error() {
        let mut state = LaunchWizardState::open_with(
            context(branch("feature/gui"), "feature/gui"),
            vec![AgentOption {
                id: "openclaw".into(),
                name: "OpenClaw".into(),
                available: true,
                installed_version: Some("1.0.0".into()),
                custom_agent: None,
            }],
            Vec::new(),
        );
        state.set_agent_id("openclaw");
        state.apply(LaunchWizardAction::RunAgentSetup);
        assert!(state.completion.is_none());
        assert!(state.error.is_some(), "expected an error");
    }

    #[test]
    fn run_opencode_setup_yields_shell_completion_with_auth_login_command() {
        // Keep both runner lookups on the same PATH while detection fixtures
        // temporarily replace the process environment in parallel tests.
        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // SPEC-3151 FR-010 / SPEC-3864 FR-006: the generic in-pane setup
        // launcher produces a Host shell launch running
        // `<opencode runner> auth login` from the descriptor's setup args.
        let mut options = sample_agent_options();
        options.push(AgentOption {
            id: "opencode".to_string(),
            name: "OpenCode".to_string(),
            available: true,
            installed_version: Some("1.0.0".to_string()),
            custom_agent: None,
        });
        let mut ctx = context(branch("feature/gui"), "feature/gui");
        ctx.worktree_path = Some(PathBuf::from("/tmp/repo-feature"));
        let mut state = LaunchWizardState::open_with(ctx, options, Vec::new());
        state.set_agent_id("opencode");
        state.set_agent_needs_configuration("opencode", true);

        state.apply(LaunchWizardAction::RunAgentSetup);

        match state.completion.as_ref() {
            Some(LaunchWizardCompletion::Launch(request)) => match request.as_ref() {
                LaunchWizardLaunchRequest::Shell(config) => {
                    assert_eq!(config.display_name, "OpenCode Setup");
                    assert_eq!(config.runtime_target, gwt_agent::LaunchRuntimeTarget::Host);
                    assert_eq!(
                        config.working_dir.as_deref(),
                        Some(Path::new("/tmp/repo-feature"))
                    );
                    // SPEC-1921 AS-1921-A: setup runs the resolved
                    // executable, not a package runner.
                    assert_eq!(config.command_override.as_deref(), Some("opencode"));
                    assert_eq!(
                        config.command_args_override.as_deref(),
                        Some(&["auth".to_string(), "login".to_string()][..])
                    );
                }
                other => panic!("expected shell launch request, got {other:?}"),
            },
            other => panic!("expected launch completion, got {other:?}"),
        }
    }

    #[test]
    fn run_agent_setup_action_deserializes_from_frontend_wire_tags() {
        // SPEC-3864 FR-006: the frontend dispatches `{"kind":"run_agent_setup"}`;
        // the SPEC-3151 `run_opencode_setup` tag stays accepted as an alias.
        let action: LaunchWizardAction =
            serde_json::from_str(r#"{"kind":"run_agent_setup"}"#).expect("deserialize action");
        assert_eq!(action, LaunchWizardAction::RunAgentSetup);
        // Default snake_case would produce `run_open_code_setup`, so the variant
        // carries an explicit serde rename; this locks the wire contract.
        let action: LaunchWizardAction =
            serde_json::from_str(r#"{"kind":"run_opencode_setup"}"#).expect("deserialize action");
        assert_eq!(action, LaunchWizardAction::RunAgentSetup);
    }

    #[test]
    fn build_launch_config_preserves_linked_issue_number() {
        let mut ctx = context(branch("feature/gui"), "feature/gui");
        ctx.linked_issue_number = Some(1234);

        let state = LaunchWizardState::open_with(ctx, sample_agent_options(), Vec::new());

        let config = state.build_launch_config().expect("config");

        assert_eq!(config.linked_issue_number, Some(1234));
    }

    #[test]
    fn legacy_backend_requires_manual_registration_without_changing_config() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("config.toml");
        let fixture = include_str!("../../playwright/fixtures/legacy-backend-config.toml");
        std::fs::write(&path, fixture).expect("write pre-floor fixture");
        let agents = gwt_agent::load_custom_agents_from_path(&path).expect("read legacy data");
        let mut state = LaunchWizardState::open_with(
            context(branch("feature/gui"), "feature/gui"),
            build_agent_options(Vec::new(), agents),
            Vec::new(),
        );
        state.set_agent_id("legacy-cc");

        assert_eq!(
            state
                .build_launch_config()
                .expect_err("manual registration required"),
            "Legacy backend settings are not migrated automatically. Register the provider again in Settings."
        );
        assert_eq!(std::fs::read_to_string(path).unwrap(), fixture);
    }

    #[test]
    fn build_launch_config_for_custom_agent_uses_stored_definition() {
        let dir = tempdir().expect("tempdir");
        let custom_path = dir.path().join("custom-agent");
        std::fs::write(&custom_path, "echo custom").expect("write custom agent stub");

        let mut state = LaunchWizardState::open_with(
            context(branch("feature/gui"), "feature/gui"),
            build_agent_options(
                Vec::new(),
                vec![sample_custom_agent(
                    "proxy-agent",
                    "Claude Proxy",
                    gwt_agent::custom::CustomAgentType::Path,
                    custom_path.display().to_string(),
                )],
            ),
            Vec::new(),
        );
        state.set_agent_id("proxy-agent");
        state.set_execution_mode("resume");
        state.resume_session_id = Some("resume-1".to_string());
        state.skip_permissions = true;

        let config = state.build_launch_config().expect("custom launch config");

        assert_eq!(config.command, custom_path.display().to_string());
        assert_eq!(config.display_name, "Claude Proxy");
        assert!(config.args.contains(&"--serve".to_string()));
        assert!(config.args.contains(&"--resume".to_string()));
        // Issue #3462: Resume inherits the Skip Permissions preference.
        assert!(config.skip_permissions);
        assert!(
            config.args.contains(&"--unsafe".to_string()),
            "a Resume launch must carry the custom agent skip-permissions args"
        );
        assert_eq!(
            config.env_vars.get("API_KEY").map(String::as_str),
            Some("secret")
        );
    }

    #[test]
    fn build_launch_config_allows_configured_custom_agent_without_host_detection() {
        let missing_path = PathBuf::from("/tmp/nonexistent-custom-agent");
        let mut state = LaunchWizardState::open_with(
            context(branch("feature/gui"), "feature/gui"),
            build_agent_options(
                Vec::new(),
                vec![sample_custom_agent(
                    "missing-agent",
                    "Missing Agent",
                    gwt_agent::custom::CustomAgentType::Path,
                    missing_path.display().to_string(),
                )],
            ),
            Vec::new(),
        );
        state.set_agent_id("missing-agent");

        let config = state
            .build_launch_config()
            .expect("configured custom agent should reach runtime preparation");
        assert_eq!(config.command, missing_path.display().to_string());
        assert_eq!(config.display_name, "Missing Agent");
    }

    #[test]
    fn select_existing_branch_continues_on_branch_without_new_work_branch() {
        // SPEC-2359 US-83 / FR-444: picking an existing branch in the wizard
        // switches out of "new work branch" mode and produces a launch config
        // that continues on the branch itself (branch=X, no base) so
        // resolve_launch_worktree_request materializes it via create_from_remote.
        let mut state = LaunchWizardState::open_with(
            context(branch("develop"), "develop"),
            sample_agent_options(),
            Vec::new(),
        );
        state.apply(LaunchWizardAction::SetBranchMode { create_new: true });
        assert!(state.is_new_branch, "starts in new-work-branch mode");

        state.apply(LaunchWizardAction::SelectExistingBranch {
            branch_name: "origin/feature-foo".to_string(),
        });
        assert!(
            state.error.is_none(),
            "selecting a fresh branch must not error"
        );
        assert!(
            !state.is_new_branch,
            "continue-on-branch clears new-branch mode"
        );

        let config = state.build_launch_config().expect("launch config");
        assert_eq!(
            config.branch.as_deref(),
            Some("feature-foo"),
            "origin/ prefix is normalized to the local branch name"
        );
        assert!(
            config.base_branch.is_none(),
            "continue-on-branch must not set a base branch (no new work/* is minted)"
        );
    }

    #[test]
    fn open_branch_candidates_are_exposed_in_view_and_selectable() {
        // SPEC-2359 US-83 / FR-444: the wizard view carries the existing-branch
        // picker candidates, and selecting one continues on that branch.
        let mut state = LaunchWizardState::open_with(
            context(branch("develop"), "develop"),
            sample_agent_options(),
            Vec::new(),
        );
        state.open_branch_candidates = vec!["origin/feature-foo".to_string()];

        let view = state.view();
        assert_eq!(
            view.open_branch_candidates,
            vec!["origin/feature-foo".to_string()],
            "the view exposes picker candidates for the frontend"
        );

        state.apply(LaunchWizardAction::SelectExistingBranch {
            branch_name: "origin/feature-foo".to_string(),
        });
        let config = state.build_launch_config().expect("launch config");
        assert_eq!(config.branch.as_deref(), Some("feature-foo"));
        assert!(config.base_branch.is_none());
    }

    #[test]
    fn select_existing_branch_rejects_protected_base() {
        // SPEC-2359 US-83 / FR-446: the new-path backend guard refuses a
        // protected base branch even if the UI eligibility filter were bypassed.
        let mut state = LaunchWizardState::open_with(
            context(branch("develop"), "develop"),
            sample_agent_options(),
            Vec::new(),
        );

        state.apply(LaunchWizardAction::SelectExistingBranch {
            branch_name: "origin/develop".to_string(),
        });

        assert!(
            state.error.is_some(),
            "a protected base branch must be rejected on the continue-on-branch path"
        );
    }

    /// SPEC-3214 T-042 (FR-010): the ExistingBranch wizard mode opens as a
    /// standalone picker — no reserved work/* branch and no start methods
    /// until a branch is selected — and `SelectExistingBranch` flips it into
    /// the normal continue-on-branch launch (US-83 mechanics unchanged).
    #[test]
    fn open_existing_branch_mode_requires_branch_selection_before_launch() {
        let mut state = LaunchWizardState::open_existing_branch_with_previous_profiles(
            context(branch("develop"), ""),
            sample_agent_options(),
            Vec::new(),
            LaunchWizardPreviousProfiles::default(),
        );

        let view = state.view();
        assert_eq!(view.mode, LaunchWizardMode::ExistingBranch);
        assert_eq!(view.title, "Open existing branch");
        assert!(view.branch_name.is_empty(), "no reserved branch name");
        assert!(
            view.start_methods.is_empty(),
            "start methods stay hidden until a branch is selected"
        );
        assert!(
            state.build_launch_config().is_err(),
            "launching without a selected branch must be rejected"
        );

        state.apply(LaunchWizardAction::SelectExistingBranch {
            branch_name: "origin/feature-foo".to_string(),
        });
        assert!(
            state.error.is_none(),
            "selecting a candidate must not error"
        );
        let view = state.view();
        assert!(
            !view.start_methods.is_empty(),
            "start methods appear once a branch is selected"
        );

        let config = state.build_launch_config().expect("launch config");
        assert_eq!(config.branch.as_deref(), Some("feature-foo"));
        assert!(config.base_branch.is_none());
        assert!(!config.is_ephemeral, "continue-on-branch is not ephemeral");
    }

    #[test]
    fn build_launch_config_rejects_loading_state() {
        let state = LaunchWizardState::open_loading(
            context(branch("feature/gui"), "feature/gui"),
            Vec::new(),
        );

        let error = state
            .build_launch_config()
            .expect_err("loading must block launch");
        assert_eq!(error, "Launch options are still loading");
    }

    fn assert_launches_resolved_executable(config: &gwt_agent::LaunchConfig, command: &str) {
        assert_eq!(config.command, command, "{:?}", config.args);
        assert!(
            config.args.iter().all(|arg| !arg.contains("@latest")),
            "no package spec may reach the launch: {:?}",
            config.args
        );
        assert_eq!(
            config.tool_version, None,
            "the wizard must not send a version selector"
        );
    }

    /// SPEC-1921 AS-1921-A (AC-1921-L1): a detected npm-distributed agent
    /// launches its resolved executable. The wizard offers no version choice,
    /// so no selector and no package runner reach the launch config.
    #[test]
    fn detected_npm_agent_launches_resolved_executable_without_a_selector() {
        let mut options = sample_agent_options();
        options.push(AgentOption {
            id: "opencode".to_string(),
            name: "OpenCode".to_string(),
            available: true,
            installed_version: Some("1.4.0".to_string()),
            custom_agent: None,
        });
        let mut state = LaunchWizardState::open_with(
            context(branch("feature/gui"), "feature/gui"),
            options,
            Vec::new(),
        );
        state.set_agent_id("opencode");

        let config = state.build_launch_config().expect("launch config");
        assert_eq!(config.agent_id, gwt_agent::AgentId::OpenCode);
        assert_launches_resolved_executable(&config, "opencode");
    }

    /// SPEC-1921 AS-1921-A: switching the runtime to Docker keeps the resolved
    /// command. It used to rewrite the choice to `latest` and run the agent
    /// through the container's package runner.
    #[test]
    fn docker_runtime_launches_resolved_executable_for_claude_and_codex() {
        for agent in ["claude", "codex"] {
            let mut ctx = context(branch("feature/gui"), "feature/gui");
            ctx.docker_context = Some(DockerWizardContext {
                services: vec!["api".to_string()],
                suggested_service: Some("api".to_string()),
            });
            ctx.docker_service_status = gwt_docker::ComposeServiceStatus::Running;
            let mut state = LaunchWizardState::open_with(ctx, sample_agent_options(), Vec::new());
            state.set_agent_id(agent);
            state.set_runtime_target(gwt_agent::LaunchRuntimeTarget::Docker);

            let config = state.build_launch_config().expect("launch config");
            assert_eq!(
                config.runtime_target,
                gwt_agent::LaunchRuntimeTarget::Docker
            );
            assert_launches_resolved_executable(&config, agent);
        }
    }

    /// SPEC-1921 AS-1921-B: with no detected agent the list is empty, and the
    /// wizard says how to get one instead of offering a launch that cannot
    /// start.
    #[test]
    fn wizard_without_a_detected_agent_explains_how_to_get_one() {
        let mut state = LaunchWizardState::open_with(
            context(branch("feature/gui"), "feature/gui"),
            Vec::new(),
            Vec::new(),
        );
        state.mark_runtime_context_unresolved();
        state.apply(LaunchWizardAction::UseStartMethod {
            method: LaunchWizardStartMethodKind::ConfigureAndStart,
        });

        let view = state.view();
        assert!(view.agent_options.is_empty());
        let note = view.agent_setup.expect("empty-state note");
        assert_eq!(note.kind, "install");
        assert!(note.title.contains("No supported agent"), "{}", note.title);
        assert!(note.detail.contains("README"), "{}", note.detail);
        assert_eq!(
            note.action_label, None,
            "nothing is selected, so there is no installer to run"
        );

        let error = state.build_launch_config().expect_err("nothing to launch");
        assert!(error.contains("No supported agent"), "{error}");
    }
}
