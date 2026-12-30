//! Whether a start that was refused only to wait would be refused again
//! (scheduler specification FR-102).
//!
//! A claim is a comment on the GitHub Issue. Asking for one, only to be refused
//! and give it back, leaves a comment every time, so the same condition is read
//! here on this computer before the next claim.
use super::*;

/// The sign-in rule of a start: a computer whose own account is signed out can
/// still use an account gwt manages, but a container cannot.
pub fn tool_sign_in_is_missing(
    agent_id: &str,
    runtime_target: gwt_agent::LaunchRuntimeTarget,
    auth: impl Fn(&str) -> ProviderAuthState,
) -> bool {
    auth(agent_id) == ProviderAuthState::Unauthenticated
        && (runtime_target != gwt_agent::LaunchRuntimeTarget::Host
            || !crate::execution_environments::load()
                .is_ok_and(|store| store.has_signed_in_managed_account(agent_id)))
}

/// The project whose update holds the starts, as
/// `prepare_host_update_drain_launch_hold` names it.
fn draining_project(refusal: &str) -> Option<std::path::PathBuf> {
    let (named, _) = refusal
        .strip_prefix(UPDATE_DRAIN_REFUSAL)?
        .split_once(" holds new agent launches")?;
    let (_, project) = named.split_once(" in ")?;
    let (project, _) = project.rsplit_once(" since ")?;
    Some(project.into())
}

impl SchedulerState {
    /// Look again at what refused each queued start whose next try is due.
    pub(super) fn recheck_refused_starts(&mut self, now: &str) {
        let shared = SharedPrefs::new();
        let waiting = self
            .queue
            .iter()
            .copied()
            .filter(|number| {
                self.autonomous_record(*number)
                    .and_then(|record| record.last_failure_message.as_deref())
                    .is_some_and(|refusal| {
                        self.retry_ready_for_saved_profile_in(&shared, *number, now)
                            && self.would_be_refused_again(&shared, *number, refusal)
                    })
            })
            .collect();
        self.refused_starts_waiting = waiting;
    }

    fn would_be_refused_again(&self, shared: &SharedPrefs, number: u64, refusal: &str) -> bool {
        if !is_start_wait_refusal(refusal) {
            return false;
        }
        if waits_for_a_yes_to_paid_use(refusal) {
            let profiles = self.shared_launch_profiles(shared, number);
            return !profiles.is_empty()
                && crate::execution_environments::load().is_ok_and(|store| {
                    let used = store.used_by(self.shared_prefs(shared));
                    profiles
                        .iter()
                        .all(|profile| used.tool_waits_for_a_yes(&profile.agent_id))
                });
        }
        if waits_for_room(refusal) {
            // A tool with room that is signed out starts nothing.
            return self
                .shared_prefs(shared)
                .registered_launch_profiles_with_tool_filter(number, |tool| {
                    !tool_sign_in_is_missing(
                        tool,
                        gwt_agent::LaunchRuntimeTarget::Host,
                        provider_auth_state_from_env,
                    )
                })
                .is_empty();
        }
        if refusal.starts_with(TOOL_SIGN_IN_REFUSAL) {
            let profiles = self.shared_launch_profiles(shared, number);
            return !profiles.is_empty()
                && profiles.iter().all(|profile| {
                    // Where an inherited one runs is only known at the start.
                    let target = if profile.runtime_inherit {
                        gwt_agent::LaunchRuntimeTarget::Host
                    } else {
                        profile.runtime_target
                    };
                    tool_sign_in_is_missing(&profile.agent_id, target, provider_auth_state_from_env)
                });
        }
        if refusal.starts_with(UPDATE_DRAIN_REFUSAL) {
            // A start asks the projects that are open now. One that was closed
            // while it waited for its update holds nobody any more.
            use crate::project_runtime::installation as start;
            let open = self
                .wait_project_root()
                .and_then(|root| start::owner_host_project_roots(root).ok());
            return draining_project(refusal).is_some_and(|project| {
                !matches!(
                    start::prepare_host_update_drain_launch_hold(&open.unwrap_or(vec![project])),
                    Ok(None)
                )
            });
        }
        let Some(root) = self.wait_project_root() else {
            return false;
        };
        match crate::project_runtime::installation::scheduler_start_facts(root, number) {
            Err(_) => true,
            // The start reads the saved Issues, with what this scan learned
            // about the ones it waits for.
            Ok(mut start) => {
                start
                    .dependency_completions
                    .extend(self.dependency_completions.clone());
                refusal.starts_with(DEPENDENCY_ADMISSION_REFUSAL)
                    && start.scan_dependency_exclusion(number).is_some()
            }
        }
    }

    /// Whether the last look found that the start would only be refused again.
    pub(super) fn refused_start_waits(&self, number: u64) -> bool {
        self.refused_starts_waiting.contains(&number)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gwt_core::test_support::{ScopedEnvOverride, ScopedGwtHome};

    const NOW: &str = "2026-12-24T00:00:00Z";

    fn issue(number: u64, body: &str) -> SchedulerIssue {
        SchedulerIssue {
            author_login: None,
            number,
            title: format!("Issue {number}"),
            labels: Vec::new(),
            state: SchedulerIssueState::Open,
            body: Some(body.to_string()),
            url: None,
            readiness: SchedulerReadiness::NotApplicable,
            updated_at: Some(NOW.to_string()),
        }
    }

    /// Issue #42 was refused with `refusal`, and its next try is due at the
    /// returned time.
    fn refused(root: &Path, refusal: &str) -> (SchedulerState, String) {
        let codex = serde_json::json!({"agent_id": "codex"});
        let prefs = SchedulerPrefs {
            launch_profiles: vec![serde_json::from_value(codex).unwrap()],
            ..SchedulerPrefs::default()
        };
        refused_with(root, refusal, prefs)
    }

    fn refused_with(root: &Path, refusal: &str, prefs: SchedulerPrefs) -> (SchedulerState, String) {
        crate::project_execution_policy::open_for_test(root);
        let mut monitor = SchedulerState::with_prefs(
            SchedulerConfig::default(),
            SchedulerPrefs {
                enabled: true,
                autonomous_mode: true,
                ..prefs
            },
        );
        monitor.set_source_repository(Some(("example", "project")));
        monitor.set_wait_project_root(root);
        monitor.set_gui_connected(true);
        monitor.terminal_queue_push(&[42], "pm", NOW);
        monitor.record_candidate(issue(42, "## Acceptance Criteria\n- [ ] AC-1: works\n"));
        monitor.record_transient_launch_retry(42, refusal.to_string(), NOW);
        let due = monitor
            .autonomous_record(42)
            .and_then(|record| record.retry_not_before.clone())
            .unwrap();
        assert_eq!(claims(&mut monitor, NOW), 0, "the next try is not due yet");
        (monitor, due)
    }

    fn claims(monitor: &mut SchedulerState, now: &str) -> usize {
        monitor.prepare_claim_effects_with_probe("host/session", now, 1, |_| false)
    }

    /// The scan keeps its plan when it looks at the queue again.
    fn assert_waits(monitor: &mut SchedulerState, now: &str, code: IssueStartWaitCode) {
        for _ in 0..3 {
            assert_eq!(claims(monitor, now), 0);
        }
        assert!(monitor.pending_effects().is_empty());
        assert!(!monitor.claims_fit_current_slots(&BTreeSet::from([42]), &[42], now));
        let codes: Vec<_> = monitor
            .start_waits_at(42, now)
            .into_iter()
            .map(|wait| wait.code)
            .collect();
        assert_eq!(codes, [code]);
        // It waits for a reason, so nobody is told that every agent is down.
        assert_eq!(monitor.runnable_backlog_len(now), 0);
        monitor.observe_agent_blackout(now);
        assert_eq!(monitor.agent_blackout_since, None);
    }

    fn assert_starts(monitor: &mut SchedulerState, now: &str) {
        assert_eq!(claims(monitor, now), 1);
        assert!(matches!(
            monitor.pending_effects()[0].payload,
            SchedulerEffectPayload::AcquireClaim {
                issue_number: 42,
                ..
            }
        ));
    }

    /// AC-065: no claim is asked for while the tool is still signed out, and
    /// the first look after the sign-in asks for one.
    #[test]
    fn a_signed_out_tool_asks_for_no_claim_until_the_sign_in() {
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path().join("home"));
        let codex = temp.path().join("codex");
        std::fs::create_dir(&codex).unwrap();
        std::fs::write(codex.join("auth.json"), "{}").unwrap();
        let _codex = ScopedEnvOverride::set("CODEX_HOME", &codex);
        let _key = ScopedEnvOverride::set("OPENAI_API_KEY", "");
        let (mut monitor, due) = refused(temp.path(), &provider_unauthenticated_message("codex"));
        assert_waits(&mut monitor, &due, IssueStartWaitCode::ToolSignIn);
        std::fs::write(codex.join("auth.json"), r#"{"OPENAI_API_KEY":"key"}"#).unwrap();
        assert_starts(&mut monitor, &due);
    }

    /// AC-072: the agent's tool has room but is signed out while another keeps
    /// the rest for the Project Manager. The sign-in is enough to start.
    #[test]
    fn a_start_that_waits_for_room_sees_the_sign_in_of_another_tool() {
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path().join("home"));
        let codex = temp.path().join("home/.codex");
        std::fs::create_dir_all(&codex).unwrap();
        std::fs::write(codex.join("auth.json"), "{}").unwrap();
        let _codex = ScopedEnvOverride::set("CODEX_HOME", &codex);
        let _key = ScopedEnvOverride::set("OPENAI_API_KEY", "");
        let catalog = temp.path().join("models_cache.json");
        let models = ["gpt-8-astra", "gpt-8-sol"]
            .map(|slug| serde_json::json!({"slug": slug, "visibility": "list"}));
        std::fs::write(&catalog, serde_json::json!({"models": models}).to_string()).unwrap();
        let _catalog = crate::launch_wizard::codex_models::test_override::set(catalog);
        crate::execution_environments::mutate(|store| {
            store.register_account("codex");
            Ok(())
        })
        .unwrap();
        let prefs = SchedulerPrefs {
            launch_profiles: vec![serde_json::from_value(
                serde_json::json!({"agent_id": "codex", "agent_member_id": "m-codex"}),
            )
            .unwrap()],
            agent_roster: Some(
                serde_json::from_value(serde_json::json!({
                    "schema_version": 1, "revision": 1,
                    "members": [{
                        "agent_member_id": "m-codex", "agent_id": "codex", "name": "m-codex",
                        "enabled": true, "created_at": NOW,
                    }],
                }))
                .unwrap(),
            ),
            execution_environments: vec![ProjectExecutionEnvironment {
                environment_id: "codex".into(),
                tool: "codex".into(),
                ..Default::default()
            }],
            ..SchedulerPrefs::default()
        };
        let room = prefs.tools_for_issue(42);
        assert_eq!(room, [("codex".to_string(), None)], "it only is signed out");
        let tools = format!("Claude Code has 15% {KEPT_FOR_THE_PM}; Codex is signed out");
        let refusal = no_agent_ready_refusal(&tools);
        let (mut monitor, due) = refused_with(temp.path(), &refusal, prefs);
        assert_waits(&mut monitor, &due, IssueStartWaitCode::RetryLater);
        let plan = r#"{"auth_mode":"chatgpt","tokens":{"access_token":"fixture"}}"#;
        std::fs::write(codex.join("auth.json"), plan).unwrap();
        assert_starts(&mut monitor, &due);
    }

    /// AC-065: the tool's own sign-in is billed for each use, and it starts once
    /// the person says yes.
    #[test]
    fn a_tool_billed_for_each_use_asks_for_no_claim_until_the_yes() {
        use crate::execution_environments;
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path().join("home"));
        let codex = temp.path().join("home/.codex");
        std::fs::create_dir_all(&codex).unwrap();
        let by_key = r#"{"auth_mode":"apikey","OPENAI_API_KEY":"fixture"}"#;
        std::fs::write(codex.join("auth.json"), by_key).unwrap();
        let _codex = ScopedEnvOverride::set("CODEX_HOME", &codex);
        let _key = ScopedEnvOverride::set("OPENAI_API_KEY", "");
        execution_environments::mutate(|store| {
            store.register_account("codex").unwrap();
            store.was_signed_in("claude");
            Ok(())
        })
        .unwrap();
        let store = execution_environments::load().unwrap();
        assert!(store.tool_waits_for_a_yes("codex"), "nobody chose it");
        let refusal = format!(
            "{}.",
            execution_environments::waits_for_a_yes_reason("codex")
        );
        let (mut monitor, due) = refused(temp.path(), &refusal);
        assert_waits(&mut monitor, &due, IssueStartWaitCode::RetryLater);
        execution_environments::mutate(|store| {
            store.set_account_used("codex", true, &[]).unwrap();
            Ok(())
        })
        .unwrap();
        assert_starts(&mut monitor, &due);
    }

    /// AC-065: an update that another project of this computer waits for.
    #[test]
    fn an_update_of_another_project_asks_for_no_claim_until_it_ends() {
        use crate::project_runtime::installation::prepare_host_update_drain_launch_hold;
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path().join("home"));
        let payload = temp.path().join("staged-gwt");
        std::fs::write(&payload, b"staged payload").unwrap();
        gwt_core::update::persist_pending_update_manifest(
            &gwt_core::update::PendingUpdateManifest {
                version: "99.0.0".into(),
                asset_url: "https://example.invalid/update".into(),
                payload: gwt_core::update::PreparedPayload::PortableBinary { path: payload },
                downloaded_at: NOW.into(),
                origin: gwt_core::update::PendingUpdateOrigin::Automatic,
                auto_apply_deferred: false,
                target_exe: None,
            },
        )
        .unwrap();
        let other = temp.path().join("made since 2020 in here");
        std::fs::create_dir(&other).unwrap();
        let path = crate::scheduler_prefs_path_for_repo_path(&other);
        let mut prefs = SchedulerPrefs {
            enabled: true,
            update_drain: Some(SchedulerUpdateDrain {
                version: "99.0.0".into(),
                since: NOW.into(),
                reason: SchedulerUpdateDrainReason::Auto,
                automatic: Some(false),
                blocking: Vec::new(),
            }),
            ..SchedulerPrefs::default()
        };
        save_scheduler_prefs(&path, &prefs).unwrap();
        let hold = prepare_host_update_drain_launch_hold(std::slice::from_ref(&other))
            .unwrap()
            .expect("the other project holds the starts");
        assert_eq!(draining_project(&hold), Some(other.clone()));
        let open = |roots: &[&Path]| {
            let state = crate::PersistedSessionState {
                tabs: roots
                    .iter()
                    .map(|root| crate::PersistedSessionTabState {
                        id: root.display().to_string(),
                        title: "project".into(),
                        project_root: root.to_path_buf(),
                        kind: crate::ProjectKind::Git,
                        migration_pending: false,
                    })
                    .collect(),
                legacy_active_tab_id: None,
                recent_projects: Vec::new(),
            };
            crate::save_session_state(&gwt_core::paths::gwt_session_state_path(), &state).unwrap();
        };
        open(&[&other]);
        let (mut monitor, due) = refused(temp.path(), &hold);
        assert_waits(&mut monitor, &due, IssueStartWaitCode::UpdatePending);
        prefs.update_drain = None;
        save_scheduler_prefs(&path, &prefs).unwrap();
        assert_starts(&mut monitor, &due);

        // A closed project holds nobody, though its update is still saved.
        prefs.update_drain = Some(SchedulerUpdateDrain {
            version: "99.0.0".into(),
            since: NOW.into(),
            reason: SchedulerUpdateDrainReason::Auto,
            automatic: Some(false),
            blocking: Vec::new(),
        });
        save_scheduler_prefs(&path, &prefs).unwrap();
        let (mut monitor, due) = refused(temp.path(), &hold);
        assert_waits(&mut monitor, &due, IssueStartWaitCode::UpdatePending);
        open(&[]);
        assert_starts(&mut monitor, &due);
    }

    /// AC-065: records of the project that cannot be read.
    #[test]
    fn unreadable_records_ask_for_no_claim_until_they_can_be_read() {
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path().join("home"));
        let path = crate::scheduler_prefs_path_for_repo_path(temp.path());
        for refusal in [CAPACITY_READ_REFUSAL, ADMISSION_READ_REFUSAL] {
            let _ = std::fs::remove_file(&path);
            std::fs::create_dir_all(&path).unwrap();
            let (mut monitor, due) = refused(temp.path(), &format!("{refusal}busy"));
            assert_waits(&mut monitor, &due, IssueStartWaitCode::RetryLater);
            std::fs::remove_dir(&path).unwrap();
            assert_starts(&mut monitor, &due);
        }
    }

    /// AC-065: the saved Issues say that an earlier one is open, though the
    /// scan does not know it yet.
    #[test]
    fn an_open_earlier_issue_asks_for_no_claim_until_it_is_done() {
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path().join("home"));
        let root = temp.path().join("repo");
        std::fs::create_dir(&root).unwrap();
        for args in [
            &["init", "-q"][..],
            &[
                "remote",
                "add",
                "origin",
                "https://github.com/example/project.git",
            ],
        ] {
            assert!(gwt_core::process::hidden_command("git")
                .args(args)
                .current_dir(&root)
                .status()
                .unwrap()
                .success());
        }
        let cache = gwt_github::Cache::new(
            crate::issue_cache::issue_cache_root_for_repo_path(&root).unwrap(),
        );
        let save = |number: u64, body: &str, state| {
            cache
                .write_snapshot(&gwt_github::IssueSnapshot {
                    number: gwt_github::IssueNumber(number),
                    title: format!("Issue {number}"),
                    body: body.to_string(),
                    labels: Vec::new(),
                    state,
                    updated_at: gwt_github::UpdatedAt::new(NOW),
                    comments: Vec::new(),
                    author_login: None,
                })
                .unwrap();
        };
        save(41, "", gwt_github::IssueState::Open);
        save(42, "Blocked-by: #41", gwt_github::IssueState::Open);
        let refusal = format!("{DEPENDENCY_ADMISSION_REFUSAL}42: Blocked by #41");
        let (mut monitor, due) = refused(&root, &refusal);
        assert_waits(&mut monitor, &due, IssueStartWaitCode::RetryLater);
        save(42, "", gwt_github::IssueState::Open);
        assert_starts(&mut monitor, &due);
    }

    /// Only what makes a start wait is looked at again; a real failure is
    /// tried as before.
    #[test]
    fn another_failure_is_tried_again_as_before() {
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path().join("home"));
        let (mut monitor, due) = refused(temp.path(), "the worktree could not be made");
        assert_starts(&mut monitor, &due);
    }
}
